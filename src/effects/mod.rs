//! Gameplay Effect System: data-driven, deterministic effects that coordinate
//! attributes, tags, permissions, durations, periods, stacking, and requests.

mod active;
pub mod parts;
pub use parts::{ActiveEffectParts, ActiveEffectsParts, EffectRuntimeParts};
mod application;
pub mod builder;
mod contribution;
mod definition;
mod dispatch;
mod error;
mod execution;
mod id;
mod instance;
mod lifecycle;
mod metrics;
mod periodic;
mod plugin;
mod registry;
mod request;
mod scheduler;
mod scratch;
mod stacking;
mod validation;

pub use active::ActiveEffects;
#[cfg(feature = "ability-gameplay")]
pub(crate) use application::retime_effect_expiry;
pub use builder::{EffectDefinitionBuilder, EffectRegistryBuilder};
pub use definition::{
    EffectDefinition, EffectModifier, EffectOwnership, EffectPermissions, EffectRequirements,
};
pub use error::{EffectBuildError, EffectError, RemovalReason};
pub use execution::{EffectExecution, ExecutionScaling};
pub use id::{EffectId, EffectInstanceId};
pub use instance::{ActiveEffect, ModifierSources};
pub use metrics::{EffectCounters, EffectPerfStats};
pub use plugin::{EffectPlugin, EffectSet, EffectsPlugin};
pub use registry::EffectRegistry;
pub use request::{
    EffectApplyChange, EffectCommand, EffectEvent, EffectEventKind, EffectReceipt,
    EffectReceiptOutcome, EffectRequest,
};
pub use scheduler::{DeadlineKind, EffectDeadline, EffectSchedule};
pub use stacking::{
    DurationPolicy, EffectCleanup, PeriodFailurePolicy, PeriodPolicy, RemovalPolicy, StackScope,
    StackingPolicy,
};
