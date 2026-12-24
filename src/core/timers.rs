//! Host timer queue for deadlines expressed in fixed logical ticks.

use std::cmp::Reverse;
use std::collections::hash_map::Entry;
use std::collections::{BinaryHeap, HashMap, VecDeque};

use bevy::prelude::Entity;
use plusthree::TimerKey;
use smallvec::SmallVec;

/// A due timer that still needs to be consumed immediately before firing.
#[derive(Clone, Debug)]
pub(crate) struct DueTimer {
    pub(crate) entity: Entity,
    pub(crate) key: TimerKey,
    pub(crate) due_tick: u64,
    generation: u64,
}

type LiveTimers = HashMap<Entity, SmallVec<[(TimerKey, u64); 2]>>;

/// Timers are bucketed by deadline. A burst that shares one deadline costs a
/// single heap operation instead of one per timer, while insertion order inside
/// a bucket is generation order, so extraction keeps the canonical
/// (deadline, generation) sequence.
#[derive(Default)]
pub(crate) struct TimerQueue {
    /// Distinct deadlines that still hold entries, earliest first.
    deadlines: BinaryHeap<Reverse<u64>>,
    buckets: HashMap<u64, Vec<DueTimer>>,
    bucket_pool: Vec<Vec<DueTimer>>,
    /// Extracted timers waiting to be handed out, in canonical order.
    staged: VecDeque<DueTimer>,
    live: LiveTimers,
    live_count: usize,
    /// Entries held in the buckets and the staging line, stale ones included.
    queued: usize,
    last_generation: u64,
}

impl TimerQueue {
    pub(crate) fn live_entries(&self) -> impl Iterator<Item = (&DueTimer, u64)> {
        self.buckets
            .values()
            .flatten()
            .chain(&self.staged)
            .filter(|t| self.is_current(t))
            .map(|t| (t, t.generation))
    }

