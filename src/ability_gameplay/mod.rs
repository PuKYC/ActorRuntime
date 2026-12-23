//! Optional gameplay ability integration built on the existing ability state
//! machine, attributes, tags, effects, and deterministic dispatcher.
//!
//! Enable the `ability-gameplay` Cargo feature to use this module. Abilities
//! without a gameplay declaration keep the original v2.4 behavior unchanged.

mod definition;
mod plugin;
mod registry;
mod state;

pub use definition::{
    AbilityCost, AbilityEffectBinding, AbilityEffectTarget, AbilityEffectTrigger,
    AbilityRequirements, AbilityTagRequirements, AbilityTargetPolicy, AttributeComparison,
    AttributeRequirement, CooldownKind, CooldownSpec, CooldownStartTiming, CostTiming,
    GameplayAbilityBuilder, GameplayAbilityDefinition, PeriodicAbility,
};
pub use plugin::GameplayAbilityPlugin;
pub use registry::{
    CooldownRule, GameplayAbilityBuildError, GameplayAbilityRegistry, ResolvedCooldownKey,
};
pub use state::{
    AbilityFailureReason, AbilityInternalError, AbilityInterruptReason, ActiveAbilityRuntime,
    BoundEffectRuntime, GameplayAbilityEvent, GameplayAbilityEventKind, GameplayAbilityRequest,
    GameplayAbilityState, ReservedCost,
};

pub(crate) use registry::{PreparedGameplayRegistry, prepare_gameplay_registry};
