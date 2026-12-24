//! Persistent instances and ownership checks. No request or execution is replayed.
use super::{
    lifecycle::{InstigatorIndex, PendingEffectCleanup, register_instigator},
    plugin::*,
    scratch::EffectScratch,
    validation::scaled_operation,
};
use crate::*;
use bevy::prelude::*;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveEffectParts<E = Entity> {
    pub instance: EffectInstanceId,
    pub definition: EffectId,
    pub instigator: Option<E>,
    pub start_tick: u64,
    pub expire_tick: Option<u64>,
    pub next_period_tick: Option<u64>,
    pub stacks: u16,
    pub generation: u64,
    pub source: SourceToken,
    pub modifier_sources: Vec<SourceToken>,
}
impl<E> ActiveEffectParts<E> {
    pub fn try_map_entities<T, X>(
        self,
        f: impl FnMut(E) -> Result<T, X>,
    ) -> Result<ActiveEffectParts<T>, X> {
        Ok(ActiveEffectParts {
            instance: self.instance,
            definition: self.definition,
            instigator: self.instigator.map(f).transpose()?,
            start_tick: self.start_tick,
            expire_tick: self.expire_tick,
            next_period_tick: self.next_period_tick,
            stacks: self.stacks,
            generation: self.generation,
            source: self.source,
            modifier_sources: self.modifier_sources,
        })
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ActiveEffectsParts<E = Entity> {
    pub instances: Vec<ActiveEffectParts<E>>,
}
impl<E> ActiveEffectsParts<E> {
    pub fn new(instances: Vec<ActiveEffectParts<E>>) -> Self {
        Self { instances }
    }
    pub fn try_map_entities<T, X>(
        self,
        mut f: impl FnMut(E) -> Result<T, X>,
    ) -> Result<ActiveEffectsParts<T>, X> {
        Ok(ActiveEffectsParts::new(
            self.instances
                .into_iter()
                .map(|v| v.try_map_entities(&mut f))
                .collect::<Result<_, X>>()?,
        ))
    }
}
impl ActiveEffects {
    pub fn view(&self) -> &[ActiveEffect] {
        self.instances()
    }
    pub fn to_parts(&self) -> ActiveEffectsParts {
        ActiveEffectsParts::new(
            self.iter()
                .map(|v| ActiveEffectParts {
                    instance: v.instance,
                    definition: v.definition,
                    instigator: v.instigator,
                    start_tick: v.start_tick,
                    expire_tick: v.expire_tick,
                    next_period_tick: v.next_period_tick,
                    stacks: v.stacks,
                    generation: v.generation,
                    source: v.source,
                    modifier_sources: v.modifier_sources.to_vec(),
                })
                .collect(),
        )
    }
    pub fn into_parts(self) -> ActiveEffectsParts {
        self.to_parts()
    }
}
impl ActiveEffectsParts {
    pub(crate) fn into_component(self) -> ActiveEffects {
        let mut active = ActiveEffects::new();
        for v in self.instances {
            active.push(ActiveEffect {
                instance: v.instance,
                definition: v.definition,
                instigator: v.instigator,
                start_tick: v.start_tick,
                expire_tick: v.expire_tick,
                next_period_tick: v.next_period_tick,
                stacks: v.stacks,
                generation: v.generation,
                source: v.source,
                modifier_sources: v.modifier_sources.into(),
            });
        }
        active
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EffectRuntimeParts {
    pub last_instance: u64,
    pub tokens: SourceAllocatorParts,
    pub producer: ActorProducerParts,
}
impl EffectRuntimeParts {
    pub fn capture(w: &World) -> Result<Option<Self>, CaptureError> {
        let Some(s) = w.get_resource::<EffectScratch>() else {
            return Ok(None);
        };
        let missing = CaptureError::UnsupportedState;
        if !s.request_cursor.is_empty(w.get_resource().ok_or(missing)?) {
            return Err(CaptureError::PendingExternalMessages);
        }
        if !s.requests.is_empty()
            || !w
                .get_resource::<DeferredPermissionRemovals>()
                .ok_or(missing)?
                .entries
                .is_empty()
            || !w
                .get_resource::<PendingEffectCleanup>()
                .ok_or(missing)?
                .lost_instigators
                .is_empty()
        {
            return Err(CaptureError::RuntimeBusy);
        }
        if !w
            .get_resource::<EffectRegistry>()
            .ok_or(missing)?
            .same_inner(
                w.get_resource::<ActorRuntime>()
                    .ok_or(missing)?
                    .effect_registry(),
            )
        {
            return Err(missing);
        }
        Ok(Some(Self {
            last_instance: w.get_resource::<EffectInstanceCounter>().ok_or(missing)?.0,
            tokens: w
                .get_resource::<PluginSourceTokens>()
                .ok_or(missing)?
                .0
                .to_parts(),
            producer: w
                .get_resource::<EffectPermissionProducer>()
                .ok_or(missing)?
                .0
                .to_parts(),
        }))
    }
}
pub(crate) struct PreparedEffects {
    tokens: SourceTokenAllocator,
    producer: ActorProducer,
    last: u64,
    schedule: EffectSchedule,
    tracked: Vec<(Entity, EffectInstanceId, Entity)>,
}

fn valid_expiry(v: &ActiveEffectParts, d: &EffectDefinition, now: u64, cooldown: bool) -> bool {
    let ticks = match d.duration {
        DurationPolicy::Instant => return false,
        DurationPolicy::Infinite => return v.expire_tick.is_none() && v.generation == 0,
        DurationPolicy::Duration { ticks } => ticks,
    };
    let (Some(first), Some(end)) = (v.start_tick.checked_add(ticks), v.expire_tick) else {
        return false;
    };
    if end <= now || v.generation == u64::MAX {
        return false;
    }
    // Gameplay commands may shorten or extend a live cooldown arbitrarily.
    if cooldown && v.generation > 0 {
        return true;
    }
    match d.stacking {
        StackingPolicy::Refresh => {}
        StackingPolicy::Stack {
            max_stacks,
            refresh_duration: true,
        } => {
            // Reapplications at the cap still refresh the deadline.
            if u64::from(v.stacks) != (v.generation + 1).min(u64::from(max_stacks)) {
                return false;
            }
        }
        _ => return v.generation == 0 && end == first,
    }
    // Expiration precedes application. Each refresh can extend the lifetime
    // by at most ticks - 1, and multiple refreshes may share a tick.
    end >= first
        && end - first <= now - v.start_tick
        && end - first <= v.generation.saturating_mul(ticks - 1)
}

impl PreparedEffects {
    pub(crate) fn prepare(
        w: &World,
        rt: &ActorRuntime,
        p: &WorldParts,
    ) -> Result<Option<Self>, RestoreError> {
        let dest = EffectRuntimeParts::capture(w)
            .map_err(|e| RestoreError::runtime("effects", e.to_string()))?;
        let (Some(saved), Some(current)) = (p.effects, dest) else {
            if p.effects != dest || p.entities.iter().any(|e| e.effects.is_some()) {
                return Err(RestoreError::IncompatibleRuntime);
            }
            return Ok(None);
        };
        let mut tokens = SourceTokenAllocator::from_parts(current.tokens)?;
        tokens.restore_parts(saved.tokens)?;
        let mut producer = ActorProducer::from_parts(current.producer)?;
        producer.restore_parts(saved.producer)?;
        if saved.last_instance < current.last_instance
            || saved.last_instance == u64::MAX
            || saved.tokens.end > p.runtime.allocator.next_source_token
            || saved.producer.id >= p.runtime.allocator.next_producer
        {
            return Err(RestoreError::allocator("effects", "invalid watermark"));
        }
        let mut plan = Self {
            tokens,
            producer,
            last: saved.last_instance,
            schedule: EffectSchedule::new(),
            tracked: vec![],
        };
        let mut ids = HashSet::new();
        let mut owned = HashSet::new();
        let mut modifiers = HashMap::new();
        let mut tags = HashMap::new();
        let mut permissions = HashMap::new();
        let mut pending_sets = HashSet::new();
        let now = p.runtime.tick;
        let range = (saved.tokens.end - (1 << 32))..saved.tokens.next;
        for e in &p.entities {
            let target = e.entity;
            let mut scopes = HashSet::new();
            for v in e.effects.iter().flat_map(|a| &a.instances) {
                let fail = |path: &str| RestoreError::Effect {
                    actor: target,
                    instance: Some(v.instance),
                    source_token: Some(v.source),
                    path: path.into(),
                    message: "invalid instance or incompatible definition".into(),
                };
                let d = rt
                    .effect_registry()
                    .get(v.definition)
                    .ok_or_else(|| fail("definition"))?;
                if !ids.insert(v.instance) {
                    return Err(RestoreError::DuplicateInstance);
                }
                if v.instance.index() == 0
                    || v.instance.index() > saved.last_instance
                    || v.start_tick == 0
                    || v.start_tick > now
                    || v.instigator.is_some_and(|i| w.get_entity(i).is_err())
                {
                    return Err(fail("identity"));
                }
                let max = match d.stacking {
                    StackingPolicy::Stack { max_stacks, .. } => max_stacks,
                    _ => 1,
                };
                let scope = if d.scope == StackScope::ByTarget {
                    None
                } else {
                    v.instigator
                };
                if !(1..=max).contains(&v.stacks)
                    || d.stacking != StackingPolicy::Independent && !scopes.insert((d.id, scope))
                {
                    return Err(fail("stacks"));
                }
                #[cfg(feature = "ability-gameplay")]
                let cooldown = p.gameplay_producer.is_some()
                    && rt
                        .gameplay_ability_registry()
                        .cooldown_rule_for_effect(d.id)
                        .is_some();
                #[cfg(not(feature = "ability-gameplay"))]
                let cooldown = false;
                if !valid_expiry(v, d, now, cooldown) {
                    return Err(fail("expire_tick"));
                }
                let next = if let Some(period) = d.period {
                    v.start_tick
                        .checked_add(period.ticks)
                        .ok_or_else(|| fail("next_period_tick"))?;
                    now.checked_add(period.ticks - (now - v.start_tick) % period.ticks)
                } else {
                    None
                };
                if next != v.next_period_tick {
                    return Err(fail("next_period_tick"));
                }
                if v.modifier_sources.len() != d.modifiers.len()
                    || (!d.executions.is_empty() || !d.modifiers.is_empty())
                        && e.attributes.is_none()
                    || (!d.granted_tags.is_empty() || !d.requirements.is_empty())
                        && e.tags.is_none()
                {
                    return Err(fail("contributions"));
                }
                for (offset, &s) in std::iter::once(&v.source)
                    .chain(&v.modifier_sources)
                    .enumerate()
                {
                    if !range.contains(&s.0)
                        || v.source.0.checked_add(offset as u64) != Some(s.0)
                        || !owned.insert(s)
                    {
                        return Err(fail("source"));
                    }
                }
                for (m, &s) in d.modifiers.iter().zip(&v.modifier_sources) {
                    let op =
                        scaled_operation(m.operation, v.stacks).map_err(|_| fail("operation"))?;
                    modifiers.insert(
                        (target, s),
                        AttributeModifierParts::new(s, m.attribute, op).priority(m.priority),
                    );
                }
                if !d.granted_tags.is_empty() {
                    tags.insert((target, v.source), d.granted_tags.as_ref());
                }
                if let Some(perms) = d.permissions.as_ref().filter(|v| v.is_effective()) {
                    if e.actor.is_none() {
                        return Err(fail("permissions"));
                    }
                    permissions.insert(v.source, (target, perms.to_source()));
                    if v.start_tick == now {
                        pending_sets.insert(v.source);
                    }
                }
                if d.cleanup.on_instigator_lost == RemovalPolicy::Remove
                    && let Some(i) = v.instigator
                {
                    plan.tracked.push((target, v.instance, i));
                }
                for (kind, tick) in [
                    (DeadlineKind::Expire, v.expire_tick),
                    (
                        DeadlineKind::Period,
                        next.filter(|&t| v.expire_tick.is_none_or(|x| t < x)),
                    ),
                ] {
                    if let Some(tick) = tick {
                        plan.schedule.insert(EffectDeadline {
                            tick,
                            target,
                            instance: v.instance,
                            effect: v.definition,
                            generation: v.generation,
                            kind,
                        });
                    }
                }
            }
        }
        // A token can be set once and removed once, even if both updates are
        // still in the inbox. Checking only the final set masks invalid writes.
        let mut actual = HashMap::new();
        let mut issued = HashSet::new();
        let invalid = || RestoreError::runtime("effects.permissions", "source ownership mismatch");
        let reserved = |s: SourceToken| (range.start..saved.tokens.end).contains(&s.0);
        for e in &p.entities {
            for m in e.attributes.iter().flat_map(|a| &a.modifiers) {
                if reserved(m.source) && modifiers.remove(&(e.entity, m.source)) != Some(*m) {
                    return Err(RestoreError::runtime(
                        "effects.modifiers",
                        "source ownership mismatch",
                    ));
                }
            }
            for t in e.tags.iter().flat_map(|a| &a.contributions) {
                if reserved(t.source)
                    && tags.remove(&(e.entity, t.source)) != Some(t.tags.as_slice())
                {
                    return Err(RestoreError::runtime(
                        "effects.tags",
                        "source ownership mismatch",
                    ));
                }
            }
            for s in e.actor.iter().flat_map(|a| &a.permissions.sources) {
                if reserved(s.token) {
                    if !range.contains(&s.token.0) || !issued.insert(s.token) {
                        return Err(invalid());
                    }
                    actual.insert(s.token, (e.entity, s.source.clone()));
                }
            }
        }
        let mut updates = Vec::new();
        for item in &p.runtime.inbox {
            match item {
                InboxParts::Actor(_, o, _) if o.producer == producer.id() => return Err(invalid()),
                InboxParts::Actor(..) => {}
                InboxParts::Capability(e, o, u) => {
                    let (CapabilityUpdate::Set(s, _) | CapabilityUpdate::Remove(s)) = u;
                    if o.producer == producer.id() {
                        if !range.contains(&s.0) {
                            return Err(invalid());
                        }
                        if matches!(u, CapabilityUpdate::Set(..))
                            && (!issued.insert(*s)
                                || (owned.contains(s) && !pending_sets.remove(s)))
                        {
                            return Err(invalid());
                        }
                        updates.push((*e, *o, u));
                    } else if reserved(*s) {
                        return Err(invalid());
                    }
                }
            }
        }
        updates.sort_by_key(|v| v.1);
        let mut previous = None;
        for (e, o, u) in updates {
            if o.sequence >= producer.sequence() || previous == Some(o.sequence) {
                return Err(RestoreError::allocator(
                    "effect producer",
                    "duplicate or unreserved pending sequence",
                ));
            }
            previous = Some(o.sequence);
            match u {
                CapabilityUpdate::Set(s, v) => {
                    actual.insert(*s, (e, v.clone()));
                }
                CapabilityUpdate::Remove(s) => {
                    let (owner, source) = actual.remove(s).ok_or_else(invalid)?;
                    // A removed instance leaves only its permission source.
                    // Its definition must fit the issued token range, including
                    // consecutive modifier tokens, without overlapping live IDs.
                    if owner != e
                        || owned.contains(s)
                        || !rt.effect_registry().iter().any(|d| {
                            let Some(p) = &d.permissions else {
                                return false;
                            };
                            p.is_effective()
                                && p.grant_states == source.grant_states
                                && p.block_states == source.block_states
                                && p.grant_capabilities == source.grant_capabilities
                                && p.block_capabilities == source.block_capabilities
                                && p.modifiers == source.modifiers
                                && (d.modifiers.len() as u64) < range.end - s.0
                                && (1..=d.modifiers.len() as u64).all(|offset| {
                                    let child = SourceToken(s.0 + offset);
                                    !owned.contains(&child) && !issued.contains(&child)
                                })
                        })
                    {
                        return Err(invalid());
                    }
                }
            }
        }
        if !modifiers.is_empty()
            || !tags.is_empty()
            || !pending_sets.is_empty()
            || permissions != actual
        {
            return Err(RestoreError::runtime(
                "effects",
                "missing or inconsistent contributions",
            ));
        }
        Ok(Some(plan))
    }
    pub(crate) fn install(self, w: &mut World) {
        w.insert_resource(PluginSourceTokens(self.tokens));
        w.insert_resource(EffectPermissionProducer(self.producer));
        w.insert_resource(EffectInstanceCounter(self.last));
        w.insert_resource(self.schedule);
        w.insert_resource(InstigatorIndex::default());
        for (target, id, i) in self.tracked {
            register_instigator(w, target, id, Some(i), true);
        }
    }
}
