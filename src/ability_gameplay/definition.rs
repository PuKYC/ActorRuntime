//! Declarative configuration for gameplay abilities and their fluent builder.

use crate::{AbilityId, AttributeId, EffectId, TagId, TagQuery};

use super::targeting::{
    AbilityTargetInvalidation, AbilityTargetKind, AbilityTargetValidator, AbilityTargeting,
};

/// When one resource cost is reserved and committed.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum CostTiming {
    Start,
    #[default]
    Execute,
    Periodic,
    End,
}

/// When one cooldown begins.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum CooldownStartTiming {
    Start,
    #[default]
    Execute,
    End,
}

/// Cooldown ownership/sharing class.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum CooldownKind {
    /// Private to the ability that declares it.
    Independent,
    /// Shared by every ability declaring the same tag.
    Shared(TagId),
    /// One common global cooldown (GCD).
    Global,
    /// Shared by abilities in the same category tag.
    Category(TagId),
}

impl CooldownKind {
    pub fn is_global(self) -> bool {
        matches!(self, Self::Global)
    }
}

/// One cooldown rule attached to an ability.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct CooldownSpec {
    pub kind: CooldownKind,
    pub start_timing: CooldownStartTiming,
    /// Duration in actor fixed ticks.
    pub ticks: u64,
}

impl CooldownSpec {
    pub fn new(kind: CooldownKind, ticks: u64) -> Self {
        Self {
            kind,
            start_timing: CooldownStartTiming::default(),
            ticks,
        }
    }

    pub fn start_timing(mut self, timing: CooldownStartTiming) -> Self {
        self.start_timing = timing;
        self
    }
}

/// One resource cost paid from an [`AttributeSet`](crate::AttributeSet) resource.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AbilityCost {
    pub attribute: AttributeId,
    pub amount: f32,
    pub timing: CostTiming,
}

impl AbilityCost {
    pub fn new(attribute: AttributeId, amount: f32) -> Self {
        Self {
            attribute,
            amount,
            timing: CostTiming::default(),
        }
    }

    pub fn at(attribute: AttributeId, amount: f32, timing: CostTiming) -> Self {
        Self {
            attribute,
            amount,
            timing,
        }
    }
}

/// Comparison used by attribute conditions.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum AttributeComparison {
    AtLeast,
    GreaterThan,
    AtMost,
    LessThan,
}

impl AttributeComparison {
    pub fn test(self, current: f32, threshold: f32) -> bool {
        match self {
            Self::AtLeast => current >= threshold,
            Self::GreaterThan => current > threshold,
            Self::AtMost => current <= threshold,
            Self::LessThan => current < threshold,
        }
    }
}

/// Attribute condition independent of ability costs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AttributeRequirement {
    pub attribute: AttributeId,
    pub comparison: AttributeComparison,
    pub value: f32,
    /// When true, `value` is a percentage of the attribute's effective maximum.
    pub percent_of_max: bool,
}

impl AttributeRequirement {
    pub fn new(attribute: AttributeId, comparison: AttributeComparison, value: f32) -> Self {
        Self {
            attribute,
            comparison,
            value,
            percent_of_max: false,
        }
    }

    pub fn percent_of_max(
        attribute: AttributeId,
        comparison: AttributeComparison,
        percent: f32,
    ) -> Self {
        Self {
            attribute,
            comparison,
            value: percent,
            percent_of_max: true,
        }
    }
}

/// Tag conditions evaluated against the actor's [`TagSet`](crate::TagSet).
///
/// `required_all` requires every tag, `required_any` requires at least one
/// (when non-empty), and `blocked` fails if any tag is present. Matching uses
/// the existing materialized hierarchical tag inheritance.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AbilityTagRequirements {
    pub required_all: TagQuery,
    pub required_any: TagQuery,
    pub blocked: TagQuery,
}

impl AbilityTagRequirements {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn require_all(mut self, query: TagQuery) -> Self {
        self.required_all = query;
        self
    }

    pub fn require_any(mut self, query: TagQuery) -> Self {
        self.required_any = query;
        self
    }

    pub fn block(mut self, query: TagQuery) -> Self {
        self.blocked = query;
        self
    }

    pub fn is_empty(&self) -> bool {
        self.required_all.is_empty() && self.required_any.is_empty() && self.blocked.is_empty()
    }
}

