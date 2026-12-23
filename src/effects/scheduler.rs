//! Deterministic deadline buckets for active effect expiry and periods.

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

use smallvec::SmallVec;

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

#[derive(Debug)]
struct TickBucket {
    tick: u64,
    slots: SmallVec<[usize; 4]>,
}

#[derive(Resource, Default, Debug)]
pub struct EffectSchedule {
    /// Indexed min-heap of deadline buckets keyed by tick. Keeping bucket
    /// vectors and the tick position map allocated across ticks avoids
    /// per-refresh tree-node allocation.
    buckets: Vec<TickBucket>,
    bucket_pos: FastMap<u64, usize>,
    live_index: FastMap<DeadlineKey, usize>,
    by_target: FastMap<Entity, SmallVec<[usize; 2]>>,
    slots: Vec<Option<LiveSlot>>,
    free_slots: Vec<usize>,
    bucket_pool: Vec<SmallVec<[usize; 4]>>,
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
        let target_keys: usize = self.by_target.values().map(|keys| keys.len()).sum();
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

    fn remove_bucket_at(&mut self, index: usize) -> TickBucket {
        let last = self.buckets.len() - 1;
        let removed = self.buckets.swap_remove(index);
        self.bucket_pos.remove(&removed.tick);
        if index != last {
            let moved_tick = self.buckets[index].tick;
            self.bucket_pos.insert(moved_tick, index);
            self.sift_buckets(index);
        }
        removed
    }

    fn sift_buckets_up(&mut self, mut index: usize) {
        while index > 0 {
            let parent = (index - 1) / 2;
            if self.buckets[parent].tick <= self.buckets[index].tick {
                break;
            }
            self.swap_buckets(parent, index);
            index = parent;
        }
    }

    fn sift_buckets_down(&mut self, mut index: usize) {
        let len = self.buckets.len();
        loop {
            let left = index * 2 + 1;
            if left >= len {
                break;
            }
            let right = left + 1;
            let smallest = if right < len && self.buckets[right].tick < self.buckets[left].tick {
                right
            } else {
                left
            };
            if self.buckets[index].tick <= self.buckets[smallest].tick {
                break;
            }
            self.swap_buckets(index, smallest);
            index = smallest;
        }
    }

    fn sift_buckets(&mut self, index: usize) {
        if index > 0 {
            let parent = (index - 1) / 2;
            if self.buckets[index].tick < self.buckets[parent].tick {
                self.sift_buckets_up(index);
                return;
            }
        }
        self.sift_buckets_down(index);
    }

    fn swap_buckets(&mut self, left: usize, right: usize) {
        self.buckets.swap(left, right);
        let left_tick = self.buckets[left].tick;
        let right_tick = self.buckets[right].tick;
        self.bucket_pos.insert(left_tick, left);
        self.bucket_pos.insert(right_tick, right);
    }

