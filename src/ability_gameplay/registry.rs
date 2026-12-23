//! Read-only compiled gameplay ability registry.

use std::{collections::BTreeMap, fmt, sync::Arc};

use crate::{
    AbilityId, AbilityTemplate, AttributeKind, AttributeRegistry, EffectId, EffectRegistry, TagId,
    TagRegistry,
    abilities::AbilityRegistry,
    effects::{
        EffectCleanup, EffectDefinitionBuilder, EffectOwnership, EffectRegistryBuilder, StackScope,
        StackingPolicy,
    },
};

use super::definition::{
    AbilityCost, AbilityEffectBinding, AbilityEffectTrigger, AbilityRequirements,
    AbilityTargetPolicy, CooldownKind, CooldownSpec, CooldownStartTiming, CostTiming,
    GameplayAbilityBuilder, GameplayAbilityDefinition, PeriodicAbility,
};
use super::targeting::{AbilityTargetInvalidation, AbilityTargetKind, AbilityTargeting};

/// Build-time error for gameplay ability declarations.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GameplayAbilityBuildError {
    ability: String,
    message: String,
}

impl GameplayAbilityBuildError {
    fn new(ability: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            ability: ability.into(),
            message: message.into(),
        }
    }

    pub fn ability(&self) -> &str {
        &self.ability
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for GameplayAbilityBuildError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "gameplay ability `{}`: {}",
            self.ability, self.message
        )
    }
}

impl std::error::Error for GameplayAbilityBuildError {}

/// Fully resolved cooldown lookup key. Independent cooldowns include the
/// owning ability so each ability gets its own deadline.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum ResolvedCooldownKey {
    Ability(AbilityId),
    Shared(TagId),
    Global,
    Category(TagId),
}

/// One compiled cooldown rule owned by an ability.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CooldownRule {
    pub ability: AbilityId,
    pub kind: CooldownKind,
    pub key: ResolvedCooldownKey,
    pub ticks: u64,
    pub start_timing: CooldownStartTiming,
    /// Internal protected effect definition carrying this cooldown's duration.
    pub effect_name: String,
}

#[derive(Clone, Debug, Default)]
struct GameplayAbilityRegistryInner {
    definitions: Vec<Option<GameplayAbilityDefinition>>,
    targeting: Vec<Option<AbilityTargeting>>,
    rules: Vec<CooldownRule>,
    rules_by_ability: Vec<Vec<usize>>,
    /// Direct effect-id to cooldown-rule lookup, compiled once after the
    /// protected cooldown effects are registered.
    rule_by_effect: Vec<Option<usize>>,
    effect_by_rule: Vec<Option<EffectId>>,
}

/// Shared, immutable registry of gameplay ability definitions.
#[derive(Clone, Debug, Default, bevy::prelude::Resource)]
pub struct GameplayAbilityRegistry {
    inner: Arc<GameplayAbilityRegistryInner>,
}

impl GameplayAbilityRegistry {
    pub fn get(&self, ability: AbilityId) -> Option<&GameplayAbilityDefinition> {
        self.inner.definitions.get(ability.index())?.as_ref()
    }

    pub fn definition(&self, ability: AbilityId) -> Option<&GameplayAbilityDefinition> {
        self.get(ability)
    }

    pub fn contains(&self, ability: AbilityId) -> bool {
        self.get(ability).is_some()
    }

    /// Compiled extended targeting configuration for one ability.
    pub fn targeting(&self, ability: AbilityId) -> Option<&AbilityTargeting> {
        self.inner.targeting.get(ability.index())?.as_ref()
    }

    pub fn len(&self) -> usize {
        self.inner.definitions.iter().flatten().count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn iter(&self) -> impl Iterator<Item = &GameplayAbilityDefinition> {
        self.inner.definitions.iter().flatten()
    }

    pub fn definitions(&self) -> impl Iterator<Item = &GameplayAbilityDefinition> {
        self.iter()
    }

    /// Iterate cooldown rules owned by one ability.
    pub fn cooldown_rules(&self, ability: AbilityId) -> impl Iterator<Item = &CooldownRule> + '_ {
        self.cooldown_rule_indices(ability)
            .iter()
            .filter_map(|&index| self.cooldown_rule(index))
    }

