//! Deterministic deadline buckets for active effect expiry and periods.

use std::collections::{BTreeMap, HashMap};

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
struct LiveEntry {
    deadline: EffectDeadline,
    index: usize,
    target_index: usize,
}

#[derive(Resource, Default, Debug)]
pub struct EffectSchedule {
    buckets: BTreeMap<u64, Vec<EffectDeadline>>,
    live_index: HashMap<DeadlineKey, LiveEntry>,
    by_target: HashMap<Entity, Vec<DeadlineKey>>,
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
    }

    /// Remove one physical entry from a bucket via swap-remove and repair the
    /// moved entry's live-index position. Caller adjusts accounting counters.
    fn remove_bucket_entry(&mut self, tick: u64, index: usize) -> Option<EffectDeadline> {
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
        if empty {
            self.buckets.remove(&tick);
        }
        if let Some((index, moved_deadline)) = moved {
            let moved_key = Self::deadline_key(&moved_deadline);
            if let Some(entry) = self.live_index.get_mut(&moved_key)
                && entry.deadline == moved_deadline
            {
                entry.index = index;
            }
        }
        Some(removed)
    }

    /// Remove `key` from the per-target live-key list via swap-remove and
    /// repair the moved key's target position.
    fn unlink_target(&mut self, key: DeadlineKey, target_index: usize) {
        let mut empty = false;
        if let Some(keys) = self.by_target.get_mut(&key.target) {
            let position = if target_index < keys.len() && keys[target_index] == key {
                Some(target_index)
            } else {
                keys.iter().position(|candidate| *candidate == key)
            };
            if let Some(position) = position {
                keys.swap_remove(position);
                if let Some(&moved) = keys.get(position)
                    && let Some(entry) = self.live_index.get_mut(&moved)
                {
                    entry.target_index = position;
                }
                empty = keys.is_empty();
            }
        }
        if empty {
            self.by_target.remove(&key.target);
        }
    }

    fn remove_live(&mut self, key: DeadlineKey) -> Option<LiveEntry> {
        let entry = self.live_index.remove(&key)?;
        self.unlink_target(key, entry.target_index);
        Some(entry)
    }

    fn cancel_live_key(&mut self, key: DeadlineKey) {
        if let Some(entry) = self.remove_live(key)
            && self
                .remove_bucket_entry(entry.deadline.tick, entry.index)
                .is_some()
        {
            self.pending -= 1;
            self.live -= 1;
        }
    }

    /// Insert a valid deadline. A previously live deadline with the same
    /// target, instance, and kind is physically replaced, so refreshes do not
    /// accumulate obsolete expiry records.
    pub fn insert(&mut self, deadline: EffectDeadline) {
        let key = Self::deadline_key(&deadline);
        if self.live_index.contains_key(&key) {
            self.cancel_live_key(key);
        }
        let index = {
            let bucket = self.buckets.entry(deadline.tick).or_default();
            let index = bucket.len();
            bucket.push(deadline);
            index
        };
        let target_index = {
            let keys = self.by_target.entry(deadline.target).or_default();
            let target_index = keys.len();
            keys.push(key);
            target_index
        };
        self.live_index.insert(
            key,
            LiveEntry {
                deadline,
                index,
                target_index,
            },
        );
        self.pending += 1;
        self.live += 1;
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
        for (_, bucket) in due {
            for deadline in &bucket {
                let key = Self::deadline_key(deadline);
                let live_entry = self
                    .live_index
                    .get(&key)
                    .filter(|entry| entry.deadline == *deadline)
                    .copied();
                if let Some(entry) = live_entry {
                    self.live_index.remove(&key);
                    self.unlink_target(key, entry.target_index);
                    self.live -= 1;
                } else {
                    self.stale -= 1;
                }
            }
            self.pending -= bucket.len();
            out.extend(bucket);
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
        let old_index = std::mem::take(&mut self.live_index);
        let old_by_target = std::mem::take(&mut self.by_target);
        let mut new_index = HashMap::with_capacity(old_index.len());
        let mut new_by_target: HashMap<Entity, Vec<DeadlineKey>> =
            HashMap::with_capacity(old_by_target.len());
        let mut live_removed = 0usize;
        let mut stale_removed = 0usize;
        self.buckets.retain(|_, bucket| {
            let mut write = 0;
            for read in 0..bucket.len() {
                let deadline = bucket[read];
                let key = Self::deadline_key(&deadline);
                let was_live = old_index
                    .get(&key)
                    .is_some_and(|entry| entry.deadline == deadline);
                if keep(&deadline) {
                    if was_live {
                        let keys = new_by_target.entry(deadline.target).or_default();
                        let target_index = keys.len();
                        keys.push(key);
                        new_index.insert(
                            key,
                            LiveEntry {
                                deadline,
                                index: write,
                                target_index,
                            },
                        );
                    }
                    bucket[write] = deadline;
                    write += 1;
                } else if was_live {
                    live_removed += 1;
                } else {
                    stale_removed += 1;
                }
            }
            bucket.truncate(write);
            !bucket.is_empty()
        });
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
        let keys = self.by_target.remove(&target);
        if let Some(keys) = keys {
            for key in keys {
                if let Some(entry) = self.live_index.remove(&key)
                    && self
                        .remove_bucket_entry(entry.deadline.tick, entry.index)
                        .is_some()
                {
                    self.pending -= 1;
                    self.live -= 1;
                }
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