/// Complete cast-time requirements for one gameplay ability.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AbilityRequirements {
    pub tags: AbilityTagRequirements,
    pub attributes: Box<[AttributeRequirement]>,
}

impl AbilityRequirements {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn tags(mut self, tags: AbilityTagRequirements) -> Self {
        self.tags = tags;
        self
    }

    pub fn attribute(mut self, requirement: AttributeRequirement) -> Self {
        let mut attributes = self.attributes.into_vec();
        attributes.push(requirement);
        self.attributes = attributes.into_boxed_slice();
        self
    }
}

/// Target policy evaluated against the request target.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AbilityTargetPolicy {
    pub required: bool,
    pub allow_self: bool,
    pub require_alive: bool,
}

impl Default for AbilityTargetPolicy {
    fn default() -> Self {
        Self {
            required: false,
            allow_self: true,
            require_alive: true,
        }
    }
}

/// Trigger point of an effect bound to an ability instance.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum AbilityEffectTrigger {
    Start,
    Execute,
    Recover,
    End,
    Stop,
    /// Fires once when an active ability ends without normal completion.
    Interrupt,
    Periodic,
}

/// Which entity receives a lifecycle-bound effect.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum AbilityEffectTarget {
    #[default]
    Caster,
    Target,
}

/// One effect applied at an ability lifecycle trigger.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AbilityEffectBinding {
    pub trigger: AbilityEffectTrigger,
    pub effect: EffectId,
    pub target: AbilityEffectTarget,
    /// When the ability stops, scan active effects produced by this binding's
    /// source and remove matching instances.
    pub remove_on_end: bool,
}

impl AbilityEffectBinding {
    pub fn new(
        trigger: AbilityEffectTrigger,
        effect: EffectId,
        target: AbilityEffectTarget,
    ) -> Self {
        Self {
            trigger,
            effect,
            target,
            remove_on_end: true,
        }
    }

    pub fn remove_on_end(mut self, remove: bool) -> Self {
        self.remove_on_end = remove;
        self
    }
}

/// Periodic execution configuration. Periodic costs live in `costs` with
/// [`CostTiming::Periodic`].
#[derive(Clone, Debug, PartialEq)]
pub struct PeriodicAbility {
    pub interval_ticks: u64,
    pub effects: Box<[AbilityEffectBinding]>,
}

impl PeriodicAbility {
    pub fn new(interval_ticks: u64) -> Self {
        Self {
            interval_ticks,
            effects: Box::default(),
        }
    }
}

/// Validated, immutable definition attached to one existing [`AbilityId`].
#[derive(Clone, Debug, PartialEq)]
pub struct GameplayAbilityDefinition {
    pub ability: AbilityId,
    /// Identity tags for tooling/future queries. Not automatically granted.
    pub tags: Box<[TagId]>,
    pub requirements: AbilityRequirements,
    pub costs: Box<[AbilityCost]>,
    pub periodic: Option<PeriodicAbility>,
    pub cooldowns: Box<[CooldownSpec]>,
    pub target: AbilityTargetPolicy,
    pub effects: Box<[AbilityEffectBinding]>,
}

impl GameplayAbilityDefinition {
    pub fn has_periodic_costs(&self) -> bool {
        self.costs
            .iter()
            .any(|cost| cost.timing == CostTiming::Periodic)
    }
}

/// Fluent declaration used by [`ActorBuilder`](crate::builder::ActorBuilder)
/// and JSON loading. The ability is linked by its existing ability name.
#[derive(Clone, Debug)]
pub struct GameplayAbilityBuilder {
    ability: String,
    tags: Vec<TagId>,
    requirements: AbilityRequirements,
    costs: Vec<AbilityCost>,
    periodic: Option<PeriodicAbility>,
    cooldowns: Vec<CooldownSpec>,
    target: AbilityTargetPolicy,
    targeting: AbilityTargeting,
    effects: Vec<AbilityEffectBinding>,
}

impl GameplayAbilityBuilder {
    pub fn new(ability: impl Into<String>) -> Self {
        Self {
            ability: ability.into(),
            tags: Vec::new(),
            requirements: AbilityRequirements::default(),
            costs: Vec::new(),
            periodic: None,
            cooldowns: Vec::new(),
            target: AbilityTargetPolicy::default(),
            targeting: AbilityTargeting::default(),
            effects: Vec::new(),
        }
    }