    pub fn cooldown_rule_indices(&self, ability: AbilityId) -> &[usize] {
        self.inner
            .rules_by_ability
            .get(ability.index())
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn cooldown_rule(&self, index: usize) -> Option<&CooldownRule> {
        self.inner.rules.get(index)
    }

    pub fn all_cooldown_rules(&self) -> &[CooldownRule] {
        &self.inner.rules
    }

    pub(crate) fn cooldown_rule_for_effect(&self, effect: EffectId) -> Option<&CooldownRule> {
        let index = (*self.inner.rule_by_effect.get(effect.index())?)?;
        self.cooldown_rule(index)
    }

    pub(crate) fn cooldown_effect(&self, rule_index: usize) -> Option<EffectId> {
        self.inner.effect_by_rule.get(rule_index).copied().flatten()
    }
}

/// Prepared registry plus the protected effects that must be appended to the
/// runtime's effect registry before the registry is finalized.
pub(crate) struct PreparedGameplayRegistry {
    registry: GameplayAbilityRegistry,
    cooldown_effects: Vec<EffectDefinitionBuilder>,
}

impl PreparedGameplayRegistry {
    pub(crate) fn cooldown_effects(&self) -> &[EffectDefinitionBuilder] {
        &self.cooldown_effects
    }

    pub(crate) fn bind_effect_ids(&mut self, effects: &EffectRegistry) {
        let inner = std::sync::Arc::get_mut(&mut self.registry.inner)
            .expect("prepared gameplay registry is uniquely owned");
        inner.rule_by_effect = vec![None; effects.len()];
        inner.effect_by_rule = vec![None; inner.rules.len()];
        for (index, rule) in inner.rules.iter().enumerate() {
            if let Some(effect) = effects.id(&rule.effect_name) {
                inner.rule_by_effect[effect.index()] = Some(index);
                inner.effect_by_rule[index] = Some(effect);
            }
        }
    }

    pub(crate) fn finish(self) -> GameplayAbilityRegistry {
        self.registry
    }

