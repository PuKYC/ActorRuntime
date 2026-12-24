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
pub mod parts;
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
pub use parts::*;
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

#[cfg(all(test, feature = "ability-gameplay", feature = "assets-json"))]
mod memory_layout_report {
    use std::mem::size_of;

    use crate::{
        ActiveAbilityRuntime, ActiveEffect, ActiveEffects, ActorInstance, AttributeSet,
        EffectDeadline, EffectSchedule, GameplayAbilityState, TagSet,
        ability_gameplay::{
            GameplayAbilityScratch, GameplayActivityIndex, GameplayBindingIndex,
            GameplayCooldownIndex, PendingCooldown, PendingEffectBinding, PeriodicJob,
            TrackedBinding,
        },
        core::timers::TimerQueue,
    };

    #[test]
    fn report_component_and_runtime_sizes() {
        let rows: [(&str, usize); 20] = [
            ("ActorInstance (per entity)", size_of::<ActorInstance>()),
            (
                "GameplayAbilityState (empty component)",
                size_of::<GameplayAbilityState>(),
            ),
            (
                "ActiveAbilityRuntime (single active cast)",
                size_of::<ActiveAbilityRuntime>(),
            ),
            (
                "ActiveEffects (empty component)",
                size_of::<ActiveEffects>(),
            ),
            ("ActiveEffect", size_of::<ActiveEffect>()),
            ("AttributeSet (base storage)", size_of::<AttributeSet>()),
            ("TagSet", size_of::<TagSet>()),
            (
                "EffectSchedule (indexed scheduler)",
                size_of::<EffectSchedule>(),
            ),
            ("EffectDeadline", size_of::<EffectDeadline>()),
            ("TimerQueue (bucket queue)", size_of::<TimerQueue>()),
            (
                "GameplayActivityIndex (per-world index)",
                size_of::<GameplayActivityIndex>(),
            ),
            (
                "GameplayBindingIndex (per-world index)",
                size_of::<GameplayBindingIndex>(),
            ),
            (
                "GameplayCooldownIndex (per-world index)",
                size_of::<GameplayCooldownIndex>(),
            ),
            (
                "GameplayAbilityScratch (per-world scratch)",
                size_of::<GameplayAbilityScratch>(),
            ),
            (
                "TrackedBinding (per tracked effect)",
                size_of::<TrackedBinding>(),
            ),
            ("PendingEffectBinding", size_of::<PendingEffectBinding>()),
            ("PendingCooldown", size_of::<PendingCooldown>()),
            ("PeriodicJob (per periodic cast)", size_of::<PeriodicJob>()),
            (
                "BoundEffectRuntime (inline entry)",
                size_of::<crate::BoundEffectRuntime>(),
            ),
            (
                "ReservedCost (inline entry)",
                size_of::<crate::ReservedCost>(),
            ),
        ];
        for (name, bytes) in rows {
            eprintln!("MEMORY_LAYOUT {name}: {bytes} bytes");
        }
        // Guard against accidental inline-capacity regressions on the hot
        // per-entity components; limits are generous and architecture-aware.
        assert!(size_of::<GameplayAbilityState>() <= 256);
        assert!(size_of::<ActiveAbilityRuntime>() <= 384);
        assert!(size_of::<ActiveEffects>() <= 256);
        assert!(size_of::<ActorInstance>() <= 512);
    }
}
