//! Bevy plugin registration and the fixed-tick extension schedule.

use std::time::Duration;

use bevy::prelude::*;

use super::{
    ActorEffects, DEFAULT_TIMESTEP,
    dispatch::dispatch,
    inbox::{Inbox, begin_tick, collect, prepare_work},
};

/// Deterministic fixed-tick phases. Producer systems run in `Collect`;
/// extension modules can attach work around dispatch and simulation using the
/// pre/post sets without changing the core dispatcher.
///
/// The fixed-tick order is:
/// `PreCollect` → `Collect` → `UpdateCapabilities` → `Dispatch` →
/// `ApplyEffects` → `PostEffects` → `Simulate` → `PostSimulate`.
#[derive(SystemSet, Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ActorSet {
    /// Expire effects, advance cooldowns, and update host-side state before
    /// producers emit this tick's messages.
    PreCollect,
    /// AI, input, and host systems emit `ActorMessage` / `CapabilityMessage`.
    Collect,
    /// The runtime drains messages and due timers into per-actor batches.
    UpdateCapabilities,
    /// The statechart and permission coordinator execute.
    Dispatch,
    /// Read this tick's intents and effects; messages written here are
    /// processed on the next tick.
    ApplyEffects,
    /// Attribute, effect, and other extension settlement.
    PostEffects,
    /// Movement, physics, combat, and other simulation.
    Simulate,
    /// Snapshots, debug views, and out-of-band presentation.
    PostSimulate,
}

#[derive(Resource, Clone, Copy, Debug)]
pub struct RuntimeSettings {
    /// Maximum permission patch/fallback rounds per external macrostep.
    pub max_coordination_rounds: usize,
    /// Maximum accepted messages and live timer firings per actor per tick.
    /// Exceeding the limit isolates the actor instead of silently dropping work.
    pub max_events_per_entity: usize,
    /// Used when Bevy has no Time<Fixed> resource. Zero uses the default.
    /// Timer delays are rounded up to at least one tick at scheduling time.
    pub fixed_timestep: Duration,
}

impl Default for RuntimeSettings {
    fn default() -> Self {
        Self {
            max_coordination_rounds: 8,
            max_events_per_entity: 256,
            fixed_timestep: DEFAULT_TIMESTEP,
        }
    }
}

/// How the dispatcher processes independent actors within a fixed tick.
/// This does not select or replace the host Bevy schedule executor.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ActorDispatchMode {
    #[default]
    Serial,
    /// Use Bevy's compute pool at or above this number of distinct targets.
    /// Needs at least two targets and two pool threads; otherwise runs serially.
    /// Guards and actions must not depend on execution order across actors.
    #[cfg(all(feature = "parallel-dispatch", not(target_arch = "wasm32")))]
    Parallel { min_actors: usize },
}

#[derive(Default)]
pub struct ActorRuntimePlugin;

impl Plugin for ActorRuntimePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<RuntimeSettings>()
            .init_resource::<ActorDispatchMode>()
            .init_resource::<Inbox>()
            .init_resource::<ActorEffects>()
            .add_message::<super::ActorMessage>()
            .add_message::<super::CapabilityMessage>()
            .configure_sets(
                FixedUpdate,
                (
                    ActorSet::PreCollect,
                    ActorSet::Collect,
                    ActorSet::UpdateCapabilities,
                    ActorSet::Dispatch,
                    ActorSet::ApplyEffects,
                    ActorSet::PostEffects,
                    ActorSet::Simulate,
                    ActorSet::PostSimulate,
                )
                    .chain(),
            )
            .add_systems(
                FixedUpdate,
                (
                    begin_tick.before(ActorSet::PreCollect),
                    (collect, prepare_work)
                        .chain()
                        .in_set(ActorSet::UpdateCapabilities),
                    dispatch.in_set(ActorSet::Dispatch),
                ),
            )
            .add_systems(Last, collect);
    }
}
