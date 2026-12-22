//! Deterministic deadline buckets for active effect expiry and periods.

use std::collections::BTreeMap;
use std::hash::{BuildHasherDefault, Hasher};

/// Small non-cryptographic hasher for internal entity/deadline maps. Keys are
/// dense numeric IDs; SipHash is unnecessary overhead on these hot paths.
#[derive(Clone, Default)]
struct FastHasher(u64);

impl FastHasher {
    #[inline]
    fn add(&mut self, value: u64) {
        self.0 = (self.0.rotate_left(5) ^ value).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

impl Hasher for FastHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut chunks = bytes.chunks_exact(8);
        for chunk in &mut chunks {
            let mut word = [0u8; 8];
            word.copy_from_slice(chunk);
            self.add(u64::from_ne_bytes(word));
        }
        for byte in chunks.remainder() {
            self.add(u64::from(*byte));
        }
    }

    #[inline]
    fn write_u8(&mut self, value: u8) {
        self.add(u64::from(value));
    }

    #[inline]
    fn write_u16(&mut self, value: u16) {
        self.add(u64::from(value));
    }

    #[inline]
    fn write_u32(&mut self, value: u32) {
        self.add(u64::from(value));
    }

    #[inline]
    fn write_u64(&mut self, value: u64) {
        self.add(value);
    }

    #[inline]
    fn write_usize(&mut self, value: usize) {
        self.add(value as u64);
    }
}

type FastMap<K, V> = std::collections::HashMap<K, V, BuildHasherDefault<FastHasher>>;

use bevy::prelude::{Entity, Resource, World};

use super::{ActiveEffects, EffectInstanceId, id::EffectId, metrics};