    pub fn ability_name(&self) -> &str {
        &self.ability
    }

    pub fn tag(mut self, tag: TagId) -> Self {
        self.tags.push(tag);
        self
    }

    pub fn tags(mut self, tags: impl IntoIterator<Item = TagId>) -> Self {
        self.tags.extend(tags);
        self
    }

    pub fn requirements(mut self, requirements: AbilityRequirements) -> Self {
        self.requirements = requirements;
        self
    }

    pub fn tag_requirements(mut self, requirements: AbilityTagRequirements) -> Self {
        self.requirements.tags = requirements;
        self
    }

    pub fn require_all_tags(mut self, query: TagQuery) -> Self {
        self.requirements.tags.required_all = query;
        self
    }

    pub fn require_any_tags(mut self, query: TagQuery) -> Self {
        self.requirements.tags.required_any = query;
        self
    }

    pub fn block_tags(mut self, query: TagQuery) -> Self {
        self.requirements.tags.blocked = query;
        self
    }

    pub fn require_attribute(
        mut self,
        attribute: AttributeId,
        comparison: AttributeComparison,
        value: f32,
    ) -> Self {
        let mut attributes = self.requirements.attributes.into_vec();
        attributes.push(AttributeRequirement::new(attribute, comparison, value));
        self.requirements.attributes = attributes.into_boxed_slice();
        self
    }

    pub fn require_attribute_percent(
        mut self,
        attribute: AttributeId,
        comparison: AttributeComparison,
        percent: f32,
    ) -> Self {
        let mut attributes = self.requirements.attributes.into_vec();
        attributes.push(AttributeRequirement::percent_of_max(
            attribute, comparison, percent,
        ));
        self.requirements.attributes = attributes.into_boxed_slice();
        self
    }

    pub fn add_attribute_requirement(mut self, requirement: AttributeRequirement) -> Self {
        self.requirements.attributes = self
            .requirements
            .attributes
            .into_vec()
            .into_iter()
            .chain(std::iter::once(requirement))
            .collect::<Vec<_>>()
            .into_boxed_slice();
        self
    }

    /// Add a cost paid at the default [`CostTiming::Execute`] timing.
    pub fn cost(mut self, attribute: AttributeId, amount: f32) -> Self {
        self.costs.push(AbilityCost::new(attribute, amount));
        self
    }

    pub fn cost_at(mut self, timing: CostTiming, attribute: AttributeId, amount: f32) -> Self {
        self.costs.push(AbilityCost::at(attribute, amount, timing));
        self
    }

    pub fn periodic(mut self, interval_ticks: u64) -> Self {
        self.periodic = Some(PeriodicAbility::new(interval_ticks));
        self
    }

    pub fn periodic_effect(mut self, effect: EffectId, target: AbilityEffectTarget) -> Self {
        let periodic = self.periodic.get_or_insert_with(|| PeriodicAbility::new(1));
        let mut effects = periodic.effects.to_vec();
        effects.push(AbilityEffectBinding::new(
            AbilityEffectTrigger::Periodic,
            effect,
            target,
        ));
        periodic.effects = effects.into_boxed_slice();
        self
    }

    /// Append a fully specified periodic effect binding.
    pub fn periodic_binding(mut self, binding: AbilityEffectBinding) -> Self {
        let periodic = self.periodic.get_or_insert_with(|| PeriodicAbility::new(1));
        let mut effects = periodic.effects.to_vec();
        effects.push(binding);
        periodic.effects = effects.into_boxed_slice();
        self
    }

    pub fn cooldown(mut self, ticks: u64) -> Self {
        self.cooldowns
            .push(CooldownSpec::new(CooldownKind::Independent, ticks));
        self
    }

    pub fn cooldown_at(
        mut self,
        timing: CooldownStartTiming,
        kind: CooldownKind,
        ticks: u64,
    ) -> Self {
        self.cooldowns
            .push(CooldownSpec::new(kind, ticks).start_timing(timing));
        self
    }

    pub fn shared_cooldown(mut self, group: TagId, ticks: u64) -> Self {
        self.cooldowns
            .push(CooldownSpec::new(CooldownKind::Shared(group), ticks));
        self
    }