    /// Remove one physical entry from a bucket via swap-remove and repair the
    /// moved slot's bucket position. Caller adjusts accounting counters.
    fn remove_bucket_entry(&mut self, tick: u64, index: usize) -> Option<usize> {
        let bucket_index = *self.bucket_pos.get(&tick)?;
        let (removed, moved, empty) = {
            let bucket = &mut self.buckets[bucket_index];
            let removed = bucket.slots.swap_remove(index);
            let moved = if index < bucket.slots.len() {
                Some((index, bucket.slots[index]))
            } else {
                None
            };
            (removed, moved, bucket.slots.is_empty())
        };
        if empty {
            let removed_bucket = self.remove_bucket_at(bucket_index);
            let pool_slots = removed_bucket.slots;
            if self.bucket_pool.len() < 8 && pool_slots.capacity() > 0 {
                self.bucket_pool.push(pool_slots);
            }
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
        let bucket_index = if let Some(&index) = self.bucket_pos.get(&tick) {
            index
        } else {
            let mut slots = self.bucket_pool.pop().unwrap_or_default();
            slots.clear();
            let index = self.buckets.len();
            self.buckets.push(TickBucket { tick, slots });
            self.bucket_pos.insert(tick, index);
            self.sift_buckets_up(index);
            self.bucket_pos
                .get(&tick)
                .copied()
                .expect("inserted bucket has a position")
        };
        let bucket = &mut self.buckets[bucket_index];
        let index = bucket.slots.len();
        bucket.slots.push(slot_index);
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
        if self.buckets.first().is_none_or(|bucket| bucket.tick > now) {
            return;
        }
        while self
            .buckets
            .first()
            .is_some_and(|bucket| bucket.tick <= now)
        {
            let mut bucket = self.remove_bucket_at(0);
            let count = bucket.slots.len();
            for slot_index in bucket.slots.drain(..) {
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
            if bucket.slots.capacity() > 0 && self.bucket_pool.len() < 8 {
                self.bucket_pool.push(bucket.slots);
            }
        }
        out.sort_unstable_by_key(|deadline| {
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
        self.bucket_pos.clear();
        self.bucket_pool.clear();
        let old_slots = std::mem::take(&mut self.slots);
        let old_index = std::mem::take(&mut self.live_index);
        let old_by_target = std::mem::take(&mut self.by_target);
        self.free_slots.clear();
        self.slots.reserve(old_slots.len());
        let mut new_index =
            FastMap::with_capacity_and_hasher(old_index.len(), BuildHasherDefault::default());
        let mut new_by_target: FastMap<Entity, SmallVec<[usize; 2]>> =
            FastMap::with_capacity_and_hasher(old_by_target.len(), BuildHasherDefault::default());
        let mut live_removed = 0usize;
        let mut stale_removed = 0usize;
        for bucket in old_buckets {
            let tick = bucket.tick;
            let mut new_bucket = SmallVec::with_capacity(bucket.slots.len());
            for slot_index in bucket.slots {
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
                self.buckets.push(TickBucket {
                    tick,
                    slots: new_bucket,
                });
            }
        }
        for (index, bucket) in self.buckets.iter().enumerate() {
            self.bucket_pos.insert(bucket.tick, index);
        }
        for index in (0..self.buckets.len() / 2).rev() {
            self.sift_buckets_down(index);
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
        self.bucket_pos.clear();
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
        for (bucket_index, bucket) in schedule.buckets.iter().enumerate() {
            assert_eq!(schedule.bucket_pos.get(&bucket.tick), Some(&bucket_index));
            if bucket_index > 0 {
                let parent = (bucket_index - 1) / 2;
                assert!(schedule.buckets[parent].tick <= bucket.tick);
            }
            let tick = bucket.tick;
            for (index, &slot_index) in bucket.slots.iter().enumerate() {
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
        assert_eq!(schedule.buckets[schedule.bucket_pos[&10]].slots.len(), 3);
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
        assert_eq!(
            schedule.buckets[schedule.bucket_pos[&20]].slots.as_slice(),
            &[expire_slot]
        );
        assert!(
            !schedule.buckets[schedule.bucket_pos[&10]]
                .slots
                .contains(&expire_slot)
        );
        assert_indices(&schedule);

        schedule.reschedule(deadline(30, first, 1, DeadlineKind::Period, 3));
        assert_eq!(schedule.buckets[schedule.bucket_pos[&30]].slots.len(), 1);
        assert!(!schedule.bucket_pos.contains_key(&5));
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

    #[test]
    fn randomized_operations_match_reference_model() {
        use std::collections::BTreeMap;

        fn model_key(deadline: &EffectDeadline) -> (u64, u64, u8) {
            (
                deadline.target.to_bits(),
                deadline.instance.0,
                match deadline.kind {
                    DeadlineKind::Expire => 0,
                    DeadlineKind::Period => 1,
                },
            )
        }

        fn sorted(model: &BTreeMap<(u64, u64, u8), EffectDeadline>) -> Vec<EffectDeadline> {
            let mut values: Vec<_> = model.values().copied().collect();
            values.sort_unstable_by_key(|deadline| {
                (
                    deadline.tick,
                    deadline.kind,
                    deadline.target,
                    deadline.instance,
                )
            });
            values
        }

        let targets: Vec<Entity> = (0..4)
            .map(|index| Entity::from_raw_u32(index + 1).unwrap())
            .collect();
        let mut schedule = EffectSchedule::new();
        let mut model: BTreeMap<(u64, u64, u8), EffectDeadline> = BTreeMap::new();
        let mut state = 0x243f_6a88_85a3_08d3u64;
        let mut random = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let mut due = Vec::new();
        for step in 0..1_500 {
            let target = targets[(random() % targets.len() as u64) as usize];
            let instance = EffectInstanceId(random() % 5);
            let kind = if random().is_multiple_of(2) {
                DeadlineKind::Expire
            } else {
                DeadlineKind::Period
            };
            let make = |random: &mut dyn FnMut() -> u64| EffectDeadline {
                tick: random() % 20,
                target,
                instance,
                effect: EffectId((random() % 3) as u32),
                generation: random() % 4,
                kind,
            };
            match random() % 100 {
                0..=34 => {
                    let deadline = make(&mut random);
                    schedule.insert(deadline);
                    model.insert(model_key(&deadline), deadline);
                }
                35..=59 => {
                    let deadline = make(&mut random);
                    schedule.reschedule(deadline);
                    model.insert(model_key(&deadline), deadline);
                }
                60..=69 => {
                    schedule.cancel_instance(target, instance);
                    model.retain(|key, _| key.0 != target.to_bits() || key.1 != instance.0);
                }
                70..=79 => {
                    schedule.remove_entity(target);
                    model.retain(|key, _| key.0 != target.to_bits());
                }
                80..=84 => {
                    let selected: Vec<Entity> = targets
                        .iter()
                        .copied()
                        .filter(|_| random().is_multiple_of(2))
                        .collect();
                    schedule.remove_entities(&selected);
                    let selected: std::collections::HashSet<u64> =
                        selected.iter().map(|entity| entity.to_bits()).collect();
                    model.retain(|key, _| !selected.contains(&key.0));
                }
                85..=89 => {
                    let keep_parity = random() % 2;
                    let threshold = random() % 20;
                    let removed = schedule.compact(|deadline| {
                        deadline.generation % 2 == keep_parity || deadline.tick <= threshold
                    });
                    let before = model.len();
                    model.retain(|_, deadline| {
                        deadline.generation % 2 == keep_parity || deadline.tick <= threshold
                    });
                    assert_eq!(removed, before - model.len(), "step {step}");
                }
                _ => {
                    let now = random() % 25;
                    let actual = schedule.take_due(now);
                    let expected: Vec<_> = sorted(&model)
                        .into_iter()
                        .filter(|deadline| deadline.tick <= now)
                        .collect();
                    assert_eq!(actual, expected, "step {step}");
                    model.retain(|_, deadline| deadline.tick > now);
                }
            }
            assert_eq!(schedule.live, model.len(), "step {step}");
            assert_eq!(schedule.pending, model.len(), "step {step}");
            assert_indices(&schedule);
            // Full drain every 300 steps also exercises repeated clear/rebuild.
            if step % 300 == 299 {
                schedule.take_due_into(u64::MAX, &mut due);
                assert_eq!(due, sorted(&model), "step {step}");
                model.clear();
                assert_eq!(schedule.live, 0);
                assert_eq!(schedule.pending, 0);
                schedule.clear();
            }
        }
        schedule.take_due_into(u64::MAX, &mut due);
        assert_eq!(due, sorted(&model));
        model.clear();
        assert_eq!(schedule.live, 0);
        assert_eq!(schedule.pending, 0);
        assert_eq!(schedule.stale, 0);
        assert_indices(&schedule);
    }
}
