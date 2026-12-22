//! Gameplay Effect System: data-driven, deterministic effects that coordinate
//! attributes, tags, permissions, durations, periods, stacking, and requests.

mod active;
pub mod builder;
mod definition;
mod error;
mod execution;
mod id;
mod instance;
mod metrics;
mod plugin;
mod registry;
mod request;
mod scheduler;
mod stacking;

pub use active::ActiveEffects;
pub use builder::{EffectDefinitionBuilder, EffectRegistryBuilder};
pub use definition::{EffectDefinition, EffectModifier, EffectPermissions, EffectRequirements};
pub use error::{EffectBuildError, EffectError, RemovalReason};
pub use execution::{EffectExecution, ExecutionScaling};
pub use id::{EffectId, EffectInstanceId};
pub use instance::ActiveEffect;
pub use metrics::{EffectCounters, EffectPerfStats};
pub use plugin::{EffectPlugin, EffectsPlugin};
pub use registry::EffectRegistry;
pub use request::{EffectCommand, EffectEvent, EffectEventKind, EffectRequest};
pub use scheduler::{DeadlineKind, EffectDeadline, EffectSchedule};
pub use stacking::{
    DurationPolicy, EffectCleanup, PeriodFailurePolicy, PeriodPolicy, RemovalPolicy, StackScope,
    StackingPolicy,
};
