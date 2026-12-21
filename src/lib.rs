//! A shared, immutable statechart with ordered per-actor dispatch for Bevy.

mod abilities;
mod adapter;
mod assets;
mod dispatcher;
mod graph;
mod model;
mod perf;
mod permissions;
mod prototype;
mod timers;

pub use adapter::{ActionArgs, ActionWriter, GuardFn, RegisteredAction};
pub use assets::{CallbackRegistry, LoadError, RegistryError, load_actor_runtime};
pub use dispatcher::{
    ActorDispatchMode, ActorEffects, ActorInstance, ActorMessage, ActorOrder, ActorRuntimePlugin,
    ActorSet, CapabilityMessage, CapabilityUpdate, RuntimeSettings, SpawnError, spawn_actor,
};
pub use graph::{ActorRuntime, BuildError};
pub use model::{
    AbilityId, AbilityPhase, AbilitySpec, AbilityTemplate, ActionInstanceId, ActionIntent,
    ActorEffect, ActorEvent, ArchetypeId, CapabilityId, EventId, MovementIntent, StateKey,
};
pub use perf::Sections as DispatchSections;
pub use permissions::{MovementModifiers, PermissionSource, SourceToken};
pub use prototype::prototype;
