//! Deterministic deadline buckets for active effect expiry and periods.

use std::collections::BTreeMap;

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

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum DeadlineKind {
    Expire,
    Period,
}

#[derive(Resource, Default, Debug)]
pub struct EffectSchedule {
    buckets: BTreeMap<u64, Vec<EffectDeadline>>,
    pending: usize,
}

impl EffectSchedule {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, deadline: EffectDeadline) {
        self.buckets
            .entry(deadline.tick)
            .or_default()
            .push(deadline);
        self.pending += 1;
    }

    pub fn pending(&self) -> usize {
        self.pending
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
        let rest = if now == u64::MAX {
            BTreeMap::new()
        } else {
            self.buckets.split_off(&(now + 1))
        };
        let due = std::mem::replace(&mut self.buckets, rest);
        for (_, mut bucket) in due {
            out.append(&mut bucket);
        }
        self.pending = self.buckets.values().map(Vec::len).sum();
        out.sort_by_key(|deadline| {
            (
                deadline.tick,
                deadline.kind,
                deadline.target,
                deadline.instance,
            )
        });
    }

    /// Retain only deadlines accepted by `keep`, removing empty buckets and
    /// returning the number of discarded deadlines.
    pub fn compact(&mut self, mut keep: impl FnMut(&EffectDeadline) -> bool) -> usize {
        let before = self.pending;
        self.buckets.retain(|_, bucket| {
            bucket.retain(|deadline| keep(deadline));
            !bucket.is_empty()
        });
        self.pending = self.buckets.values().map(Vec::len).sum();
        before - self.pending
    }

    pub fn remove_entity(&mut self, target: Entity) {
        self.buckets.retain(|_, bucket| {
            bucket.retain(|deadline| deadline.target != target);
            !bucket.is_empty()
        });
        self.pending = self.buckets.values().map(Vec::len).sum();
    }

    pub fn clear(&mut self) {
        self.buckets.clear();
        self.pending = 0;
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

fn live_deadline_count(world: &mut World) -> usize {
    let mut count = 0;
    let mut query = world.query::<&ActiveEffects>();
    for active in query.iter(world) {
        for effect in active.iter() {
            if effect.expire_tick.is_some() {
                count += 1;
            }
            if let Some(next) = effect.next_period_tick
                && effect.expire_tick.is_none_or(|expire| next < expire)
            {
                count += 1;
            }
        }
    }
    count
}

pub(crate) fn compact_effect_schedule_if_needed(world: &mut World) {
    let mark = metrics::mark();
    let Some(pending) = world
        .get_resource::<EffectSchedule>()
        .map(EffectSchedule::pending)
    else {
        metrics::finish(world, mark, |stats| &mut stats.compact_ns);
        return;
    };
    if pending <= 4096 {
        metrics::finish(world, mark, |stats| &mut stats.compact_ns);
        return;
    }
    let live = live_deadline_count(world);
    if pending <= live.saturating_mul(4) {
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
