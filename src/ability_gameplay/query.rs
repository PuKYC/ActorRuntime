//! Read-only gameplay ability inspection API.

use bevy::prelude::{Entity, World};

use crate::{
    AbilityId, AbilityPhase, ActionInstanceId, ActorEffects, AttributeId, AttributeSet,
    EffectInstanceId,
};

use super::{
    BoundEffectRuntime, CooldownQuery, GameplayAbilityState, ReservedCost,
    state::AbilityFailureReason, targeting::AbilityTargets,
};

/// Snapshot of one ability's resource projections for one actor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AbilityResourceQuery {
    pub attribute: AttributeId,
    /// Up-front cost (Start + Execute + End) declared for this ability.
    pub expected_cost: f32,
    /// Per-period cost paid when running a periodic skill.
    pub periodic_cost: f32,
    pub current: f32,
    pub reserved: f32,
    pub committed: f32,
    /// Current settled amount minus outstanding reservations (>= 0).
    pub available: f32,
    pub sufficient: bool,
}

/// Snapshot of an active gameplay ability instance.
#[derive(Clone, Debug, PartialEq)]
pub struct AbilityStatusView {
    pub action: ActionInstanceId,
    pub ability: AbilityId,
    pub phase: AbilityPhase,
    pub target: Option<Entity>,
    pub targets: Vec<Entity>,
    pub position: Option<[f32; 3]>,
    pub direction: Option<[f32; 3]>,
    pub started_tick: u64,
    pub elapsed_ticks: u64,
    pub executed_tick: Option<u64>,
    /// Elapsed preparation/charge time for Charge abilities, otherwise `None`.
    pub charged_ticks: Option<u64>,
    pub periodic_next_tick: Option<u64>,
    pub bound_effects: Vec<BoundEffectRuntime>,
    pub costs: Vec<ReservedCost>,
}

/// Unified read-only ability query entry point. None of these methods reserve
/// resources, start cooldowns, or emit messages.
#[derive(Clone, Copy)]
pub struct GameplayAbilityQuery<'w> {
    world: &'w World,
}

impl<'w> GameplayAbilityQuery<'w> {
    pub fn new(world: &'w World) -> Self {
        Self { world }
    }

    /// Check whether a new cast would pass the same rule validation as a
    /// formal request. The formal request still revalidates when submitted.
    pub fn availability(
        &self,
        actor: Entity,
        ability: AbilityId,
        targets: &AbilityTargets,
    ) -> Result<(), AbilityFailureReason> {
        super::plugin::check_availability(self.world, actor, ability, targets)
    }

    /// Legacy single-target availability check.
    pub fn can_cast(
        &self,
        actor: Entity,
        ability: AbilityId,
        target: Option<Entity>,
    ) -> Result<(), AbilityFailureReason> {
        let targets = match target {
            Some(target) => AbilityTargets::Entity(target),
            None => AbilityTargets::None,
        };
        self.availability(actor, ability, &targets)
    }

    pub fn active_abilities(&self, actor: Entity) -> &'w [super::ActiveAbilityRuntime] {
        self.world
            .get::<GameplayAbilityState>(actor)
            .map_or(&[], |state| state.active_abilities())
    }

    pub fn active_for(
        &self,
        actor: Entity,
        ability: AbilityId,
    ) -> Option<&'w super::ActiveAbilityRuntime> {
        self.world
            .get::<GameplayAbilityState>(actor)?
            .active_abilities()
            .iter()
            .find(|active| active.ability == ability)
    }

    pub fn status(&self, actor: Entity, ability: AbilityId) -> Option<AbilityStatusView> {
        let active = self.active_for(actor, ability)?;
        let now = self
            .world
            .get_resource::<ActorEffects>()
            .map_or(0, ActorEffects::tick);
        let elapsed = now.saturating_sub(active.started_tick);
        let charged = self
            .world
            .get_resource::<crate::ActorRuntime>()
            .and_then(|runtime| runtime.ability_spec(ability))
            .and_then(|spec| {
                (spec.template == crate::AbilityTemplate::Charge).then_some(
                    active.executed_tick.map_or(elapsed, |executed| {
                        executed.saturating_sub(active.started_tick)
                    }),
                )
            });
        Some(AbilityStatusView {
            action: active.action,
            ability: active.ability,
            phase: active.phase,
            target: active.target,
            targets: active.targets.clone(),
            position: active.position,
            direction: active.direction,
            started_tick: active.started_tick,
            elapsed_ticks: elapsed,
            executed_tick: active.executed_tick,
            charged_ticks: charged,
            periodic_next_tick: active.periodic_next_tick,
            bound_effects: active.bound_effects.to_vec(),
            costs: active.costs.to_vec(),
        })
    }

    pub fn resources(&self, actor: Entity, ability: AbilityId) -> Vec<AbilityResourceQuery> {
        let Some(runtime) = self.world.get_resource::<crate::ActorRuntime>() else {
            return Vec::new();
        };
        let Some(definition) = runtime.gameplay_ability(ability) else {
            return Vec::new();
        };
        let attributes = self.world.get::<AttributeSet>(actor);
        let state = self.world.get::<GameplayAbilityState>(actor);
        let mut map: std::collections::BTreeMap<AttributeId, (f32, f32)> =
            std::collections::BTreeMap::new();
        for cost in definition.costs.iter() {
            let entry = map.entry(cost.attribute).or_insert((0.0, 0.0));
            if cost.timing == super::CostTiming::Periodic {
                entry.1 += cost.amount;
            } else {
                entry.0 += cost.amount;
            }
        }
        map.into_iter()
            .map(|(attribute, (expected, periodic))| {
                let current = attributes
                    .and_then(|attributes| attributes.value(attribute))
                    .map_or(0.0, |value| value.current);
                let reserved = state.map_or(0.0, |state| state.reserved(attribute));
                let committed = state.map_or(0.0, |state| state.committed(attribute));
                let available = attributes.map_or((current - reserved).max(0.0), |attributes| {
                    state.map_or((current - reserved).max(0.0), |state| {
                        state.available(attribute, attributes)
                    })
                });
                let spent = state.map_or(0.0, |state| state.spent_this_tick(attribute));
                let sufficient = current - reserved - spent + 1e-5 >= expected;
                AbilityResourceQuery {
                    attribute,
                    expected_cost: expected,
                    periodic_cost: periodic,
                    current,
                    reserved,
                    committed,
                    available,
                    sufficient,
                }
            })
            .collect()
    }

    /// Effect instances currently owned by lifecycle bindings of `ability`.
    pub fn bound_effect_instances(
        &self,
        actor: Entity,
        ability: AbilityId,
    ) -> Vec<EffectInstanceId> {
        self.active_for(actor, ability)
            .map(|active| {
                active
                    .bound_effects
                    .iter()
                    .filter_map(|bound| bound.instance)
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn cooldowns(&self) -> CooldownQuery<'w> {
        CooldownQuery::new(self.world)
    }
}
