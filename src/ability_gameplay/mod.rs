//! Optional gameplay ability integration built on the existing ability state
//! machine, attributes, tags, effects, and deterministic dispatcher.
//!
//! Enable the `ability-gameplay` Cargo feature to use this module. Abilities
//! without a gameplay declaration keep the original v2.4 behavior unchanged.

mod cooldown;
pub mod parts;
pub use parts::{
    ActiveAbilityParts, BoundEffectParts, GameplayAbilityParts, PendingActivationParts,
    ResolvedTargetsParts,
};
mod definition;
mod plugin;
mod query;
mod registry;
mod state;
mod targeting;

pub use cooldown::{
    CooldownCommand, CooldownInfo, CooldownQuery, CooldownStatus, CooldownTarget,
    GameplayCooldownRequest,
};
pub use definition::{
    AbilityCost, AbilityEffectBinding, AbilityEffectTarget, AbilityEffectTrigger,
    AbilityRequirements, AbilityTagRequirements, AbilityTargetPolicy, AttributeComparison,
    AttributeRequirement, CooldownKind, CooldownSpec, CooldownStartTiming, CostTiming,
    GameplayAbilityBuilder, GameplayAbilityDefinition, PeriodicAbility,
};
pub use plugin::GameplayAbilityPlugin;
pub use query::{AbilityResourceQuery, AbilityStatusView, GameplayAbilityQuery};
pub use registry::{
    CooldownRule, GameplayAbilityBuildError, GameplayAbilityRegistry, ResolvedCooldownKey,
};
pub use state::{
    AbilityFailureReason, AbilityInternalError, AbilityInterruptReason, ActiveAbilityRuntime,
    BoundEffectRuntime, GameplayAbilityEvent, GameplayAbilityEventKind, GameplayAbilityRequest,
    GameplayAbilityState, GameplayAbilityTargetRequest, ReservedCost,
};
pub use targeting::{
    AbilityTargetInvalidation, AbilityTargetKind, AbilityTargetValidator, AbilityTargeting,
    AbilityTargets,
};

#[cfg(all(test, feature = "assets-json"))]
pub(crate) use cooldown::GameplayCooldownIndex;
pub(crate) use registry::{PreparedGameplayRegistry, prepare_gameplay_registry};
#[cfg(all(test, feature = "assets-json"))]
pub(crate) use state::{
    GameplayAbilityScratch, GameplayActivityIndex, GameplayBindingIndex, PendingCooldown,
    PendingEffectBinding, PeriodicJob, TrackedBinding,
};
