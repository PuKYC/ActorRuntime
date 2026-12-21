//! A shared, immutable statechart with ordered per-actor dispatch for Bevy.

mod abilities;
#[cfg(feature = "assets-json")]
mod assets;
mod builder;
mod core;
mod dispatcher;
mod perf;
mod permissions;
pub mod prelude;
mod prototype;

pub(crate) use core::{adapter, graph, model, timers};

pub use builder::{
    AbilityBuilder, ActorBuilder, ArchetypeBuilder, StateBuilder, StateKindBuilder,
    TransitionBuilder, TriggerBuilder,
};
#[cfg(feature = "assets-json")]
pub use assets::{CallbackRegistry, LoadError, RegistryError, load_actor_runtime};
pub use core::adapter::{ActionArgs, ActionWriter, GuardFn, RegisteredAction};
pub use core::graph::{ActorRuntime, BuildError};
pub use core::model::{
    AbilityId, AbilityPhase, AbilitySpec, AbilityTemplate, ActionInstanceId, ActionIntent,
    ActorEffect, ActorEvent, ArchetypeId, CapabilityId, EventId, MovementIntent, StateKey,
};
pub use dispatcher::{
    ActorDispatchMode, ActorEffects, ActorInstance, ActorMessage, ActorOrder, ActorRuntimePlugin,
    ActorSet, CapabilityMessage, CapabilityUpdate, RuntimeSettings, SpawnError, spawn_actor,
};
pub use perf::Sections as DispatchSections;
pub use permissions::{MovementModifiers, PermissionSource, SourceToken};
pub use prototype::prototype;
