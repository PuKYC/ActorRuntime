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

#[cfg(feature = "attributes")]
pub use crate::{
    AttributeBuildError, AttributeBuilder, AttributeChange, AttributeChanged, AttributeDefinition,
    AttributeError, AttributeId, AttributeKind, AttributeModifier, AttributePlugin,
    AttributeRegistry, AttributeRegistryBuilder, AttributeSet, AttributeValue, AttributesPlugin,
    ModifierOp, calculate_attribute, settle_attributes,
};

#[cfg(feature = "effects")]
pub use crate::{
    ActiveEffect, ActiveEffects, DeadlineKind, DurationPolicy, EffectApplyChange, EffectBuildError,
    EffectCleanup, EffectCommand, EffectCounters, EffectDeadline, EffectDefinition,
    EffectDefinitionBuilder, EffectError, EffectEvent, EffectEventKind, EffectExecution, EffectId,
    EffectInstanceId, EffectModifier, EffectOwnership, EffectPerfStats, EffectPermissions,
    EffectPlugin, EffectReceipt, EffectReceiptOutcome, EffectRegistry, EffectRegistryBuilder,
    EffectRequest, EffectRequirements, EffectSchedule, EffectSet, EffectsPlugin, ExecutionScaling,
    ModifierSources, PeriodFailurePolicy, PeriodPolicy, RemovalPolicy, RemovalReason, StackScope,
    StackingPolicy,
};

#[cfg(feature = "ability-gameplay")]
pub use crate::{
    AbilityCost, AbilityEffectBinding, AbilityEffectTarget, AbilityEffectTrigger,
    AbilityFailureReason, AbilityInternalError, AbilityInterruptReason, AbilityRequirements,
    AbilityResourceQuery, AbilityStatusView, AbilityTagRequirements, AbilityTargetInvalidation,
    AbilityTargetKind, AbilityTargetPolicy, AbilityTargetValidator, AbilityTargeting,
    AbilityTargets, ActiveAbilityRuntime, AttributeComparison, AttributeRequirement,
    BoundEffectRuntime, CooldownCommand, CooldownInfo, CooldownKind, CooldownQuery, CooldownRule,
    CooldownSpec, CooldownStartTiming, CooldownStatus, CooldownTarget, CostTiming,
    GameplayAbilityBuildError, GameplayAbilityBuilder, GameplayAbilityDefinition,
    GameplayAbilityEvent, GameplayAbilityEventKind, GameplayAbilityPlugin, GameplayAbilityQuery,
    GameplayAbilityRegistry, GameplayAbilityRequest, GameplayAbilityState,
    GameplayAbilityTargetRequest, GameplayCooldownRequest, PeriodicAbility, ReservedCost,
    ResolvedCooldownKey,
};

#[cfg(feature = "tags")]
pub use crate::{
    TagBuildError, TagBuilder, TagContribution, TagDefinition, TagId, TagPlugin, TagQuery,
    TagRegistry, TagRegistryBuilder, TagSet, TagsPlugin,
};

#[cfg(all(feature = "assets-json", feature = "attributes"))]
pub use crate::load_attribute_registry;
#[cfg(all(feature = "assets-json", feature = "tags"))]
pub use crate::load_tag_registry;
pub use crate::parts::*;
#[cfg(feature = "assets-json")]
pub use crate::{CallbackRegistry, LoadError, RegistryError, load_actor_runtime};
