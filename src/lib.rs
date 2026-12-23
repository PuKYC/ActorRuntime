//! A shared, immutable statechart with ordered per-actor dispatch for Bevy.

mod abilities;
#[cfg(feature = "ability-gameplay")]
pub mod ability_gameplay;
#[cfg(feature = "assets-json")]
mod assets;
#[cfg(feature = "attributes")]
pub mod attributes;
mod builder;
mod core;
mod dispatcher;
#[cfg(feature = "effects")]
pub mod effects;
mod perf;
mod permissions;
pub mod prelude;
mod prototype;
#[cfg(feature = "tags")]
pub mod tags;

pub(crate) use core::{adapter, graph, model, timers};

#[cfg(feature = "ability-gameplay")]
pub use ability_gameplay::{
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
#[cfg(all(feature = "assets-json", feature = "attributes"))]
pub use assets::load_attribute_registry;
#[cfg(all(feature = "assets-json", feature = "tags"))]
pub use assets::load_tag_registry;
#[cfg(feature = "assets-json")]
pub use assets::{CallbackRegistry, LoadError, RegistryError, load_actor_runtime};
#[cfg(feature = "attributes")]
pub use attributes::{
    AttributeBuildError, AttributeBuilder, AttributeChange, AttributeChanged, AttributeDefinition,
    AttributeError, AttributeId, AttributeKind, AttributeModifier, AttributePlugin,
    AttributeRegistry, AttributeRegistryBuilder, AttributeSet, AttributeValue, AttributesPlugin,
    ModifierOp, calculate_attribute, settle_attributes,
};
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
#[cfg(feature = "effects")]
pub use effects::{
    ActiveEffect, ActiveEffects, DeadlineKind, DurationPolicy, EffectApplyChange, EffectBuildError,
    EffectCleanup, EffectCommand, EffectCounters, EffectDeadline, EffectDefinition,
    EffectDefinitionBuilder, EffectError, EffectEvent, EffectEventKind, EffectExecution, EffectId,
    EffectInstanceId, EffectModifier, EffectOwnership, EffectPerfStats, EffectPermissions,
    EffectPlugin, EffectReceipt, EffectReceiptOutcome, EffectRegistry, EffectRegistryBuilder,
    EffectRequest, EffectRequirements, EffectSchedule, EffectSet, EffectsPlugin, ExecutionScaling,
    ModifierSources, PeriodFailurePolicy, PeriodPolicy, RemovalPolicy, RemovalReason, StackScope,
    StackingPolicy,
};
pub use perf::Sections as DispatchSections;
pub use permissions::{MovementModifiers, PermissionSource, SourceToken, SourceTokenAllocator};
pub use prototype::prototype;
#[cfg(feature = "tags")]
pub use tags::{
    TagBuildError, TagBuilder, TagContribution, TagDefinition, TagId, TagPlugin, TagQuery,
    TagRegistry, TagRegistryBuilder, TagSet, TagsPlugin,
};

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDocTests;

#[cfg(doctest)]
#[doc = include_str!("../EXTENDING.md")]
struct ExtendingDocTests;
