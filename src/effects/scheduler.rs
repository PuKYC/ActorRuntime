//! Deterministic deadline buckets for active effect expiry and periods.

use std::collections::BTreeMap;

use bevy::prelude::{Entity, Resource};

use super::{EffectInstanceId, id::EffectId};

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
        let rest = if now == u64::MAX {
            BTreeMap::new()
        } else {
            self.buckets.split_off(&(now + 1))
        };
        let due = std::mem::replace(&mut self.buckets, rest);
        let mut out = Vec::new();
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
        out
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