/// A scheduled expiry or period firing. `generation` makes deadlines stale
/// when an instance refreshes or is removed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EffectDeadline {
    pub tick: u64,
    pub target: Entity,
    pub instance: EffectInstanceId,
    pub effect: EffectId,
    pub generation: u64,
    pub kind: DeadlineKind,
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum DeadlineKind {
    Expire,
    Period,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct DeadlineKey {
    target: Entity,
    instance: EffectInstanceId,
    kind: DeadlineKind,
}

#[derive(Clone, Copy, Debug)]
struct LiveSlot {
    deadline: EffectDeadline,
    bucket_index: usize,
    target_index: usize,
}

#[derive(Resource, Default, Debug)]
pub struct EffectSchedule {
    buckets: BTreeMap<u64, Vec<usize>>,
    live_index: FastMap<DeadlineKey, usize>,
    by_target: FastMap<Entity, Vec<usize>>,
    slots: Vec<Option<LiveSlot>>,
    free_slots: Vec<usize>,
    bucket_pool: Vec<Vec<usize>>,
    pending: usize,
    live: usize,
    stale: usize,
}

impl EffectSchedule {
    pub fn new() -> Self {
        Self::default()
    }

    fn deadline_key(deadline: &EffectDeadline) -> DeadlineKey {
        DeadlineKey {
            target: deadline.target,
            instance: deadline.instance,
            kind: deadline.kind,
        }
    }

    #[cfg(debug_assertions)]
    fn assert_accounting(&self) {
        debug_assert_eq!(self.pending, self.live + self.stale);
        debug_assert_eq!(self.live, self.live_index.len());
        let target_keys: usize = self.by_target.values().map(Vec::len).sum();
        debug_assert_eq!(self.live, target_keys);
        debug_assert_eq!(
            self.live,
            self.slots.iter().filter(|slot| slot.is_some()).count()
        );
        debug_assert_eq!(
            self.slots.len(),
            self.live + self.free_slots.len(),
            "slot free list must cover unused slots"
        );
    }

    fn allocate_slot(&mut self, slot: LiveSlot) -> usize {
        if let Some(index) = self.free_slots.pop() {
            debug_assert!(self.slots[index].is_none());
            self.slots[index] = Some(slot);
            index
        } else {
            let index = self.slots.len();
            self.slots.push(Some(slot));
            index
        }
    }

    fn take_slot(&mut self, index: usize) -> Option<LiveSlot> {
        let slot = self.slots.get_mut(index)?.take()?;
        self.free_slots.push(index);
        Some(slot)
    }

    /// Remove one physical entry from a bucket via swap-remove and repair the
    /// moved slot's bucket position. Caller adjusts accounting counters.
    fn remove_bucket_entry(&mut self, tick: u64, index: usize) -> Option<usize> {
        let (removed, moved, empty) = {
            let bucket = self.buckets.get_mut(&tick)?;
            let removed = bucket.swap_remove(index);
            let moved = if index < bucket.len() {
                Some((index, bucket[index]))
            } else {
                None
            };
            (removed, moved, bucket.is_empty())
        };
        if empty
            && let Some(bucket) = self.buckets.remove(&tick)
            && self.bucket_pool.len() < 8
            && bucket.capacity() > 0
        {
            self.bucket_pool.push(bucket);
        }
        if let Some((index, moved_slot_index)) = moved
            && let Some(Some(moved)) = self.slots.get_mut(moved_slot_index)
        {
            moved.bucket_index = index;
        }
        Some(removed)
    }

    /// Remove `slot_index` from the target's live-slot list via swap-remove.
    fn unlink_target(&mut self, target: Entity, target_index: usize, slot_index: usize) {
        let mut remove_target = false;
        if let Some(keys) = self.by_target.get_mut(&target) {
            let position = if target_index < keys.len() && keys[target_index] == slot_index {
                Some(target_index)
            } else {
                keys.iter().position(|candidate| *candidate == slot_index)
            };
            if let Some(position) = position {
                keys.swap_remove(position);
                if let Some(&moved_slot_index) = keys.get(position)
                    && let Some(Some(moved)) = self.slots.get_mut(moved_slot_index)
                {
                    moved.target_index = position;
                }
                remove_target = keys.is_empty();
            }
        }
        if remove_target {
            self.by_target.remove(&target);
        }
    }

    fn cancel_live_key(&mut self, key: DeadlineKey) {
        let Some(slot_index) = self.live_index.remove(&key) else {
            return;
        };
        let Some(slot) = self.slots.get(slot_index).and_then(Option::as_ref).copied() else {
            return;
        };
        if self
            .remove_bucket_entry(slot.deadline.tick, slot.bucket_index)
            .is_some()
        {
            self.take_slot(slot_index);
            self.unlink_target(slot.deadline.target, slot.target_index, slot_index);
            self.pending -= 1;
            self.live -= 1;
        }
    }

    fn push_bucket(&mut self, tick: u64, slot_index: usize) -> usize {
        let bucket = match self.buckets.entry(tick) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                let mut bucket = self.bucket_pool.pop().unwrap_or_default();
                bucket.clear();
                entry.insert(bucket)
            }
        };
        let index = bucket.len();
        bucket.push(slot_index);
        index
    }

    /// Insert a valid deadline. A previously live deadline with the same
    /// target, instance, and kind is physically replaced, so refreshes do not
    /// accumulate obsolete expiry records.
    pub fn insert(&mut self, deadline: EffectDeadline) {
        let key = Self::deadline_key(&deadline);
        if self.live_index.contains_key(&key) {
            self.cancel_live_key(key);
        }
        let slot_index = self.allocate_slot(LiveSlot {
            deadline,
            bucket_index: 0,
            target_index: 0,
        });
        let bucket_index = self.push_bucket(deadline.tick, slot_index);
        let target_index = {
            let keys = self.by_target.entry(deadline.target).or_default();
            let target_index = keys.len();
            keys.push(slot_index);
            target_index
        };
        if let Some(Some(slot)) = self.slots.get_mut(slot_index) {
            slot.bucket_index = bucket_index;
            slot.target_index = target_index;
        }
        self.live_index.insert(key, slot_index);
        self.pending += 1;
        self.live += 1;
        #[cfg(debug_assertions)]
        self.assert_accounting();
    }

    /// Update an existing live deadline in place. The per-target slot order,
    /// the live-index key, and `pending`/`live` accounting are unchanged: only
    /// the slot's deadline and (when the tick changes) its bucket position
    /// change. Falls back to [`insert`](Self::insert) when no live deadline
    /// exists for the key.
    pub(crate) fn reschedule(&mut self, deadline: EffectDeadline) {
        let key = Self::deadline_key(&deadline);
        let Some(&slot_index) = self.live_index.get(&key) else {
            self.insert(deadline);
            return;
        };
        let Some(slot) = self.slots.get(slot_index).and_then(Option::as_ref).copied() else {
            self.live_index.remove(&key);
            self.live = self.live.saturating_sub(1);
            self.pending = self.pending.saturating_sub(1);
            self.insert(deadline);
            return;
        };
        if slot.deadline == deadline {
            return;
        }
        if slot.deadline.tick == deadline.tick {
            if let Some(Some(live)) = self.slots.get_mut(slot_index) {
                live.deadline = deadline;
            }
            #[cfg(debug_assertions)]
            self.assert_accounting();
            return;
        }
        if self
            .remove_bucket_entry(slot.deadline.tick, slot.bucket_index)
            .is_none()
        {
            self.cancel_live_key(key);
            self.insert(deadline);
            return;
        }
        let bucket_index = self.push_bucket(deadline.tick, slot_index);
        if let Some(Some(live)) = self.slots.get_mut(slot_index) {
            live.deadline = deadline;
            live.bucket_index = bucket_index;
        }
        #[cfg(debug_assertions)]
        self.assert_accounting();
    }

    pub fn pending(&self) -> usize {
        self.pending
    }

    /// Number of live, valid deadline records physically queued.
    pub fn live(&self) -> usize {
        self.live
    }

    /// Number of invalid deadline records still physically queued.
    pub fn stale(&self) -> usize {
        self.stale
    }

    /// Remove and return all deadlines due at or before `now`, ordered by
    /// expiry tick, kind (Expire before Period), target, and instance.
    pub fn take_due(&mut self, now: u64) -> Vec<EffectDeadline> {
        let mut out = Vec::new();
        self.take_due_into(now, &mut out);
        out
    }

    /// Append all deadlines due at or before `now` into a reusable buffer.
    /// The buffer is cleared first and keeps its capacity between ticks.
    pub(crate) fn take_due_into(&mut self, now: u64, out: &mut Vec<EffectDeadline>) {
        out.clear();
        if self
            .buckets
            .first_key_value()
            .is_none_or(|(&tick, _)| tick > now)
        {
            return;
        }
        let rest = if now == u64::MAX {
            BTreeMap::new()
        } else {
            self.buckets.split_off(&(now + 1))
        };
        let due = std::mem::replace(&mut self.buckets, rest);
        for (_, mut bucket) in due {
            let count = bucket.len();
            for slot_index in bucket.drain(..) {
                let Some(slot) = self.take_slot(slot_index) else {
                    self.stale = self.stale.saturating_sub(1);
                    continue;
                };
                let key = Self::deadline_key(&slot.deadline);
                let removed = self.live_index.remove(&key);
                debug_assert_eq!(removed, Some(slot_index));
                if removed == Some(slot_index) {
                    self.unlink_target(slot.deadline.target, slot.target_index, slot_index);
                    self.live -= 1;
                    out.push(slot.deadline);
                } else {
                    self.stale = self.stale.saturating_sub(1);
                }
            }
            self.pending -= count;
            if bucket.capacity() > 0 && self.bucket_pool.len() < 8 {
                self.bucket_pool.push(bucket);
            }
        }
        out.sort_by_key(|deadline| {
            (
                deadline.tick,
                deadline.kind,
                deadline.target,
                deadline.instance,
            )
        });
        #[cfg(debug_assertions)]
        self.assert_accounting();
    }

    fn retain_deadlines(&mut self, mut keep: impl FnMut(&EffectDeadline) -> bool) -> usize {
        let before = self.pending;
        let old_buckets = std::mem::take(&mut self.buckets);
        self.bucket_pool.clear();
        let old_slots = std::mem::take(&mut self.slots);
        let old_index = std::mem::take(&mut self.live_index);
        let old_by_target = std::mem::take(&mut self.by_target);
        self.free_slots.clear();
        self.slots.reserve(old_slots.len());
        let mut new_index =
            FastMap::with_capacity_and_hasher(old_index.len(), BuildHasherDefault::default());
        let mut new_by_target: FastMap<Entity, Vec<usize>> =
            FastMap::with_capacity_and_hasher(old_by_target.len(), BuildHasherDefault::default());
        let mut live_removed = 0usize;
        let mut stale_removed = 0usize;
        for (tick, bucket) in old_buckets {
            let mut new_bucket = Vec::with_capacity(bucket.len());
            for slot_index in bucket {
                let Some(slot) = old_slots.get(slot_index).and_then(Option::as_ref) else {
                    stale_removed += 1;
                    continue;
                };
                let deadline = slot.deadline;
                let key = Self::deadline_key(&deadline);
                let was_live = old_index.get(&key).copied() == Some(slot_index);
                if was_live && keep(&deadline) {
                    let keys = new_by_target.entry(deadline.target).or_default();
                    let target_index = keys.len();
                    let new_slot_index = self.slots.len();
                    self.slots.push(Some(LiveSlot {
                        deadline,
                        bucket_index: new_bucket.len(),
                        target_index,
                    }));
                    keys.push(new_slot_index);
                    new_index.insert(key, new_slot_index);
                    new_bucket.push(new_slot_index);
                } else if was_live {
                    live_removed += 1;
                } else {
                    stale_removed += 1;
                }
            }
            if !new_bucket.is_empty() {
                self.buckets.insert(tick, new_bucket);
            }
        }
        self.live_index = new_index;
        self.by_target = new_by_target;
        let removed = live_removed + stale_removed;
        self.pending -= removed;
        self.live -= live_removed;
        self.stale -= stale_removed;
        #[cfg(debug_assertions)]
        self.assert_accounting();
        before - self.pending
    }

    /// Retain only deadlines accepted by `keep`, removing empty buckets and
    /// returning the number of discarded deadlines.
    pub fn compact(&mut self, keep: impl FnMut(&EffectDeadline) -> bool) -> usize {
        self.retain_deadlines(keep)
    }

    /// Cancel the queued expiry and period deadlines for one instance. This is
    /// a no-op for instances that only had an already-extracted deadline.
    pub(crate) fn cancel_instance(&mut self, target: Entity, instance: EffectInstanceId) {
        for kind in [DeadlineKind::Expire, DeadlineKind::Period] {
            let key = DeadlineKey {
                target,
                instance,
                kind,
            };
            self.cancel_live_key(key);
        }
        #[cfg(debug_assertions)]
        self.assert_accounting();
    }

    pub fn remove_entity(&mut self, target: Entity) {
        let Some(slot_indices) = self.by_target.remove(&target) else {
            return;
        };
        for slot_index in slot_indices {
            let Some(slot) = self.slots.get(slot_index).and_then(Option::as_ref).copied() else {
                continue;
            };
            let key = Self::deadline_key(&slot.deadline);
            self.live_index.remove(&key);
            if self
                .remove_bucket_entry(slot.deadline.tick, slot.bucket_index)
                .is_some()
            {
                self.take_slot(slot_index);
                self.pending -= 1;
                self.live -= 1;
            }
        }
        #[cfg(debug_assertions)]
        self.assert_accounting();
    }

    /// Remove all deadlines for a batch of entities. Live entries are
    /// discarded through the per-target index without rescanning every bucket.
    pub fn remove_entities(&mut self, targets: &[Entity]) {
        for &target in targets {
            self.remove_entity(target);
        }
    }

    pub fn clear(&mut self) {
        self.buckets.clear();
        self.live_index.clear();
        self.by_target.clear();
        self.slots.clear();
        self.free_slots.clear();
        self.bucket_pool.clear();
        self.pending = 0;
        self.live = 0;
        self.stale = 0;
    }
}

