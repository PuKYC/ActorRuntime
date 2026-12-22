//! Effect runtime profiling counters. Timing fields are populated only when
//! the `perf-effects` feature is enabled; the resources themselves are always
//! available so tools can inspect stable types without feature-specific APIs.

use bevy::prelude::{Resource, World};

#[cfg(feature = "perf-effects")]
use std::time::Instant;

/// Per-tick nanosecond totals for effect runtime phases.
#[derive(Default, Resource, Clone, Debug)]
pub struct EffectPerfStats {
    pub lifecycle_ns: u64,
    pub deadline_ns: u64,
    pub request_sort_ns: u64,
    pub validation_ns: u64,
    pub application_ns: u64,
    pub removal_ns: u64,
    pub execution_ns: u64,
    pub permission_ns: u64,
    pub compact_ns: u64,
    pub settlement_ns: u64,
}

/// Per-tick operation counts. These are useful for checking that profiling
/// and optimization preserve the same logical work.
#[derive(Default, Resource, Clone, Debug)]
pub struct EffectCounters {
    pub applied: u64,
    pub removed: u64,
    pub refreshed: u64,
    pub stacked: u64,
    pub periodic: u64,
    pub rejected: u64,
    pub scanned_entities: u64,
    pub scanned_instances: u64,
    pub processed_deadlines: u64,
    pub stale_deadlines: u64,
    pub compactions: u64,
}

/// Reset per-tick profiling state. Called at the start of `PreCollect`.
pub(crate) fn begin_tick(world: &mut World) {
    #[cfg(feature = "perf-effects")]
    {
        if let Some(mut stats) = world.get_resource_mut::<EffectPerfStats>() {
            *stats = EffectPerfStats::default();
        }
        if let Some(mut counters) = world.get_resource_mut::<EffectCounters>() {
            *counters = EffectCounters::default();
        }
    }
    #[cfg(not(feature = "perf-effects"))]
    let _ = world;
}

#[cfg(feature = "perf-effects")]
pub(crate) struct PhaseMark(Instant);

#[cfg(feature = "perf-effects")]
pub(crate) fn mark() -> PhaseMark {
    PhaseMark(Instant::now())
}

#[cfg(feature = "perf-effects")]
pub(crate) fn finish(
    world: &mut World,
    mark: PhaseMark,
    field: fn(&mut EffectPerfStats) -> &mut u64,
) {
    let elapsed = mark.0.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64;
    if let Some(mut stats) = world.get_resource_mut::<EffectPerfStats>() {
        let value = field(&mut stats);
        *value = value.saturating_add(elapsed);
    }
}

#[cfg(not(feature = "perf-effects"))]
pub(crate) struct PhaseMark;

#[cfg(not(feature = "perf-effects"))]
#[inline]
pub(crate) fn mark() -> PhaseMark {
    PhaseMark
}

#[cfg(not(feature = "perf-effects"))]
#[inline]
pub(crate) fn finish(
    _world: &mut World,
    _mark: PhaseMark,
    _field: fn(&mut EffectPerfStats) -> &mut u64,
) {
}

#[inline]
pub(crate) fn count(world: &mut World, field: fn(&mut EffectCounters) -> &mut u64) {
    #[cfg(feature = "perf-effects")]
    if let Some(mut counters) = world.get_resource_mut::<EffectCounters>() {
        let value = field(&mut counters);
        *value = value.saturating_add(1);
    }
    #[cfg(not(feature = "perf-effects"))]
    let _ = (world, field);
}

#[inline]
pub(crate) fn add_count(
    world: &mut World,
    field: fn(&mut EffectCounters) -> &mut u64,
    amount: u64,
) {
    #[cfg(feature = "perf-effects")]
    if let Some(mut counters) = world.get_resource_mut::<EffectCounters>() {
        let value = field(&mut counters);
        *value = value.saturating_add(amount);
    }
    #[cfg(not(feature = "perf-effects"))]
    let _ = (world, field, amount);
}
