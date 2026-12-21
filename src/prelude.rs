//! Common ActorRuntime imports for host games and extension plugins.
//!
//! Bevy types are intentionally not re-exported. Import Bevy explicitly so
//! both preludes stay visible at the call site:
//!
//! ```
//! use bevy::prelude::*;
//! use actor_runtime::prelude::*;
//! ```
//!
//! Extension modules that only need the public interfaces can import this
//! prelude and register systems in the documented [`ActorSet`]
//! phases.

pub use crate::{
    AbilityId, AbilityPhase, AbilitySpec, AbilityTemplate, ActionArgs, ActionInstanceId,
    ActionIntent, ActionWriter, ActorDispatchMode, ActorEffect, ActorEffects, ActorEvent,
    ActorInstance, ActorMessage, ActorOrder, ActorProducer, ActorRuntime, ActorRuntimePlugin,
    ActorSet, BuildError, CapabilityId, CapabilityMessage, CapabilityUpdate, EventId,
    ExtensionIdAllocator, GuardFn, MovementIntent, MovementModifiers, PermissionSource,
    RegisteredAction, RuntimeSettings, SourceToken, SourceTokenAllocator, SpawnError, StateKey,
    spawn_actor,
};

pub use crate::builder::{
    AbilityBuilder, ActorBuilder, ArchetypeBuilder, StateBuilder, StateKindBuilder,
    TransitionBuilder, TriggerBuilder,
};

#[cfg(feature = "assets-json")]
pub use crate::{CallbackRegistry, LoadError, RegistryError, load_actor_runtime};
