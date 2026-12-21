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

#[cfg(feature = "assets-json")]
pub use assets::{CallbackRegistry, LoadError, RegistryError, load_actor_runtime};
pub use builder::{
    AbilityBuilder, ActorBuilder, ArchetypeBuilder, StateBuilder, StateKindBuilder,
    TransitionBuilder, TriggerBuilder,
};
pub use core::adapter::{ActionArgs, ActionWriter, GuardFn, RegisteredAction};
pub use core::graph::{ActorRuntime, BuildError};
pub use core::model::{
    AbilityId, AbilityPhase, AbilitySpec, AbilityTemplate, ActionInstanceId, ActionIntent,
    ActorEffect, ActorEvent, ArchetypeId, CapabilityId, EventId, MovementIntent, StateKey,
};
pub use dispatcher::{
    ActorDispatchMode, ActorEffects, ActorInstance, ActorMessage, ActorOrder, ActorProducer,
    ActorRuntimePlugin, ActorSet, CapabilityMessage, CapabilityUpdate, ExtensionIdAllocator,
    RuntimeSettings, SpawnError, spawn_actor,
};
pub use perf::Sections as DispatchSections;
pub use permissions::{MovementModifiers, PermissionSource, SourceToken, SourceTokenAllocator};
pub use prototype::prototype;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDocTests;

#[cfg(doctest)]
#[doc = include_str!("../EXTENDING.md")]
struct ExtendingDocTests;