pub(crate) fn push_deadline(world: &mut World, deadline: EffectDeadline) {
    if let Some(mut schedule) = world.get_resource_mut::<EffectSchedule>() {
        schedule.insert(deadline);
    }
}

fn reschedule_deadline(world: &mut World, deadline: EffectDeadline) {
    if let Some(mut schedule) = world.get_resource_mut::<EffectSchedule>() {
        schedule.reschedule(deadline);
    }
}

pub(crate) fn reschedule_all(
    world: &mut World,
    target: Entity,
    instance: EffectInstanceId,
    definition: EffectId,
    generation: u64,
    expire_tick: Option<u64>,
    next_period_tick: Option<u64>,
) {
    if let Some(expire_tick) = expire_tick {
        reschedule_deadline(
            world,
            EffectDeadline {
                tick: expire_tick,
                target,
                instance,
                effect: definition,
                generation,
                kind: DeadlineKind::Expire,
            },
        );
    }
    if let Some(next_tick) = next_period_tick
        && expire_tick.is_none_or(|expire_tick| next_tick < expire_tick)
    {
        reschedule_deadline(
            world,
            EffectDeadline {
                tick: next_tick,
                target,
                instance,
                effect: definition,
                generation,
                kind: DeadlineKind::Period,
            },
        );
    }
}

