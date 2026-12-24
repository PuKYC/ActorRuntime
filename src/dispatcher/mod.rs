//! Fixed-tick Bevy integration. One dispatcher drives all actor snapshots.

mod dispatch;
mod inbox;
pub(crate) mod lifecycle;
pub(crate) mod parts;
mod plugin;
mod reconcile;

#[cfg(all(feature = "parallel-dispatch", not(target_arch = "wasm32")))]
mod parallel;

#[cfg(test)]
mod tests;

use std::time::Duration;

use bevy::prelude::{Entity, Fixed, Resource, Time};

use crate::{ActorEffect, perf::Sections, timers::TimerQueue};

pub use inbox::{ActorMessage, ActorOrder, ActorProducer, CapabilityMessage, CapabilityUpdate};
pub use lifecycle::{ActorInstance, SpawnError, spawn_actor};
pub use plugin::{
    ActorDispatchMode, ActorRuntimePlugin, ActorSet, ExtensionIdAllocator, RuntimeSettings,
};

pub(crate) use lifecycle::runtime_discarded;

const DEFAULT_TIMESTEP: Duration = Duration::from_micros(15_625);

pub(super) fn timestep(fixed: Option<&Time<Fixed>>, settings: &RuntimeSettings) -> Duration {
    let step = fixed.map_or(settings.fixed_timestep, Time::timestep);
    if step.is_zero() {
        DEFAULT_TIMESTEP
    } else {
        step
    }
}

/// Stable outputs and diagnostics from the most recent fixed dispatch.
/// Spawning installs timers and intents immediately, but its notifications
/// are published on the next tick. Effects are not a persistent event log.
#[derive(Resource, Default)]
pub struct ActorEffects {
    pub(super) tick: u64,
    pub(super) parallel_tasks: usize,
    pub(super) sections: Sections,
    pub(super) effects: Vec<(Entity, ActorEffect)>,
    pub(super) initial: Vec<(Entity, ActorEffect)>,
    pub(super) diagnostics: Vec<(Entity, String)>,
    pub(super) timers: TimerQueue,
    pub(super) deaths: Vec<Entity>,
}

impl ActorEffects {
    pub fn effects(&self) -> &[(Entity, ActorEffect)] {
        &self.effects
    }

    pub fn diagnostics(&self) -> &[(Entity, String)] {
        &self.diagnostics
    }

    pub fn tick(&self) -> u64 {
        self.tick
    }

    /// Number of chunks submitted to Bevy's compute pool this tick. Zero
    /// means serial dispatch. This is not a count of distinct OS threads.
    pub fn parallel_tasks(&self) -> usize {
        self.parallel_tasks
    }

    pub fn pending_timers(&self, entity: Entity) -> usize {
        self.timers.pending(entity)
    }

    /// Phase attribution for this tick. Empty unless built with
    /// `perf-sections`. The parallel path sums worker time, so the parts can
    /// exceed the dispatch wall clock.
    pub fn sections(&self) -> Sections {
        self.sections
    }

    #[cfg(feature = "effects")]
    pub(crate) fn take_deaths_into(&mut self, out: &mut Vec<Entity>) {
        out.append(&mut self.deaths);
    }
}

#[derive(Clone, Copy)]
pub(super) struct Tick {
    pub(super) now: u64,
    pub(super) step: Duration,
    pub(super) max_coordination_rounds: usize,
    pub(super) max_events_per_entity: usize,
}

impl Tick {
    pub(super) fn new(now: u64, fixed: Option<&Time<Fixed>>, settings: &RuntimeSettings) -> Self {
        Self {
            now,
            step: timestep(fixed, settings),
            max_coordination_rounds: settings.max_coordination_rounds,
            max_events_per_entity: settings.max_events_per_entity,
        }
    }
}
