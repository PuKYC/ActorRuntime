//! Gameplay state. Only confirmed bindings are durable; grants and receipt
//! correlation are local to a single dispatch.
use super::{
    cooldown::{CooldownRecord, GameplayCooldownIndex},
    state::{
        GameplayAbilityProducer, GameplayAbilityScratch, GameplayActivityIndex,
        GameplayBindingIndex, TrackedBinding,
    },
};
use crate::*;
use bevy::prelude::*;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedTargetsParts<E = Entity> {
    pub entities: Vec<E>,
    pub position: Option<[f32; 3]>,
    pub direction: Option<[f32; 3]>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct PendingActivationParts<E = Entity> {
    pub ability: AbilityId,
    pub order: ActorOrder,
    pub targets: ResolvedTargetsParts<E>,
    pub costs: Vec<ReservedCost>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct BoundEffectParts<E = Entity> {
    pub binding_id: u64,
    pub target: E,
    pub effect: EffectId,
    pub trigger: AbilityEffectTrigger,
    pub instance: EffectInstanceId,
}
#[derive(Clone, Debug, PartialEq)]
pub struct ActiveAbilityParts<E = Entity> {
    pub action: ActionInstanceId,
    pub ability: AbilityId,
    pub phase: AbilityPhase,
    pub started_tick: u64,
    pub executed_tick: Option<u64>,
    pub periodic_next_tick: Option<u64>,
    pub targets: ResolvedTargetsParts<E>,
    pub costs: Vec<ReservedCost>,
    pub bound_effects: Vec<BoundEffectParts<E>>,
    pub started_cooldowns: Vec<ResolvedCooldownKey>,
    pub cooldown_instances: Vec<EffectInstanceId>,
}
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct GameplayAbilityParts<E = Entity> {
    pub pending: Vec<PendingActivationParts<E>>,
    pub active: Vec<ActiveAbilityParts<E>>,
    pub spent_this_tick: Vec<(AttributeId, f32)>,
    pub next_binding_id: u64,
}
impl<E> ResolvedTargetsParts<E> {
    pub fn try_map_entities<T, X>(
        self,
        f: impl FnMut(E) -> Result<T, X>,
    ) -> Result<ResolvedTargetsParts<T>, X> {
        Ok(ResolvedTargetsParts {
            entities: self.entities.into_iter().map(f).collect::<Result<_, X>>()?,
            position: self.position,
            direction: self.direction,
        })
    }
}
impl<E> BoundEffectParts<E> {
    pub fn try_map_entities<T, X>(
        self,
        mut f: impl FnMut(E) -> Result<T, X>,
    ) -> Result<BoundEffectParts<T>, X> {
        Ok(BoundEffectParts {
            binding_id: self.binding_id,
            target: f(self.target)?,
            effect: self.effect,
            trigger: self.trigger,
            instance: self.instance,
        })
    }
}
impl<E> PendingActivationParts<E> {
    pub fn try_map_entities<T, X>(
        self,
        f: impl FnMut(E) -> Result<T, X>,
    ) -> Result<PendingActivationParts<T>, X> {
        Ok(PendingActivationParts {
            ability: self.ability,
            order: self.order,
            targets: self.targets.try_map_entities(f)?,
            costs: self.costs,
        })
    }
}
impl<E> ActiveAbilityParts<E> {
    pub fn try_map_entities<T, X>(
        self,
        mut f: impl FnMut(E) -> Result<T, X>,
    ) -> Result<ActiveAbilityParts<T>, X> {
        Ok(ActiveAbilityParts {
            action: self.action,
            ability: self.ability,
            phase: self.phase,
            started_tick: self.started_tick,
            executed_tick: self.executed_tick,
            periodic_next_tick: self.periodic_next_tick,
            targets: self.targets.try_map_entities(&mut f)?,
            costs: self.costs,
            bound_effects: self
                .bound_effects
                .into_iter()
                .map(|b| b.try_map_entities(&mut f))
                .collect::<Result<_, X>>()?,
            started_cooldowns: self.started_cooldowns,
            cooldown_instances: self.cooldown_instances,
        })
    }
}
impl<E> GameplayAbilityParts<E> {
    pub fn new(next_binding_id: u64) -> Self {
        Self {
            pending: vec![],
            active: vec![],
            spent_this_tick: vec![],
            next_binding_id,
        }
    }
    pub fn try_map_entities<T, X>(
        self,
        mut f: impl FnMut(E) -> Result<T, X>,
    ) -> Result<GameplayAbilityParts<T>, X> {
        Ok(GameplayAbilityParts {
            pending: self
                .pending
                .into_iter()
                .map(|v| v.try_map_entities(&mut f))
                .collect::<Result<_, X>>()?,
            active: self
                .active
                .into_iter()
                .map(|v| v.try_map_entities(&mut f))
                .collect::<Result<_, X>>()?,
            spent_this_tick: self.spent_this_tick,
            next_binding_id: self.next_binding_id,
        })
    }
}
impl GameplayAbilityState {
    pub fn to_parts(
        &self,
        r: &GameplayAbilityRegistry,
    ) -> Result<GameplayAbilityParts, CaptureError> {
        if !self.pending_stops.is_empty() {
            return Err(CaptureError::RuntimeBusy);
        }
        let mut p = GameplayAbilityParts::new(self.next_binding_id);
        p.spent_this_tick = self.spent_this_tick.to_vec();
        for v in &self.pending {
            p.pending.push(PendingActivationParts {
                ability: v.ability,
                order: v.order,
                costs: v.costs.to_vec(),
                targets: ResolvedTargetsParts {
                    entities: v.targets.entities.clone(),
                    position: v.targets.position,
                    direction: v.targets.direction,
                },
            });
        }
        for a in &self.active {
            let mut bound_effects = vec![];
            for (b, &binding_id) in a.bound_effects.iter().zip(&a.bound_ids) {
                bound_effects.push(BoundEffectParts {
                    binding_id,
                    target: b.target,
                    effect: b.effect,
                    trigger: b.trigger,
                    instance: b.instance.ok_or(CaptureError::RuntimeBusy)?,
                });
            }
            p.active.push(ActiveAbilityParts {
                action: a.action,
                ability: a.ability,
                phase: a.phase,
                started_tick: a.started_tick,
                executed_tick: a.executed_tick,
                periodic_next_tick: a.periodic_next_tick,
                targets: ResolvedTargetsParts {
                    entities: a.targets.clone(),
                    position: a.position,
                    direction: a.direction,
                },
                costs: a.costs.to_vec(),
                bound_effects,
                started_cooldowns: a
                    .started_cooldown_rules
                    .iter()
                    .map(|&i| {
                        r.cooldown_rule(i)
                            .map(|rule| rule.key)
                            .ok_or(CaptureError::UnsupportedState)
                    })
                    .collect::<Result<_, _>>()?,
                cooldown_instances: a.cooldown_instances.to_vec(),
            });
        }
        Ok(p)
    }
    pub fn into_parts(
        self,
        r: &GameplayAbilityRegistry,
    ) -> Result<GameplayAbilityParts, CaptureError> {
        self.to_parts(r)
    }
}
pub(crate) fn producer(w: &World) -> Result<Option<ActorProducerParts>, CaptureError> {
    let Some(s) = w.get_resource::<GameplayAbilityScratch>() else {
        return Ok(None);
    };
    let missing = CaptureError::UnsupportedState;
    if !s.request_cursor.is_empty(w.get_resource().ok_or(missing)?)
        || !s
            .target_request_cursor
            .is_empty(w.get_resource().ok_or(missing)?)
        || !s
            .cooldown_request_cursor
            .is_empty(w.get_resource().ok_or(missing)?)
    {
        return Err(CaptureError::PendingExternalMessages);
    }
    if !s.pending_bindings.is_empty()
        || !s.pending_cooldowns.is_empty()
        || !s.receipt_cursor.is_empty(w.get_resource().ok_or(missing)?)
        || !s
            .effect_event_cursor
            .is_empty(w.get_resource().ok_or(missing)?)
    {
        return Err(CaptureError::RuntimeBusy);
    }
    Ok(Some(
        w.get_resource::<GameplayAbilityProducer>()
            .ok_or(missing)?
            .0
            .ok_or(missing)?
            .to_parts(),
    ))
}
impl ResolvedTargetsParts {
    fn valid(&self, w: &World, actor: Entity, t: &AbilityTargeting) -> bool {
        let n = self.entities.len();
        let empty = t.invalidation == AbilityTargetInvalidation::AllowEmpty;
        if self
            .entities
            .iter()
            .any(|&e| w.get_entity(e).is_err() || !t.allow_self && e == actor)
            || self.entities.iter().collect::<HashSet<_>>().len() != n
        {
            return false;
        }
        match t.kind {
            AbilityTargetKind::Position => {
                n == 0
                    && self.direction.is_none()
                    && self
                        .position
                        .map_or(empty, |v| v.iter().all(|x| x.is_finite()))
            }
            AbilityTargetKind::Direction => {
                n == 0
                    && self.position.is_none()
                    && self.direction.map_or(empty, |v| {
                        let len = v.iter().map(|x| x * x).sum::<f32>();
                        len.is_finite() && len > 1e-12
                    })
            }
            kind => {
                self.position.is_none()
                    && self.direction.is_none()
                    && (empty || n >= t.min_targets.max(usize::from(t.required)))
                    && t.max_targets.is_none_or(|m| n <= m)
                    && match kind {
                        AbilityTargetKind::SelfTarget => {
                            self.entities == [actor] || n == 0 && empty
                        }
                        AbilityTargetKind::Entity => n <= 1,
                        _ => true,
                    }
            }
        }
    }
}
#[derive(Default)]
pub(crate) struct PreparedGameplay {
    pub(crate) states: HashMap<Entity, GameplayAbilityState>,
    producer: Option<ActorProducer>,
    activity: GameplayActivityIndex,
    bindings: GameplayBindingIndex,
    cooldowns: GameplayCooldownIndex,
}
impl PreparedGameplay {
    pub(crate) fn prepare(
        w: &World,
        rt: &ActorRuntime,
        p: &WorldParts,
    ) -> Result<Self, RestoreError> {
        let current = producer(w).map_err(|e| RestoreError::runtime("gameplay", e.to_string()))?;
        let (Some(saved), Some(current)) = (p.gameplay_producer, current) else {
            if p.gameplay_producer != current || p.entities.iter().any(|e| e.gameplay.is_some()) {
                return Err(RestoreError::IncompatibleRuntime);
            }
            return Ok(Self::default());
        };
        let mut producer = ActorProducer::from_parts(current)?;
        producer.restore_parts(saved)?;
        if saved.id >= p.runtime.allocator.next_producer || p.effects.is_none() {
            return Err(RestoreError::IncompatibleRuntime);
        }
        let mut plan = Self {
            producer: Some(producer),
            ..Default::default()
        };
        let r = rt.gameplay_ability_registry();
        let now = p.runtime.tick;
        let mut effects = HashMap::new();
        let mut claimed = HashSet::new();
        for e in &p.entities {
            for v in e.effects.iter().flat_map(|v| &v.instances) {
                effects.insert((e.entity, v.instance), v);
                if let Some(rule) = r.cooldown_rule_for_effect(v.definition) {
                    if v.instigator != Some(e.entity)
                        || plan.cooldowns.get(e.entity, rule.key).is_some()
                    {
                        return Err(RestoreError::runtime(
                            "cooldown",
                            "invalid owner or duplicate key",
                        ));
                    }
                    plan.cooldowns.insert(
                        e.entity,
                        CooldownRecord {
                            ability: rule.ability,
                            key: rule.key,
                            kind: rule.kind,
                            instance: v.instance,
                            expire_tick: v.expire_tick,
                            total_ticks: rule.ticks,
                        },
                    );
                }
            }
        }
        for e in &p.entities {
            let actor = e.entity;
            let intent = e
                .actor
                .as_ref()
                .and_then(|a| a.machine.context.intents.action)
                .filter(|i| r.contains(i.ability));
            let fail = |path: &str| RestoreError::Ability {
                actor,
                ability: intent.map(|a| a.ability),
                instance: intent.map(|a| a.instance),
                path: path.into(),
                message: "inconsistent gameplay state".into(),
            };
            if intent.is_some() && e.gameplay.as_ref().is_none_or(|s| s.active.is_empty()) {
                return Err(fail("active"));
            }
            let Some(s) = &e.gameplay else { continue };
            let actor_parts = e.actor.as_ref().ok_or_else(|| fail("state"))?;
            if !s.pending.is_empty() || s.active.len() > 1 || s.next_binding_id == u64::MAX {
                return Err(fail("state"));
            }
            let mut state = GameplayAbilityState {
                next_binding_id: s.next_binding_id,
                ..Default::default()
            };
            for &(id, value) in &s.spent_this_tick {
                if !value.is_finite()
                    || value < 0.
                    || rt
                        .attribute_registry()
                        .get(id)
                        .is_none_or(|d| d.kind != AttributeKind::Resource)
                    || state.spent_this_tick.iter().any(|v| v.0 == id)
                {
                    return Err(fail("spent_this_tick"));
                }
                state.spent_this_tick.push((id, value));
            }
            if !s.spent_this_tick.is_empty() {
                plan.activity.mark_spent(actor);
            }
            for a in &s.active {
                let d = r.get(a.ability).ok_or_else(|| fail("ability"))?;
                let spec = rt.ability_spec(a.ability).ok_or_else(|| fail("ability"))?;
                let executed = a.executed_tick.is_some();
                if intent
                    != Some(ActionIntent {
                        ability: a.ability,
                        instance: a.action,
                        phase: a.phase,
                    })
                    || a.started_tick > now
                    || a.started_tick == 0
                    || a.started_tick < actor_parts.spawn_tick
                    || a.executed_tick
                        .is_some_and(|t| t < a.started_tick || t > now)
                    || executed == (a.phase == AbilityPhase::Preparing)
                    || spec.initial_phase() == AbilityPhase::Executing
                        && a.executed_tick != Some(a.started_tick)
                {
                    return Err(fail("action"));
                }
                if !r
                    .targeting(a.ability)
                    .is_some_and(|t| a.targets.valid(w, actor, t))
                {
                    return Err(fail("targets"));
                }
                let costs = d
                    .costs
                    .iter()
                    .filter(|c| c.timing != CostTiming::Periodic)
                    .map(|c| ReservedCost {
                        attribute: c.attribute,
                        amount: c.amount,
                        timing: c.timing,
                        committed: c.timing == CostTiming::Start
                            || executed && c.timing == CostTiming::Execute,
                        released: false,
                    });
                if !costs.eq(a.costs.iter().copied())
                    || !d.costs.is_empty() && e.attributes.is_none()
                {
                    return Err(fail("costs"));
                }
                let mut active = ActiveAbilityRuntime {
                    action: a.action,
                    ability: a.ability,
                    phase: a.phase,
                    started_tick: a.started_tick,
                    executed_tick: a.executed_tick,
                    periodic_next_tick: a.periodic_next_tick,
                    target: a.targets.entities.first().copied(),
                    targets: a.targets.entities.clone(),
                    position: a.targets.position,
                    direction: a.targets.direction,
                    costs: a.costs.clone().into(),
                    bound_effects: Default::default(),
                    bound_ids: Default::default(),
                    started_cooldown_rules: Default::default(),
                    cooldown_instances: Default::default(),
                };
                match (a.executed_tick, d.periodic.as_ref(), a.periodic_next_tick) {
                    (Some(start), Some(period), Some(due)) => {
                        let interval = period.interval_ticks;
                        if due != now.saturating_add(interval - (now - start) % interval)
                            || due == u64::MAX
                        {
                            return Err(fail("periodic_next_tick"));
                        }
                        plan.activity
                            .schedule_periodic(actor, a.action, a.ability, due, interval);
                    }
                    (None, _, None) | (_, None, None) => {}
                    _ => return Err(fail("periodic_next_tick")),
                }
                // Requests are issued in lifecycle order, even when the rules
                // were declared in the opposite order.
                for (timing, started) in [
                    (CooldownStartTiming::Start, Some(a.started_tick)),
                    (CooldownStartTiming::Execute, a.executed_tick),
                ] {
                    let Some(started) = started else { continue };
                    for &index in r.cooldown_rule_indices(a.ability) {
                        let rule = r.cooldown_rule(index).ok_or_else(|| fail("rule"))?;
                        if rule.start_timing != timing {
                            continue;
                        }
                        if !a.started_cooldowns.contains(&rule.key) {
                            return Err(fail("started_cooldowns"));
                        }
                        active.started_cooldown_rules.push(index);
                        // A reset or expiry leaves the rule started. A later external
                        // replacement must still block execution of this cast.
                        if let Some(record) = plan.cooldowns.get(actor, rule.key)
                            && record.ability == a.ability
                            && effects[&(actor, record.instance)].start_tick == started
                        {
                            if !a.cooldown_instances.contains(&record.instance)
                                || !claimed.insert(record.instance)
                            {
                                return Err(fail("cooldown_instances"));
                            }
                            active.cooldown_instances.push(record.instance);
                        }
                    }
                }
                if active.started_cooldown_rules.len() != a.started_cooldowns.len() {
                    return Err(fail("started_cooldowns"));
                }
                if active.cooldown_instances.len() != a.cooldown_instances.len() {
                    return Err(fail("cooldown_instances"));
                }
                for b in &a.bound_effects {
                    let v = effects
                        .get(&(b.target, b.instance))
                        .ok_or_else(|| fail("binding.instance"))?;
                    let declared = d
                        .effects
                        .iter()
                        .chain(d.periodic.iter().flat_map(|p| p.effects.iter()))
                        .any(|x| {
                            x.remove_on_end
                                && x.effect == b.effect
                                && x.trigger == b.trigger
                                && match x.target {
                                    AbilityEffectTarget::Caster => b.target == actor,
                                    AbilityEffectTarget::Target => {
                                        a.targets.entities.contains(&b.target)
                                    }
                                }
                        });
                    let triggered = match b.trigger {
                        AbilityEffectTrigger::Start => v.start_tick == a.started_tick,
                        AbilityEffectTrigger::Execute => Some(v.start_tick) == a.executed_tick,
                        AbilityEffectTrigger::Recover => {
                            a.phase == AbilityPhase::Recovering
                                && a.executed_tick.is_some_and(|t| t <= v.start_tick)
                        }
                        AbilityEffectTrigger::Periodic => a
                            .executed_tick
                            .zip(d.periodic.as_ref())
                            .is_some_and(|(t, period)| {
                                v.start_tick > t && (v.start_tick - t) % period.interval_ticks == 0
                            }),
                        AbilityEffectTrigger::End
                        | AbilityEffectTrigger::Stop
                        | AbilityEffectTrigger::Interrupt => false,
                    };
                    if !declared
                        || !triggered
                        || !claimed.insert(b.instance)
                        || v.definition != b.effect
                        || v.instigator != Some(actor)
                        || v.start_tick > now
                        || b.binding_id >= s.next_binding_id
                        || active.binding_index(b.binding_id).is_some()
                    {
                        return Err(fail("binding"));
                    }
                    active.push_binding(
                        b.binding_id,
                        BoundEffectRuntime {
                            effect: b.effect,
                            target: b.target,
                            trigger: b.trigger,
                            instance: Some(b.instance),
                            remove_on_end: true,
                            applied: true,
                        },
                    );
                    // Confirmed bindings never consult the original correlation order.
                    plan.bindings.track(TrackedBinding {
                        actor,
                        action: a.action,
                        binding_id: b.binding_id,
                        target: b.target,
                        effect: b.effect,
                        order: ActorOrder {
                            producer: saved.id,
                            sequence: 0,
                        },
                        instance: Some(b.instance),
                    });
                    plan.bindings.record_instance(
                        actor,
                        a.action,
                        b.binding_id,
                        b.target,
                        b.instance,
                    );
                }
                state.active.push(active);
            }
            plan.activity
                .refresh_actor(actor, !state.active.is_empty(), false);
            plan.states.insert(actor, state);
        }
        Ok(plan)
    }
    pub(crate) fn install(self, w: &mut World) {
        if self.producer.is_some() {
            w.insert_resource(GameplayAbilityProducer(self.producer));
            w.insert_resource(self.activity);
            w.insert_resource(self.bindings);
            w.insert_resource(self.cooldowns);
        }
    }
}