pub(crate) fn schedule_all(
    world: &mut World,
    target: Entity,
    instance: EffectInstanceId,
    definition: EffectId,
    generation: u64,
    expire_tick: Option<u64>,
    next_period_tick: Option<u64>,
) {
    if let Some(expire_tick) = expire_tick {
        push_deadline(
            world,
            EffectDeadline {
                tick: expire_tick,
                target,
                instance,
                effect: definition,
                generation,
                kind: DeadlineKind::Expire,
            },
        );
    }
    if let Some(next_tick) = next_period_tick
        && expire_tick.is_none_or(|expire_tick| next_tick < expire_tick)
    {
        push_deadline(
            world,
            EffectDeadline {
                tick: next_tick,
                target,
                instance,
                effect: definition,
                generation,
                kind: DeadlineKind::Period,
            },
        );
    }
}

pub(crate) fn compact_effect_schedule_if_needed(world: &mut World) {
    let mark = metrics::mark();
    let Some((pending, live)) = world
        .get_resource::<EffectSchedule>()
        .map(|schedule| (schedule.pending(), schedule.live()))
    else {
        metrics::finish(world, mark, |stats| &mut stats.compact_ns);
        return;
    };
    if pending <= 4096 || pending <= live.saturating_mul(4) {
        metrics::finish(world, mark, |stats| &mut stats.compact_ns);
        return;
    }
    let Some(mut schedule) = world
        .get_resource_mut::<EffectSchedule>()
        .map(|mut schedule| std::mem::take(&mut *schedule))
    else {
        metrics::finish(world, mark, |stats| &mut stats.compact_ns);
        return;
    };
    schedule.compact(|deadline| {
        let Some(active) = world.get::<ActiveEffects>(deadline.target) else {
            return false;
        };
        let Some(effect) = active.get(deadline.instance) else {
            return false;
        };
        if effect.generation != deadline.generation || effect.definition != deadline.effect {
            return false;
        }
        match deadline.kind {
            DeadlineKind::Expire => effect.expire_tick == Some(deadline.tick),
            DeadlineKind::Period => {
                effect.next_period_tick == Some(deadline.tick)
                    && effect
                        .expire_tick
                        .is_none_or(|expire| deadline.tick < expire)
            }
        }
    });
    if let Some(mut current) = world.get_resource_mut::<EffectSchedule>() {
        *current = schedule;
    }
    metrics::count(world, |counters| &mut counters.compactions);
    metrics::finish(world, mark, |stats| &mut stats.compact_ns);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deadline(
        tick: u64,
        target: Entity,
        instance: u64,
        kind: DeadlineKind,
        generation: u64,
    ) -> EffectDeadline {
        EffectDeadline {
            tick,
            target,
            instance: EffectInstanceId(instance),
            effect: EffectId(1),
            generation,
            kind,
        }
    }

    fn assert_indices(schedule: &EffectSchedule) {
        schedule.assert_accounting();
        let mut indexed = 0usize;
        for (&tick, bucket) in &schedule.buckets {
            for (index, &slot_index) in bucket.iter().enumerate() {
                let slot = schedule.slots[slot_index]
                    .as_ref()
                    .expect("bucket slot must be live");
                assert_eq!(slot.deadline.tick, tick);
                assert_eq!(slot.bucket_index, index);
                let key = EffectSchedule::deadline_key(&slot.deadline);
                assert_eq!(schedule.live_index[&key], slot_index);
                let keys = schedule.by_target.get(&slot.deadline.target).unwrap();
                assert_eq!(keys[slot.target_index], slot_index);
                indexed += 1;
            }
        }
        assert_eq!(indexed, schedule.live);
        for (target, keys) in &schedule.by_target {
            for (target_index, &slot_index) in keys.iter().enumerate() {
                let slot = schedule.slots[slot_index]
                    .as_ref()
                    .expect("target slot must be live");
                assert_eq!(slot.deadline.target, *target);
                assert_eq!(slot.target_index, target_index);
            }
        }
    }

    #[test]
    fn reschedule_updates_generation_and_moves_bucket_without_reordering_target() {
        let mut world = World::new();
        let first = world.spawn_empty().id();
        let second = world.spawn_empty().id();
        let mut schedule = EffectSchedule::new();
        let period = deadline(5, first, 1, DeadlineKind::Period, 0);
        let expire = deadline(10, first, 1, DeadlineKind::Expire, 0);
        let other = deadline(10, first, 2, DeadlineKind::Expire, 0);
        let foreign = deadline(10, second, 1, DeadlineKind::Expire, 0);
        for item in [period, expire, other, foreign] {
            schedule.insert(item);
        }
        let target_order = schedule.by_target[&first].clone();
        let target_indices: FastMap<_, _> = target_order
            .iter()
            .map(|&slot_index| {
                let slot = schedule.slots[slot_index].unwrap();
                (
                    EffectSchedule::deadline_key(&slot.deadline),
                    slot.target_index,
                )
            })
            .collect();
        let counts = (schedule.pending, schedule.live, schedule.stale);
        assert_indices(&schedule);

        let refreshed = EffectDeadline {
            generation: 1,
            ..expire
        };
        schedule.reschedule(refreshed);
        assert_eq!((schedule.pending, schedule.live, schedule.stale), counts);
        assert_eq!(schedule.by_target[&first], target_order);
        for (key, index) in &target_indices {
            let slot_index = schedule.live_index[key];
            assert_eq!(schedule.slots[slot_index].unwrap().target_index, *index);
        }
        let expire_key = EffectSchedule::deadline_key(&expire);
        let expire_slot = schedule.live_index[&expire_key];
        assert_eq!(schedule.slots[expire_slot].unwrap().deadline, refreshed);
        assert_eq!(schedule.buckets[&10].len(), 3);
        assert_indices(&schedule);

        let moved = EffectDeadline {
            tick: 20,
            generation: 2,
            ..expire
        };
        schedule.reschedule(moved);
        assert_eq!((schedule.pending, schedule.live, schedule.stale), counts);
        assert_eq!(schedule.by_target[&first], target_order);
        for (key, index) in &target_indices {
            let slot_index = schedule.live_index[key];
            assert_eq!(schedule.slots[slot_index].unwrap().target_index, *index);
        }
        let moved_key = EffectSchedule::deadline_key(&moved);
        assert_eq!(schedule.live_index[&moved_key], expire_slot);
        let moved_slot = schedule.slots[expire_slot].unwrap();
        assert_eq!(moved_slot.deadline, moved);
        assert_eq!(moved_slot.bucket_index, 0);
        assert_eq!(schedule.buckets[&20], vec![expire_slot]);
        assert!(!schedule.buckets[&10].contains(&expire_slot));
        assert_indices(&schedule);

        schedule.reschedule(deadline(30, first, 1, DeadlineKind::Period, 3));
        assert_eq!(schedule.buckets[&30].len(), 1);
        assert!(!schedule.buckets.contains_key(&5));
        assert_indices(&schedule);

        schedule.cancel_instance(first, EffectInstanceId(1));
        assert_eq!(schedule.live, 2);
        assert_eq!(schedule.pending, 2);
        assert_indices(&schedule);

        schedule.reschedule(deadline(40, first, 3, DeadlineKind::Expire, 0));
        assert_eq!(schedule.live, 3);
        assert_eq!(schedule.pending, 3);
        assert_indices(&schedule);
    }
}