    pub(crate) fn live_len(&self) -> usize {
        self.live_count
    }
    pub(crate) fn schedule(&mut self, entity: Entity, key: TimerKey, due_tick: u64) {
        let Self {
            deadlines,
            buckets,
            bucket_pool,
            live,
            live_count,
            queued,
            last_generation,
            ..
        } = self;
        let generation = last_generation
            .checked_add(1)
            .expect("timer schedule generation overflow");
        *last_generation = generation;

        let keys = live.entry(entity).or_default();
        if let Some((_, existing_generation)) = keys
            .iter_mut()
            .find(|(existing_key, _)| *existing_key == key)
        {
            *existing_generation = generation;
        } else {
            keys.push((key.clone(), generation));
            *live_count += 1;
        }
        let entries = match buckets.entry(due_tick) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                deadlines.push(Reverse(due_tick));
                let mut entries = bucket_pool.pop().unwrap_or_default();
                entries.clear();
                entry.insert(entries)
            }
        };
        entries.push(DueTimer {
            entity,
            key,
            due_tick,
            generation,
        });
        *queued += 1;
        self.compact_if_needed();
    }

    pub(crate) fn cancel(&mut self, entity: Entity, key: &TimerKey) {
        self.remove_live(entity, key, None);
    }

    pub(crate) fn cancel_entity(&mut self, entity: Entity) {
        if let Some(keys) = self.live.remove(&entity) {
            self.live_count -= keys.len();
            self.compact_if_needed();
        }
    }

    /// Extracts the next due timer without committing it to fire.
    #[cfg(test)]
    pub(crate) fn pop_due(&mut self, now: u64) -> Option<DueTimer> {
        self.stage(now);
        let Self {
            staged,
            live,
            queued,
            ..
        } = self;
        while let Some(timer) = staged.pop_front() {
            *queued -= 1;
            if Self::is_live(live, &timer) {
                return Some(timer);
            }
        }
        None
    }

    /// Extracts every due timer into [out] in canonical order.
    pub(crate) fn pop_due_batch(&mut self, now: u64, out: &mut Vec<DueTimer>) {
        self.stage(now);
        let Self {
            staged,
            live,
            queued,
            ..
        } = self;
        for timer in staged.drain(..) {
            *queued -= 1;
            if Self::is_live(live, &timer) {
                out.push(timer);
            }
        }
    }

    /// Moves every bucket whose deadline has arrived into the staging line.
    fn stage(&mut self, now: u64) {
        let Self {
            deadlines,
            buckets,
            bucket_pool,
            staged,
            ..
        } = self;
        while let Some(&Reverse(due_tick)) = deadlines.peek() {
            if due_tick > now {
                break;
            }
            deadlines.pop();
            let Some(mut entries) = buckets.remove(&due_tick) else {
                continue;
            };
            // Entries stay counted while they wait in the staging line.
            staged.extend(entries.drain(..));
            if entries.capacity() > 0 && bucket_pool.len() < 8 {
                bucket_pool.push(entries);
            }
        }
    }

    /// Number of queued timer entries, stale ones included.
    #[cfg(test)]
    fn queued(&self) -> usize {
        self.queued
    }

    /// Tests whether an extracted timer can still be consumed, without consuming it.
    #[cfg_attr(not(feature = "parallel-dispatch"), allow(dead_code))]
    pub(crate) fn is_current(&self, timer: &DueTimer) -> bool {
        Self::is_live(&self.live, timer)
    }

    /// Commits an extracted timer only if no cancel or replacement invalidated it.
    pub(crate) fn consume(&mut self, timer: &DueTimer) -> bool {
        self.remove_live(timer.entity, &timer.key, Some(timer.generation))
    }

    /// Counts live timers, including extracted timers not yet consumed.
    pub(crate) fn pending(&self, entity: Entity) -> usize {
        self.live.get(&entity).map_or(0, |keys| keys.len())
    }

    fn remove_live(&mut self, entity: Entity, key: &TimerKey, generation: Option<u64>) -> bool {
        let Some(keys) = self.live.get_mut(&entity) else {
            return false;
        };
        let Some(position) = keys.iter().position(|(existing, _)| existing == key) else {
            return false;
        };
        if generation.is_some_and(|generation| keys[position].1 != generation) {
            return false;
        }
        keys.swap_remove(position);
        if keys.is_empty() {
            self.live.remove(&entity);
        }
        self.live_count -= 1;
        self.compact_if_needed();
        true
    }

    fn is_live(live: &LiveTimers, timer: &DueTimer) -> bool {
        live.get(&timer.entity).is_some_and(|keys| {
            keys.iter()
                .any(|(key, generation)| *key == timer.key && *generation == timer.generation)
        })
    }

    fn compact_if_needed(&mut self) {
        // Rebuild only when stale entries dominate, with slack for small queues.
        if self.queued <= self.live_count.saturating_mul(2).saturating_add(64) {
            return;
        }
        let Self {
            deadlines,
            buckets,
            staged,
            live,
            queued,
            ..
        } = self;
        deadlines.clear();
        let mut kept = 0;
        buckets.retain(|due_tick, entries| {
            entries.retain(|timer| Self::is_live(live, timer));
            if entries.is_empty() {
                return false;
            }
            kept += entries.len();
            deadlines.push(Reverse(*due_tick));
            true
        });
        staged.retain(|timer| Self::is_live(live, timer));
        kept += staged.len();
        *queued = kept;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orders_by_deadline_then_schedule_order() {
        let mut queue = TimerQueue::default();
        let first = Entity::from_raw_u32(2).unwrap();
        let second = Entity::from_raw_u32(1).unwrap();
        queue.schedule(first, TimerKey::Seq(90), 7);
        queue.schedule(second, TimerKey::Seq(1), 7);
        queue.schedule(second, TimerKey::Seq(2), 3);

        assert!(queue.pop_due(2).is_none());
        for (entity, key, due_tick) in [(second, 2, 3), (first, 90, 7), (second, 1, 7)] {
            let timer = queue.pop_due(7).unwrap();
            assert_eq!(
                (timer.entity, &timer.key, timer.due_tick),
                (entity, &TimerKey::Seq(key), due_tick)
            );
            assert!(queue.consume(&timer));
            assert!(!queue.consume(&timer));
        }
        assert!(queue.pop_due(7).is_none());
    }

    #[test]
    fn batch_extraction_keeps_canonical_order_and_drops_stale_entries() {
        let mut queue = TimerQueue::default();
        let a = Entity::from_raw_u32(1).unwrap();
        let b = Entity::from_raw_u32(2).unwrap();
        queue.schedule(a, TimerKey::Seq(1), 5);
        queue.schedule(b, TimerKey::Seq(2), 5);
        queue.schedule(b, TimerKey::Seq(3), 4);
        queue.schedule(a, TimerKey::Seq(4), 9);
        // Replaces the first entry, whose bucket slot stays behind as stale.
        queue.schedule(a, TimerKey::Seq(1), 5);

        let mut due = Vec::new();
        queue.pop_due_batch(5, &mut due);
        let seen = due
            .iter()
            .map(|timer| (timer.entity, timer.key.clone(), timer.due_tick))
            .collect::<Vec<_>>();
        assert_eq!(
            seen,
            vec![
                (b, TimerKey::Seq(3), 4),
                (b, TimerKey::Seq(2), 5),
                (a, TimerKey::Seq(1), 5),
            ]
        );
        assert_eq!(queue.queued(), 1, "only the future timer is left");
        for timer in &due {
            assert!(queue.consume(timer));
        }
        assert_eq!(queue.pending(a), 1);
        assert_eq!(queue.pending(b), 0);
        assert!(queue.pop_due(8).is_none());
        let future = queue.pop_due(9).unwrap();
        assert_eq!((future.entity, future.key), (a, TimerKey::Seq(4)));
    }

    #[test]
    fn replacing_an_queued_key_discards_the_old_heap_entry() {
        let mut queue = TimerQueue::default();
        let entity = Entity::PLACEHOLDER;
        queue.schedule(entity, TimerKey::Seq(1), 2);
        queue.schedule(entity, TimerKey::Seq(2), 8);
        queue.schedule(entity, TimerKey::Seq(1), 8);

        assert_eq!(queue.pending(entity), 2);
        assert!(queue.pop_due(7).is_none());
        for key in [2, 1] {
            let timer = queue.pop_due(8).unwrap();
            assert_eq!(timer.key, TimerKey::Seq(key));
            assert!(queue.consume(&timer));
        }
    }

    #[test]
    fn stale_batch_item_cannot_consume_replacement() {
        let mut queue = TimerQueue::default();
        let entity = Entity::PLACEHOLDER;
        let a = TimerKey::Seq(1);
        let b = TimerKey::Seq(2);
        queue.schedule(entity, a.clone(), 5);
        queue.schedule(entity, b.clone(), 5);

        let due_a = queue.pop_due(5).unwrap();
        let old_b = queue.pop_due(5).unwrap();
        assert_eq!(due_a.key, a);
        assert_eq!(old_b.key, b);
        assert!(queue.is_current(&due_a));
        assert!(queue.is_current(&old_b));
        assert_eq!(queue.pending(entity), 2);
        assert!(queue.consume(&due_a));
        assert!(!queue.is_current(&due_a));

        // Firing A cancels and re-arms B before the dispatcher reaches old B.
        queue.cancel(entity, &b);
        assert!(!queue.is_current(&old_b));
        assert_eq!(queue.pending(entity), 0);
        queue.schedule(entity, b.clone(), 11);
        assert!(!queue.is_current(&old_b));
        assert!(!queue.consume(&old_b));
        assert_eq!(queue.pending(entity), 1);
        assert!(queue.pop_due(10).is_none());

        let new_b = queue.pop_due(11).unwrap();
        assert_eq!(new_b.key, b);
        assert_eq!(new_b.due_tick, 11);
        assert!(queue.is_current(&new_b));
        assert!(queue.consume(&new_b));
        assert!(!queue.is_current(&new_b));
        assert_eq!(queue.pending(entity), 0);
    }

    #[test]
    fn consuming_a_canceled_key_preserves_other_live_entries() {
        let mut queue = TimerQueue::default();
        let entity = Entity::PLACEHOLDER;
        let canceled = TimerKey::Seq(1);
        let later = TimerKey::Seq(2);
        queue.schedule(entity, canceled.clone(), 3);
        queue.schedule(entity, later.clone(), 5);
        let due = queue.pop_due(3).unwrap();

        queue.cancel(entity, &canceled);
        assert!(!queue.consume(&due));
        assert_eq!(queue.pending(entity), 1);
        assert_eq!(queue.live_count, 1);
        assert!(queue.pop_due(4).is_none());

        let due = queue.pop_due(5).unwrap();
        assert_eq!(due.key, later);
        assert!(queue.consume(&due));
        assert_eq!(queue.live_count, 0);
        assert!(!queue.live.contains_key(&entity));
    }

    #[test]
    fn cancel_entity_invalidates_extracted_and_queued_timers_for_that_incarnation() {
        let mut queue = TimerQueue::default();
        let entity = Entity::from_raw_u32(1).unwrap();
        let recycled = Entity::from_index_and_generation(
            entity.index(),
            entity.generation().after_versions(1),
        );
        queue.schedule(entity, TimerKey::Seq(1), 3);
        queue.schedule(entity, TimerKey::Seq(2), 4);
        queue.schedule(recycled, TimerKey::Seq(1), 5);
        let extracted = queue.pop_due(3).unwrap();

        queue.cancel_entity(entity);
        assert_eq!(queue.pending(entity), 0);
        assert!(!queue.consume(&extracted));
        assert!(queue.pop_due(4).is_none());
        assert_eq!(queue.pending(recycled), 1);
        let timer = queue.pop_due(5).unwrap();
        assert_eq!(timer.entity, recycled);
        assert!(queue.consume(&timer));
    }

    #[test]
    fn repeated_replacements_do_not_accumulate_stale_heap_entries() {
        let mut queue = TimerQueue::default();
        let entity = Entity::PLACEHOLDER;
        queue.schedule(entity, TimerKey::Seq(1), 1);
        let extracted = queue.pop_due(1).unwrap();
        for due_tick in 2..400 {
            queue.schedule(entity, TimerKey::Seq(2), due_tick);
        }

        assert!(queue.queued() < 100);
        assert_eq!(queue.pending(entity), 2);
        assert!(queue.consume(&extracted));
        assert!(queue.pop_due(398).is_none());
        let timer = queue.pop_due(399).unwrap();
        assert!(queue.consume(&timer));
    }

    #[test]
    #[should_panic(expected = "timer schedule generation overflow")]
    fn schedule_never_wraps_generation() {
        let mut queue = TimerQueue {
            last_generation: u64::MAX,
            ..Default::default()
        };
        queue.schedule(Entity::PLACEHOLDER, TimerKey::Seq(1), 0);
    }

    #[test]
    fn randomized_operations_match_reference_model() {
        use std::collections::HashMap;

        let entities: Vec<Entity> = (1..=6)
            .map(|index| Entity::from_raw_u32(index).unwrap())
            .collect();
        let keys: [TimerKey; 5] = [
            TimerKey::Seq(0),
            TimerKey::Seq(1),
            TimerKey::Seq(2),
            TimerKey::Seq(3),
            TimerKey::Seq(4),
        ];
        let mut queue = TimerQueue::default();
        // Reference model: (entity, key index) -> (due tick, schedule generation).
        let mut model: HashMap<(Entity, u32), (u64, u64)> = HashMap::new();
        let mut generation = 0u64;
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut random = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let mut now = 0u64;
        for _ in 0..1_000 {
            let op = random() % 100;
            let entity = entities[(random() % entities.len() as u64) as usize];
            let key_index = (random() % keys.len() as u64) as u32;
            let key = keys[key_index as usize].clone();
            match op {
                0..=44 => {
                    let due_tick = now + random() % 12;
                    queue.schedule(entity, key, due_tick);
                    generation += 1;
                    model.insert((entity, key_index), (due_tick, generation));
                }
                45..=59 => {
                    queue.cancel(entity, &key);
                    model.remove(&(entity, key_index));
                }
                60..=69 => {
                    queue.cancel_entity(entity);
                    model.retain(|(candidate, _), _| *candidate != entity);
                }
                _ => {
                    if random().is_multiple_of(4) {
                        now += 1 + random() % 4;
                    }
                    let mut expected: Vec<_> = model
                        .iter()
                        .filter(|(_, (due_tick, _))| *due_tick <= now)
                        .map(|(&(entity, key_index), &(due_tick, generation))| {
                            (due_tick, generation, entity, key_index)
                        })
                        .collect();
                    expected.sort_unstable();
                    let mut timers = Vec::new();
                    queue.pop_due_batch(now, &mut timers);
                    let actual: Vec<_> = timers
                        .iter()
                        .map(|timer| {
                            (
                                timer.due_tick,
                                timer.generation,
                                timer.entity,
                                timer_key_index(&timer.key),
                            )
                        })
                        .collect();
                    assert_eq!(actual, expected);
                    for timer in &timers {
                        assert!(queue.is_current(timer));
                        assert!(queue.consume(timer));
                        assert!(!queue.consume(timer));
                        model.remove(&(timer.entity, timer_key_index(&timer.key)));
                    }
                }
            }
            for &entity in &entities {
                let expected = model
                    .keys()
                    .filter(|(candidate, _)| *candidate == entity)
                    .count();
                assert_eq!(queue.pending(entity), expected);
            }
        }
        let mut timers = Vec::new();
        queue.pop_due_batch(u64::MAX, &mut timers);
        let mut expected: Vec<_> = model
            .iter()
            .map(|(&(entity, key_index), &(due_tick, generation))| {
                (due_tick, generation, entity, key_index)
            })
            .collect();
        expected.sort_unstable();
        let actual: Vec<_> = timers
            .iter()
            .map(|timer| {
                (
                    timer.due_tick,
                    timer.generation,
                    timer.entity,
                    timer_key_index(&timer.key),
                )
            })
            .collect();
        assert_eq!(actual, expected);
        for timer in &timers {
            assert!(queue.is_current(timer));
            assert!(queue.consume(timer));
        }
        assert_eq!(queue.queued(), 0);
        assert_eq!(queue.live_count, 0);
    }

    fn timer_key_index(key: &TimerKey) -> u32 {
        match key {
            TimerKey::Seq(index) => *index,
            _ => unreachable!("randomized test uses sequential timer keys"),
        }
    }
}