    pub fn category_cooldown(mut self, category: TagId, ticks: u64) -> Self {
        self.cooldowns
            .push(CooldownSpec::new(CooldownKind::Category(category), ticks));
        self
    }

    pub fn global_cooldown(mut self, ticks: u64) -> Self {
        self.cooldowns
            .push(CooldownSpec::new(CooldownKind::Global, ticks));
        self
    }

    pub fn target_policy(mut self, policy: AbilityTargetPolicy) -> Self {
        self.target = policy;
        self.targeting.required = policy.required;
        self.targeting.allow_self = policy.allow_self;
        self.targeting.require_alive = policy.require_alive;
        self
    }

    pub fn requires_target(mut self, required: bool) -> Self {
        self.target.required = required;
        self.targeting.required = required;
        self
    }

    pub fn allow_self_target(mut self, allowed: bool) -> Self {
        self.target.allow_self = allowed;
        self.targeting.allow_self = allowed;
        self
    }

    pub fn require_alive_target(mut self, required: bool) -> Self {
        self.target.require_alive = required;
        self.targeting.require_alive = required;
        self
    }

    /// Select the ability's target data class. Existing single-target calls
    /// remain valid; the default kind is [`AbilityTargetKind::Entity`].
    pub fn target_kind(mut self, kind: AbilityTargetKind) -> Self {
        self.targeting.kind = kind;
        if matches!(
            kind,
            AbilityTargetKind::Position | AbilityTargetKind::Direction
        ) {
            self.targeting.required = true;
            self.target.required = true;
        }
        self
    }

    pub fn target_config(mut self, targeting: AbilityTargeting) -> Self {
        self.target = AbilityTargetPolicy {
            required: targeting.required,
            allow_self: targeting.allow_self,
            require_alive: targeting.require_alive,
        };
        self.targeting = targeting;
        self
    }

    pub fn min_targets(mut self, min: usize) -> Self {
        self.targeting.min_targets = min;
        self
    }

    pub fn max_targets(mut self, max: usize) -> Self {
        self.targeting.max_targets = Some(max);
        self
    }

    pub fn target_invalidation(mut self, invalidation: AbilityTargetInvalidation) -> Self {
        self.targeting.invalidation = invalidation;
        self
    }

    /// Require an arbitrary ECS component on every entity target.
    pub fn require_target_component<T: 'static>(mut self) -> Self {
        let mut components = self.targeting.required_components.into_vec();
        components.push(std::any::TypeId::of::<T>());
        self.targeting.required_components = components.into_boxed_slice();
        self
    }

    pub fn require_target_tags(mut self, query: TagQuery) -> Self {
        self.targeting.required_tags = query;
        self
    }

    pub fn block_target_tags(mut self, query: TagQuery) -> Self {
        self.targeting.blocked_tags = query;
        self
    }

    pub fn target_validator(mut self, validator: AbilityTargetValidator) -> Self {
        let mut validators = self.targeting.validators.into_vec();
        validators.push(validator);
        self.targeting.validators = validators.into_boxed_slice();
        self
    }

    pub fn effect(
        mut self,
        trigger: AbilityEffectTrigger,
        effect: EffectId,
        target: AbilityEffectTarget,
    ) -> Self {
        self.effects
            .push(AbilityEffectBinding::new(trigger, effect, target));
        self
    }

    pub fn effect_binding(mut self, binding: AbilityEffectBinding) -> Self {
        self.effects.push(binding);
        self
    }

    pub(crate) fn into_parts(self) -> GameplayAbilityBuilderParts {
        GameplayAbilityBuilderParts {
            ability: self.ability,
            tags: self.tags,
            requirements: self.requirements,
            costs: self.costs,
            periodic: self.periodic,
            cooldowns: self.cooldowns,
            target: self.target,
            targeting: self.targeting,
            effects: self.effects,
        }
    }
}

pub(crate) struct GameplayAbilityBuilderParts {
    pub ability: String,
    pub tags: Vec<TagId>,
    pub requirements: AbilityRequirements,
    pub costs: Vec<AbilityCost>,
    pub periodic: Option<PeriodicAbility>,
    pub cooldowns: Vec<CooldownSpec>,
    pub target: AbilityTargetPolicy,
    pub targeting: AbilityTargeting,
    pub effects: Vec<AbilityEffectBinding>,
}