    pub(crate) fn extend_effect_registry(
        cooldown_effects: &[EffectDefinitionBuilder],
        effects: &EffectRegistry,
    ) -> Result<EffectRegistry, crate::effects::EffectBuildError> {
        let mut builder = EffectRegistryBuilder::from_registry(effects);
        for declaration in cooldown_effects {
            builder = builder.effect(declaration.clone());
        }
        builder.build()
    }
}

fn resolved_key(ability: AbilityId, kind: CooldownKind) -> ResolvedCooldownKey {
    match kind {
        CooldownKind::Independent => ResolvedCooldownKey::Ability(ability),
        CooldownKind::Shared(tag) => ResolvedCooldownKey::Shared(tag),
        CooldownKind::Global => ResolvedCooldownKey::Global,
        CooldownKind::Category(tag) => ResolvedCooldownKey::Category(tag),
    }
}

fn validate_attribute(
    ability: &str,
    attributes: &AttributeRegistry,
    id: crate::AttributeId,
) -> Result<(), GameplayAbilityBuildError> {
    if attributes.get(id).is_none() {
        return Err(GameplayAbilityBuildError::new(
            ability,
            format!("unknown attribute {:?}", id),
        ));
    }
    Ok(())
}

fn validate_tags(
    ability: &str,
    tags: &TagRegistry,
    query: &crate::TagQuery,
) -> Result<(), GameplayAbilityBuildError> {
    if let Some(index) = query.ones().find(|&index| index >= tags.len()) {
        return Err(GameplayAbilityBuildError::new(
            ability,
            format!("tag query references unknown tag index {index}"),
        ));
    }
    Ok(())
}

fn validate_effects(
    ability: &str,
    effects: &EffectRegistry,
    bindings: &[AbilityEffectBinding],
) -> Result<(), GameplayAbilityBuildError> {
    for binding in bindings {
        let Some(definition) = effects.get(binding.effect) else {
            return Err(GameplayAbilityBuildError::new(
                ability,
                format!("unknown effect {:?}", binding.effect),
            ));
        };
        if binding.remove_on_end && definition.stacking != StackingPolicy::Independent {
            return Err(GameplayAbilityBuildError::new(
                ability,
                format!(
                    "remove_on_end binding for effect {:?} requires Independent stacking; \
                     shared instances do not provide contribution-level ownership",
                    binding.effect
                ),
            ));
        }
    }
    Ok(())
}

fn validate_periodic(
    ability: &str,
    periodic: &Option<PeriodicAbility>,
    costs: &[AbilityCost],
    bindings: &[AbilityEffectBinding],
) -> Result<(), GameplayAbilityBuildError> {
    let has_periodic_cost = costs.iter().any(|cost| cost.timing == CostTiming::Periodic);
    if has_periodic_cost && periodic.is_none() {
        return Err(GameplayAbilityBuildError::new(
            ability,
            "periodic costs require a periodic interval",
        ));
    }
    if let Some(periodic) = periodic {
        if periodic.interval_ticks == 0 {
            return Err(GameplayAbilityBuildError::new(
                ability,
                "periodic interval must be greater than zero",
            ));
        }
        for binding in &periodic.effects {
            if binding.trigger != AbilityEffectTrigger::Periodic {
                return Err(GameplayAbilityBuildError::new(
                    ability,
                    "periodic effects must use the Periodic trigger",
                ));
            }
        }
    } else if bindings
        .iter()
        .any(|binding| binding.trigger == AbilityEffectTrigger::Periodic)
    {
        return Err(GameplayAbilityBuildError::new(
            ability,
            "Periodic effect bindings require a periodic interval",
        ));
    }
    Ok(())
}

fn validate_targeting(
    ability: &str,
    targeting: &AbilityTargeting,
    tags: &TagRegistry,
) -> Result<(), GameplayAbilityBuildError> {
    validate_tags(ability, tags, &targeting.required_tags)?;
    validate_tags(ability, tags, &targeting.blocked_tags)?;
    let error = |message: &str| GameplayAbilityBuildError::new(ability, message);
    match targeting.kind {
        AbilityTargetKind::SelfTarget => {
            if targeting.invalidation != AbilityTargetInvalidation::Cancel {
                return Err(error(
                    "SelfTarget only supports the Cancel target invalidation policy",
                ));
            }
            if !targeting.allow_self {
                return Err(error("SelfTarget requires allow_self"));
            }
            if targeting.min_targets > 1
                || targeting.max_targets.is_some_and(|max| max == 0 || max > 1)
            {
                return Err(error("SelfTarget supports exactly one target"));
            }
        }
        AbilityTargetKind::Entity => {
            if targeting.invalidation == AbilityTargetInvalidation::KeepPosition {
                return Err(error("KeepPosition is only valid for Position target kind"));
            }
            if targeting.min_targets > 1
                || targeting.max_targets.is_some_and(|max| max == 0 || max > 1)
            {
                return Err(error("Entity target kind supports at most one target"));
            }
            if targeting.required && targeting.max_targets == Some(0) {
                return Err(error("required target conflicts with max_targets = 0"));
            }
        }
        AbilityTargetKind::Entities => {
            if targeting.invalidation == AbilityTargetInvalidation::KeepPosition {
                return Err(error("KeepPosition is only valid for Position target kind"));
            }
            if targeting.max_targets == Some(0) {
                return Err(error("Entities target kind requires max_targets > 0"));
            }
            if let Some(max) = targeting.max_targets
                && max < targeting.min_targets
            {
                return Err(error(
                    "max_targets must be greater than or equal to min_targets",
                ));
            }
        }
        AbilityTargetKind::Position => {
            if !matches!(
                targeting.invalidation,
                AbilityTargetInvalidation::Cancel
                    | AbilityTargetInvalidation::AllowEmpty
                    | AbilityTargetInvalidation::KeepPosition
            ) {
                return Err(error(
                    "Position target kind supports Cancel, AllowEmpty, and KeepPosition",
                ));
            }
            if targeting.min_targets != 0 || targeting.max_targets.is_some() {
                return Err(error(
                    "Position target kind does not use entity min/max target counts",
                ));
            }
        }
        AbilityTargetKind::Direction => {
            if !matches!(
                targeting.invalidation,
                AbilityTargetInvalidation::Cancel | AbilityTargetInvalidation::AllowEmpty
            ) {
                return Err(error(
                    "Direction target kind supports Cancel and AllowEmpty",
                ));
            }
            if targeting.min_targets != 0 || targeting.max_targets.is_some() {
                return Err(error(
                    "Direction target kind does not use entity min/max target counts",
                ));
            }
        }
    }
    Ok(())
}

pub(crate) fn prepare_gameplay_registry(
    declarations: Vec<GameplayAbilityBuilder>,
    ability_ids: &BTreeMap<String, AbilityId>,
    ability_count: usize,
    abilities: &AbilityRegistry,
    attributes: &AttributeRegistry,
    tags: &TagRegistry,
    effects: &EffectRegistry,
) -> Result<PreparedGameplayRegistry, GameplayAbilityBuildError> {
    let mut definitions: Vec<Option<GameplayAbilityDefinition>> =
        (0..ability_count).map(|_| None).collect();
    let mut compiled_targeting: Vec<Option<AbilityTargeting>> =
        (0..ability_count).map(|_| None).collect();
    let mut rules: Vec<CooldownRule> = Vec::new();
    let mut rules_by_ability: Vec<Vec<usize>> = vec![Vec::new(); ability_count];
    let mut cooldown_effects = Vec::new();

    for declaration in declarations {
        let super::definition::GameplayAbilityBuilderParts {
            ability: name,
            tags: identity_tags,
            requirements,
            costs,
            periodic,
            cooldowns,
            target,
            targeting,
            effects: bindings,
        } = declaration.into_parts();
        let Some(&ability) = ability_ids.get(&name) else {
            return Err(GameplayAbilityBuildError::new(
                &name,
                "references an unknown ability",
            ));
        };
        if definitions[ability.index()].is_some() {
            return Err(GameplayAbilityBuildError::new(
                &name,
                "duplicate gameplay definition for this ability",
            ));
        }
        validate_tags(&name, tags, &requirements.tags.required_all)?;
        validate_tags(&name, tags, &requirements.tags.required_any)?;
        validate_tags(&name, tags, &requirements.tags.blocked)?;
        for tag in &identity_tags {
            if tags.get(*tag).is_none() {
                return Err(GameplayAbilityBuildError::new(
                    &name,
                    format!("unknown tag {:?}", tag),
                ));
            }
        }
        for requirement in requirements.attributes.iter() {
            validate_attribute(&name, attributes, requirement.attribute)?;
            if !requirement.value.is_finite() {
                return Err(GameplayAbilityBuildError::new(
                    &name,
                    "attribute requirement value must be finite",
                ));
            }
            if requirement.percent_of_max && (requirement.value < 0.0 || requirement.value > 100.0)
            {
                return Err(GameplayAbilityBuildError::new(
                    &name,
                    "percentage attribute requirement must be in 0..=100",
                ));
            }
        }
        for cost in &costs {
            let Some(definition) = attributes.get(cost.attribute) else {
                return Err(GameplayAbilityBuildError::new(
                    &name,
                    format!("cost references unknown attribute {:?}", cost.attribute),
                ));
            };
            if definition.kind != AttributeKind::Resource {
                return Err(GameplayAbilityBuildError::new(
                    &name,
                    format!("cost attribute {:?} is not a resource", cost.attribute),
                ));
            }
            if !cost.amount.is_finite() || cost.amount < 0.0 {
                return Err(GameplayAbilityBuildError::new(
                    &name,
                    "cost amount must be finite and non-negative",
                ));
            }
        }
        validate_effects(&name, effects, &bindings)?;
        if let Some(periodic) = &periodic {
            validate_effects(&name, effects, &periodic.effects)?;
        }
        validate_periodic(&name, &periodic, &costs, &bindings)?;
        if let Some(template) = abilities.get(ability).map(|def| def.spec.template) {
            if template == AbilityTemplate::Instant && periodic.is_some() {
                return Err(GameplayAbilityBuildError::new(
                    &name,
                    "Instant abilities cannot use periodic execution",
                ));
            }
            if template == AbilityTemplate::Instant
                && (bindings
                    .iter()
                    .any(|binding| binding.trigger == AbilityEffectTrigger::Recover)
                    || periodic.as_ref().is_some_and(|periodic| {
                        periodic
                            .effects
                            .iter()
                            .any(|binding| binding.trigger == AbilityEffectTrigger::Recover)
                    }))
            {
                return Err(GameplayAbilityBuildError::new(
                    &name,
                    "Recover trigger is unreachable for an Instant ability",
                ));
            }
        }
        let mut targeting = targeting;
        targeting.required = target.required;
        targeting.allow_self = target.allow_self;
        targeting.require_alive = target.require_alive;
        if targeting.required
            && targeting.min_targets == 0
            && matches!(
                targeting.kind,
                AbilityTargetKind::Entity
                    | AbilityTargetKind::Entities
                    | AbilityTargetKind::SelfTarget
            )
        {
            targeting.min_targets = 1;
        }
        validate_targeting(&name, &targeting, tags)?;
        if matches!(
            targeting.kind,
            AbilityTargetKind::Entity | AbilityTargetKind::SelfTarget
        ) {
            targeting.max_targets = Some(1);
        }

        let mut compiled_cooldowns = Vec::with_capacity(cooldowns.len());
        let mut seen_cooldown_keys = std::collections::BTreeSet::new();
        for (index, spec) in cooldowns.iter().enumerate() {
            if spec.ticks == 0 {
                return Err(GameplayAbilityBuildError::new(
                    &name,
                    "cooldown ticks must be greater than zero",
                ));
            }
            match spec.kind {
                CooldownKind::Shared(tag) | CooldownKind::Category(tag) => {
                    if tags.get(tag).is_none() {
                        return Err(GameplayAbilityBuildError::new(
                            &name,
                            format!("cooldown references unknown tag {:?}", tag),
                        ));
                    }
                }
                CooldownKind::Independent | CooldownKind::Global => {}
            }
            let effect_name = format!("__actor_runtime.ability_gameplay.cooldown.{name}.{index}");
            let key = resolved_key(ability, spec.kind);
            if !seen_cooldown_keys.insert(key) {
                return Err(GameplayAbilityBuildError::new(
                    &name,
                    format!("duplicate cooldown rule for key {key:?}"),
                ));
            }
            let rule_index = rules.len();
            rules.push(CooldownRule {
                ability,
                kind: spec.kind,
                key,
                ticks: spec.ticks,
                start_timing: spec.start_timing,
                effect_name: effect_name.clone(),
            });
            rules_by_ability[ability.index()].push(rule_index);
            cooldown_effects.push(
                EffectDefinitionBuilder::new(effect_name)
                    .ticks(spec.ticks)
                    .stacking(StackingPolicy::Replace)
                    .scope(StackScope::ByTarget)
                    .ownership(EffectOwnership::Protected)
                    .cleanup(EffectCleanup::default()),
            );
            compiled_cooldowns.push(*spec);
        }

        definitions[ability.index()] = Some(GameplayAbilityDefinition {
            ability,
            tags: identity_tags.into_boxed_slice(),
            requirements: AbilityRequirements {
                tags: requirements.tags,
                attributes: requirements.attributes,
            },
            costs: costs.into_boxed_slice(),
            periodic: periodic.map(|periodic| PeriodicAbility {
                interval_ticks: periodic.interval_ticks,
                effects: periodic.effects,
            }),
            cooldowns: compiled_cooldowns.into_boxed_slice(),
            target,
            effects: bindings.into_boxed_slice(),
        });
        compiled_targeting[ability.index()] = Some(targeting);
    }

    Ok(PreparedGameplayRegistry {
        registry: GameplayAbilityRegistry {
            inner: Arc::new(GameplayAbilityRegistryInner {
                definitions,
                targeting: compiled_targeting,
                rules,
                rules_by_ability,
                rule_by_effect: Vec::new(),
                effect_by_rule: Vec::new(),
            }),
        },
        cooldown_effects,
    })
}

impl CooldownSpec {
    pub(crate) fn _ensure_types_used(_: AbilityTargetPolicy, _: EffectId) {}
}
