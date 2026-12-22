//! Bevy integration, deadline processing, deterministic request execution, and
//! atomic effect application.

use bevy::{
    ecs::{message::MessageReader, world::DeferredWorld},
    prelude::*,
};

use crate::{
    ActorEffects, ActorInstance, ActorOrder, ActorProducer, ActorRuntime, ActorSet, AttributeError,
    AttributeKind, AttributeModifier, AttributeSet, CapabilityMessage, CapabilityUpdate,
    ExtensionIdAllocator, ModifierOp, SourceToken, SourceTokenAllocator, TagSet,
};

use super::metrics;
use super::{
    ActiveEffect, ActiveEffects, DeadlineKind, DurationPolicy, EffectCommand, EffectCounters,
    EffectDeadline, EffectDefinition, EffectError, EffectEvent, EffectEventKind, EffectExecution,
    EffectId, EffectInstanceId, EffectModifier, EffectPerfStats, EffectPermissions, EffectRegistry,
    EffectRequest, EffectSchedule, ExecutionScaling, PeriodFailurePolicy, RemovalReason,
    StackingPolicy,
};
use crate::TagQuery;

/// Source-token namespace reserved for the effect plugin at app build time.
#[derive(Resource)]
pub(crate) struct PluginSourceTokens(pub(crate) SourceTokenAllocator);

/// Permission removals deferred so a one-tick control effect always reaches at
/// least one restricted dispatch before its permission source is withdrawn.
#[derive(Resource, Default)]
pub(crate) struct DeferredPermissionRemovals {
    pub(crate) entries: Vec<DeferredPermissionRemoval>,
}

pub(crate) struct DeferredPermissionRemoval {
    pub(crate) target: Entity,
    pub(crate) source: SourceToken,
}

#[derive(Resource)]
struct EffectPermissionProducer(ActorProducer);

#[derive(Resource, Default)]
struct PendingEffectRequests(Vec<EffectRequest>);

#[derive(Resource, Default)]
struct EffectInstanceCounter(u64);

/// Gameplay effect system plugin. Installs tag and attribute support when
/// missing, registers effect messages, and schedules lifecycle work in
/// `PreCollect` / `ApplyEffects`.
#[derive(Default)]
pub struct EffectPlugin;

impl Plugin for EffectPlugin {
    fn build(&self, app: &mut App) {
        if app.world().get_resource::<EffectRegistry>().is_none() {
            let registry = app
                .world()
                .get_resource::<ActorRuntime>()
                .map(|runtime| runtime.effect_registry().clone())
                .unwrap_or_default();
            app.insert_resource(registry);
        }
        if !app.is_plugin_added::<crate::attributes::AttributePlugin>() {
            app.add_plugins(crate::attributes::AttributePlugin);
        }
        if !app.is_plugin_added::<crate::tags::TagPlugin>() {
            app.add_plugins(crate::tags::TagPlugin);
        }
        app.init_resource::<ExtensionIdAllocator>()
            .init_resource::<EffectSchedule>()
            .init_resource::<DeferredPermissionRemovals>()
            .init_resource::<PendingEffectRequests>()
            .init_resource::<EffectInstanceCounter>()
            .init_resource::<EffectPerfStats>()
            .init_resource::<EffectCounters>()
            .add_message::<EffectRequest>()
            .add_message::<EffectEvent>();
        if app.world().get_resource::<PluginSourceTokens>().is_none() {
            let allocator = app
                .world_mut()
                .resource_mut::<ExtensionIdAllocator>()
                .allocate_source_token_allocator();
            app.insert_resource(PluginSourceTokens(allocator));
        }
        if app
            .world()
            .get_resource::<EffectPermissionProducer>()
            .is_none()
        {
            let producer = app
                .world_mut()
                .resource_mut::<ExtensionIdAllocator>()
                .allocate_producer();
            app.insert_resource(EffectPermissionProducer(ActorProducer::new(producer)));
        }
        app.add_systems(
            FixedUpdate,
            (
                pre_collect_effects.in_set(ActorSet::PreCollect),
                (collect_effect_requests, apply_effects)
                    .chain()
                    .in_set(ActorSet::ApplyEffects),
            ),
        );
    }
}

/// Plural alias for [`EffectPlugin`].
pub type EffectsPlugin = EffectPlugin;

fn current_tick(world: &World) -> u64 {
    world
        .get_resource::<ActorEffects>()
        .map_or(0, |effects| effects.tick())
}

fn emit(
    world: &mut World,
    target: Entity,
    effect: EffectId,
    instance: Option<EffectInstanceId>,
    kind: EffectEventKind,
) {
    let _ = world.write_message(EffectEvent {
        target,
        effect,
        instance,
        kind,
    });
}

fn send_capability(world: &mut World, target: Entity, update: CapabilityUpdate) {
    let mark = metrics::mark();
    let order = world
        .get_resource_mut::<EffectPermissionProducer>()
        .map(|mut producer| producer.0.next_order())
        .unwrap_or(ActorOrder {
            producer: 0,
            sequence: 0,
        });
    let _ = world.write_message(CapabilityMessage {
        target,
        order,
        update,
    });
    metrics::finish(world, mark, |stats| &mut stats.permission_ns);
}

pub(crate) fn cleanup_discarded_active_effects(world: &mut DeferredWorld, entity: Entity) {
    let effects: Vec<ActiveEffect> = world
        .get_mut::<ActiveEffects>(entity)
        .map(|active| active.instances().to_vec())
        .unwrap_or_default();
    if let Some(mut schedule) = world.get_resource_mut::<EffectSchedule>() {
        schedule.remove_entity(entity);
    }
    if !effects.is_empty() {
        if let Some(mut attributes) = world.get_mut::<AttributeSet>(entity) {
            for effect in &effects {
                for source in &effect.modifier_sources {
                    attributes.remove_source(*source);
                }
            }
        }
        if let Some(mut tags) = world.get_mut::<TagSet>(entity) {
            for effect in &effects {
                tags.remove_source(effect.source);
            }
        }
    }
    let mut permission_sources = Vec::new();
    if let Some(registry) = world.get_resource::<EffectRegistry>() {
        for effect in &effects {
            let has_permissions = registry
                .get(effect.definition)
                .and_then(|definition| definition.permissions.as_ref())
                .is_some_and(EffectPermissions::is_effective);
            if has_permissions {
                permission_sources.push(effect.source);
            }
        }
    }
    if let Some(mut deferred) = world.get_resource_mut::<DeferredPermissionRemovals>() {
        deferred.entries.retain(|entry| {
            if entry.target == entity {
                permission_sources.push(entry.source);
                false
            } else {
                true
            }
        });
    }
    for source in permission_sources {
        let order = world
            .get_resource_mut::<EffectPermissionProducer>()
            .map(|mut producer| producer.0.next_order())
            .unwrap_or(ActorOrder {
                producer: 0,
                sequence: 0,
            });
        let _ = world.write_message(CapabilityMessage {
            target: entity,
            order,
            update: CapabilityUpdate::Remove(source),
        });
    }
}

fn push_deadline(world: &mut World, deadline: EffectDeadline) {
    if let Some(mut schedule) = world.get_resource_mut::<EffectSchedule>() {
        schedule.insert(deadline);
    }
}

fn schedule_all(
    world: &mut World,
    target: Entity,
    instance: EffectInstanceId,
    definition: EffectId,
    generation: u64,
    expire_tick: Option<u64>,
    next_period_tick: Option<u64>,
) {
    if let Some(expire_tick) = expire_tick {
        push_deadline(
            world,
            EffectDeadline {
                tick: expire_tick,
                target,
                instance,
                effect: definition,
                generation,
                kind: DeadlineKind::Expire,
            },
        );
    }
    if let Some(next_tick) = next_period_tick
        && expire_tick.is_none_or(|expire_tick| next_tick < expire_tick)
    {
        push_deadline(
            world,
            EffectDeadline {
                tick: next_tick,
                target,
                instance,
                effect: definition,
                generation,
                kind: DeadlineKind::Period,
            },
        );
    }
}

fn scaled_operation(operation: ModifierOp, stacks: u16) -> Result<ModifierOp, EffectError> {
    let count = f32::from(stacks);
    let scaled = match operation {
        ModifierOp::Add(value) => ModifierOp::Add(value * count),
        ModifierOp::AddPercent(value) => ModifierOp::AddPercent(value * count),
        ModifierOp::Multiply(value) => ModifierOp::Multiply(value.powi(i32::from(stacks))),
        ModifierOp::Override(value) => ModifierOp::Override(value),
    };
    if !scaled.valid() {
        return Err(EffectError::InvalidModifier(
            "stacked modifier value is not finite",
        ));
    }
    Ok(scaled)
}

fn prevalidate_modifiers(
    world: &World,
    target: Entity,
    modifiers: &[EffectModifier],
    sources: &[SourceToken],
    stacks: u16,
) -> Result<(), EffectError> {
    if modifiers.len() != sources.len() {
        return Err(EffectError::InvalidModifier(
            "modifier source token count does not match modifier count",
        ));
    }
    let Some(attributes) = world.get::<AttributeSet>(target) else {
        return Err(EffectError::MissingAttributeSet);
    };
    for (modifier, _source) in modifiers.iter().zip(sources) {
        let operation = scaled_operation(modifier.operation, stacks)?;
        let Some(definition) = attributes.registry().get(modifier.attribute) else {
            return Err(EffectError::Attribute(AttributeError::UnknownAttribute(
                modifier.attribute,
            )));
        };
        if definition.kind != AttributeKind::Stat {
            return Err(EffectError::Attribute(AttributeError::NotStat(
                modifier.attribute,
            )));
        }
        if !operation.valid() {
            return Err(EffectError::Attribute(AttributeError::NonFinite));
        }
    }
    Ok(())
}

fn scale_execution(
    execution: EffectExecution,
    scaling: ExecutionScaling,
    stacks: u16,
) -> Result<EffectExecution, EffectError> {
    let base = execution.amount();
    if !base.is_finite() || base < 0.0 {
        return Err(EffectError::Attribute(AttributeError::InvalidAmount));
    }
    let amount = execution.scaled_amount(scaling, stacks);
    if !amount.is_finite() {
        return Err(EffectError::Attribute(AttributeError::NonFinite));
    }
    if amount < 0.0 {
        return Err(EffectError::Attribute(AttributeError::InvalidAmount));
    }
    Ok(match execution {
        EffectExecution::Consume { attribute, .. } => {
            EffectExecution::Consume { attribute, amount }
        }
        EffectExecution::Restore { attribute, .. } => {
            EffectExecution::Restore { attribute, amount }
        }
    })
}

fn prevalidate_executions(
    world: &World,
    target: Entity,
    executions: &[EffectExecution],
    scaling: ExecutionScaling,
    stacks: u16,
) -> Result<(), EffectError> {
    if executions.is_empty() {
        return Ok(());
    }
    let Some(attributes) = world.get::<AttributeSet>(target) else {
        return Err(EffectError::MissingAttributeSet);
    };
    if let [execution] = executions {
        let execution = scale_execution(*execution, scaling, stacks)?;
        let attribute = execution.attribute();
        let amount = execution.amount();
        let Some(definition) = attributes.registry().get(attribute) else {
            return Err(EffectError::Attribute(AttributeError::UnknownAttribute(
                attribute,
            )));
        };
        if definition.kind != AttributeKind::Resource {
            return Err(EffectError::Attribute(AttributeError::NotResource(
                attribute,
            )));
        }
        let base = attributes.base(attribute);
        let next = match execution {
            EffectExecution::Consume { .. } => base - amount,
            EffectExecution::Restore { .. } => base + amount,
        };
        if !next.is_finite() {
            return Err(EffectError::Attribute(AttributeError::NonFinite));
        }
        return Ok(());
    }
    let mut scratch = attributes.clone();
    for execution in executions {
        match scale_execution(*execution, scaling, stacks)? {
            EffectExecution::Consume { attribute, amount } => scratch
                .consume(attribute, amount)
                .map_err(EffectError::Attribute)?,
            EffectExecution::Restore { attribute, amount } => scratch
                .restore(attribute, amount)
                .map_err(EffectError::Attribute)?,
        }
    }
    Ok(())
}

fn commit_executions(
    world: &mut World,
    target: Entity,
    executions: &[EffectExecution],
    scaling: ExecutionScaling,
    stacks: u16,
) -> Result<(), EffectError> {
    if executions.is_empty() {
        return Ok(());
    }
    let Some(mut attributes) = world.get_mut::<AttributeSet>(target) else {
        return Err(EffectError::MissingAttributeSet);
    };
    if let [execution] = executions {
        match scale_execution(*execution, scaling, stacks)? {
            EffectExecution::Consume { attribute, amount } => attributes
                .consume(attribute, amount)
                .map_err(EffectError::Attribute)?,
            EffectExecution::Restore { attribute, amount } => attributes
                .restore(attribute, amount)
                .map_err(EffectError::Attribute)?,
        }
        return Ok(());
    }
    let mut scratch = attributes.clone();
    for execution in executions {
        match scale_execution(*execution, scaling, stacks)? {
            EffectExecution::Consume { attribute, amount } => scratch
                .consume(attribute, amount)
                .map_err(EffectError::Attribute)?,
            EffectExecution::Restore { attribute, amount } => scratch
                .restore(attribute, amount)
                .map_err(EffectError::Attribute)?,
        }
    }
    *attributes = scratch;
    Ok(())
}

fn validate_target_state(
    world: &World,
    target: Entity,
    instigator: Option<Entity>,
    def: &EffectDefinition,
) -> Result<(), EffectError> {
    if world.get_entity(target).is_err() {
        return Err(EffectError::MissingTarget);
    }
    if let Some(instigator) = instigator
        && world.get_entity(instigator).is_err()
    {
        return Err(EffectError::MissingInstigator);
    }
    let (has_actor, dead, faulted) = match world.get::<ActorInstance>(target) {
        Some(actor) => {
            let dead = world
                .get_resource::<ActorRuntime>()
                .is_some_and(|runtime| actor.is_dead(runtime));
            (true, dead, actor.fault().is_some())
        }
        None => (false, false, false),
    };
    if dead {
        return Err(EffectError::TargetDead);
    }
    if faulted {
        return Err(EffectError::TargetFaulted);
    }
    let needs_permissions = def
        .permissions
        .as_ref()
        .is_some_and(EffectPermissions::is_effective);
    if needs_permissions {
        if !has_actor {
            return Err(EffectError::MissingActor);
        }
        let source = def.permissions.as_ref().expect("checked above").to_source();
        let runtime = world
            .get_resource::<ActorRuntime>()
            .ok_or(EffectError::MissingActor)?;
        runtime
            .validate_source(&source)
            .map_err(EffectError::InvalidPermissions)?;
    }
    let needs_attributes = !def.modifiers.is_empty() || !def.executions.is_empty();
    if needs_attributes && world.get::<AttributeSet>(target).is_none() {
        return Err(EffectError::MissingAttributeSet);
    }
    let needs_tags = !def.granted_tags.is_empty() || !def.requirements.is_empty();
    if needs_tags && world.get::<TagSet>(target).is_none() {
        return Err(EffectError::MissingTagSet);
    }
    if !def.requirements.is_empty() {
        let tags = world
            .get::<TagSet>(target)
            .ok_or(EffectError::MissingTagSet)?;
        if !def.requirements.satisfied(tags) {
            return Err(EffectError::RequirementsNotMet);
        }
    }
    Ok(())
}

fn next_instance_id(world: &mut World) -> Result<EffectInstanceId, EffectError> {
    let mut counter = world
        .get_resource_mut::<EffectInstanceCounter>()
        .ok_or(EffectError::MissingTarget)?;
    if counter.0 == u64::MAX {
        return Err(EffectError::TickOverflow);
    }
    counter.0 += 1;
    Ok(EffectInstanceId(counter.0))
}

fn allocate_tokens(
    world: &mut World,
    count: usize,
) -> Result<(SourceToken, Vec<SourceToken>), EffectError> {
    let Some(mut tokens) = world.get_resource_mut::<PluginSourceTokens>() else {
        return Err(EffectError::SourceTokensExhausted);
    };
    if tokens.0.remaining() < count as u64 {
        return Err(EffectError::SourceTokensExhausted);
    }
    let main = tokens
        .0
        .try_allocate()
        .ok_or(EffectError::SourceTokensExhausted)?;
    let mut modifier_sources = Vec::with_capacity(count.saturating_sub(1));
    for _ in 1..count {
        modifier_sources.push(
            tokens
                .0
                .try_allocate()
                .ok_or(EffectError::SourceTokensExhausted)?,
        );
    }
    Ok((main, modifier_sources))
}

fn matches_scope(
    effect: &ActiveEffect,
    def: &EffectDefinition,
    instigator: Option<Entity>,
) -> bool {
    if effect.definition != def.id {
        return false;
    }
    match def.scope {
        super::StackScope::ByTarget => true,
        super::StackScope::ByInstigator => effect.instigator == instigator,
    }
}

fn refresh_expiry(
    world: &mut World,
    target: Entity,
    instance_id: EffectInstanceId,
    new_expire: Option<u64>,
) -> bool {
    let Some(expire_tick) = new_expire else {
        return false;
    };
    let (definition, generation, next_period_tick) = {
        let Some(mut active) = world.get_mut::<ActiveEffects>(target) else {
            return false;
        };
        let Some(live) = active.get_mut(instance_id) else {
            return false;
        };
        live.expire_tick = Some(expire_tick);
        live.generation = live.generation.wrapping_add(1);
        (live.definition, live.generation, live.next_period_tick)
    };
    schedule_all(
        world,
        target,
        instance_id,
        definition,
        generation,
        Some(expire_tick),
        next_period_tick,
    );
    true
}

fn remove_instance(
    world: &mut World,
    target: Entity,
    instance_id: EffectInstanceId,
    reason: RemovalReason,
    now: u64,
    from_pre_collect: bool,
) -> bool {
    let mark = metrics::mark();
    let Some(effect) = world
        .get_mut::<ActiveEffects>(target)
        .and_then(|mut active| active.remove(instance_id))
    else {
        metrics::finish(world, mark, |stats| &mut stats.removal_ns);
        return false;
    };
    metrics::finish(world, mark, |stats| &mut stats.removal_ns);
    metrics::count(world, |counters| &mut counters.removed);
    if let Some(mut attributes) = world.get_mut::<AttributeSet>(target) {
        for source in &effect.modifier_sources {
            attributes.remove_source(*source);
        }
    }
    if let Some(mut tags) = world.get_mut::<TagSet>(target) {
        tags.remove_source(effect.source);
    }
    let has_permissions = world
        .get_resource::<EffectRegistry>()
        .and_then(|registry| registry.get(effect.definition))
        .and_then(|definition| definition.permissions.as_ref())
        .is_some_and(EffectPermissions::is_effective);
    if has_permissions {
        let defer = from_pre_collect && now <= effect.start_tick.saturating_add(1);
        if defer {
            if let Some(mut pending) = world.get_resource_mut::<DeferredPermissionRemovals>() {
                pending.entries.push(DeferredPermissionRemoval {
                    target,
                    source: effect.source,
                });
            }
        } else {
            send_capability(world, target, CapabilityUpdate::Remove(effect.source));
        }
    }
    emit(
        world,
        target,
        effect.definition,
        Some(instance_id),
        EffectEventKind::Removed(reason),
    );
    true
}

fn flush_deferred_permissions(world: &mut World) {
    let entries = {
        let Some(mut pending) = world.get_resource_mut::<DeferredPermissionRemovals>() else {
            return;
        };
        std::mem::take(&mut pending.entries)
    };
    for entry in entries {
        if world.get_entity(entry.target).is_ok() {
            send_capability(world, entry.target, CapabilityUpdate::Remove(entry.source));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn advance_period(
    world: &mut World,
    target: Entity,
    instance_id: EffectInstanceId,
    definition_id: EffectId,
    period_ticks: u64,
    generation: u64,
    expire_tick: Option<u64>,
    next_period_tick: Option<u64>,
) -> bool {
    let next = next_period_tick.and_then(|tick| tick.checked_add(period_ticks));
    {
        let Some(mut active) = world.get_mut::<ActiveEffects>(target) else {
            return false;
        };
        let Some(live) = active.get_mut(instance_id) else {
            return false;
        };
        if live.generation != generation {
            return false;
        }
        live.next_period_tick = next;
    }
    if let Some(next_tick) = next
        && expire_tick.is_none_or(|expire| next_tick < expire)
    {
        push_deadline(
            world,
            EffectDeadline {
                tick: next_tick,
                target,
                instance: instance_id,
                effect: definition_id,
                generation,
                kind: DeadlineKind::Period,
            },
        );
    }
    true
}

fn handle_deadline(world: &mut World, deadline: EffectDeadline, now: u64) {
    if world.get_entity(deadline.target).is_err() {
        return;
    }
    let Some((generation, definition_id, expire_tick, next_period_tick, stacks)) = world
        .get::<ActiveEffects>(deadline.target)
        .and_then(|active| active.get(deadline.instance))
        .map(|effect| {
            (
                effect.generation,
                effect.definition,
                effect.expire_tick,
                effect.next_period_tick,
                effect.stacks,
            )
        })
    else {
        return;
    };
    if generation != deadline.generation {
        return;
    }
    let Some(registry) = world.get_resource::<EffectRegistry>().cloned() else {
        return;
    };
    let Some(def) = registry.get(definition_id) else {
        remove_instance(
            world,
            deadline.target,
            deadline.instance,
            RemovalReason::Cleanup,
            now,
            true,
        );
        return;
    };
    match deadline.kind {
        DeadlineKind::Expire => {
            if expire_tick != Some(deadline.tick) {
                return;
            }
            remove_instance(
                world,
                deadline.target,
                deadline.instance,
                RemovalReason::Expired,
                now,
                true,
            );
        }
        DeadlineKind::Period => {
            if next_period_tick != Some(deadline.tick) {
                return;
            }
            if expire_tick.is_some_and(|expire| expire <= now) {
                return;
            }
            let Some(period) = def.period else {
                return;
            };
            if let Err(error) = commit_executions(
                world,
                deadline.target,
                &def.executions,
                def.execution_scaling,
                stacks,
            ) {
                emit(
                    world,
                    deadline.target,
                    definition_id,
                    Some(deadline.instance),
                    EffectEventKind::Rejected(error),
                );
                match period.failure_policy {
                    PeriodFailurePolicy::Remove => {
                        remove_instance(
                            world,
                            deadline.target,
                            deadline.instance,
                            RemovalReason::Cleanup,
                            now,
                            true,
                        );
                    }
                    PeriodFailurePolicy::SkipAndContinue => {
                        advance_period(
                            world,
                            deadline.target,
                            deadline.instance,
                            definition_id,
                            period.ticks,
                            generation,
                            expire_tick,
                            next_period_tick,
                        );
                    }
                }
                return;
            }
            if advance_period(
                world,
                deadline.target,
                deadline.instance,
                definition_id,
                period.ticks,
                generation,
                expire_tick,
                next_period_tick,
            ) {
                emit(
                    world,
                    deadline.target,
                    definition_id,
                    Some(deadline.instance),
                    EffectEventKind::PeriodExecuted,
                );
                metrics::count(world, |counters| &mut counters.periodic);
            }
        }
    }
}

fn cleanup_lifecycle(world: &mut World) {
    let mark = metrics::mark();
    cleanup_lifecycle_inner(world);
    metrics::finish(world, mark, |stats| &mut stats.lifecycle_ns);
}

fn cleanup_lifecycle_inner(world: &mut World) {
    let now = current_tick(world);
    let Some(registry) = world.get_resource::<EffectRegistry>().cloned() else {
        return;
    };
    let targets: Vec<Entity> = world
        .query_filtered::<Entity, With<ActiveEffects>>()
        .iter(world)
        .collect();
    let mut removals = Vec::new();
    metrics::add_count(
        world,
        |counters| &mut counters.scanned_entities,
        targets.len() as u64,
    );
    for target in targets {
        if world.get_entity(target).is_err() {
            continue;
        }
        let dead = match (
            world.get::<ActorInstance>(target),
            world.get_resource::<ActorRuntime>(),
        ) {
            (Some(actor), Some(runtime)) => actor.is_dead(runtime),
            _ => false,
        };
        removals.clear();
        let active_len = world
            .get::<ActiveEffects>(target)
            .map_or(0, ActiveEffects::len);
        metrics::add_count(
            world,
            |counters| &mut counters.scanned_instances,
            active_len as u64,
        );
        if let Some(active) = world.get::<ActiveEffects>(target) {
            for effect in active.iter() {
                let Some(def) = registry.get(effect.definition) else {
                    removals.push((effect.instance, RemovalReason::Cleanup));
                    continue;
                };
                if dead && def.cleanup.on_death == super::RemovalPolicy::Remove {
                    removals.push((effect.instance, RemovalReason::TargetDied));
                    continue;
                }
                if def.cleanup.on_instigator_lost == super::RemovalPolicy::Remove
                    && let Some(instigator) = effect.instigator
                    && world.get_entity(instigator).is_err()
                {
                    removals.push((effect.instance, RemovalReason::InstigatorLost));
                }
            }
        }
        for &(instance, reason) in &removals {
            remove_instance(world, target, instance, reason, now, true);
        }
    }
}

fn live_deadline_count(world: &mut World) -> usize {
    let mut count = 0;
    let mut query = world.query::<&ActiveEffects>();
    for active in query.iter(world) {
        for effect in active.iter() {
            if effect.expire_tick.is_some() {
                count += 1;
            }
            if let Some(next) = effect.next_period_tick
                && effect.expire_tick.is_none_or(|expire| next < expire)
            {
                count += 1;
            }
        }
    }
    count
}

fn compact_effect_schedule_if_needed(world: &mut World) {
    let mark = metrics::mark();
    let Some(pending) = world
        .get_resource::<EffectSchedule>()
        .map(EffectSchedule::pending)
    else {
        metrics::finish(world, mark, |stats| &mut stats.compact_ns);
        return;
    };
    if pending <= 4096 {
        metrics::finish(world, mark, |stats| &mut stats.compact_ns);
        return;
    }
    let live = live_deadline_count(world);
    if pending <= live.saturating_mul(4) {
        metrics::finish(world, mark, |stats| &mut stats.compact_ns);
        return;
    }
    let Some(mut schedule) = world
        .get_resource_mut::<EffectSchedule>()
        .map(|mut schedule| std::mem::take(&mut *schedule))
    else {
        metrics::finish(world, mark, |stats| &mut stats.compact_ns);
        return;
    };
    schedule.compact(|deadline| {
        let Some(active) = world.get::<ActiveEffects>(deadline.target) else {
            return false;
        };
        let Some(effect) = active.get(deadline.instance) else {
            return false;
        };
        if effect.generation != deadline.generation || effect.definition != deadline.effect {
            return false;
        }
        match deadline.kind {
            DeadlineKind::Expire => effect.expire_tick == Some(deadline.tick),
            DeadlineKind::Period => {
                effect.next_period_tick == Some(deadline.tick)
                    && effect
                        .expire_tick
                        .is_none_or(|expire| deadline.tick < expire)
            }
        }
    });
    if let Some(mut current) = world.get_resource_mut::<EffectSchedule>() {
        *current = schedule;
    }
    metrics::count(world, |counters| &mut counters.compactions);
    metrics::finish(world, mark, |stats| &mut stats.compact_ns);
}

fn pre_collect_effects(world: &mut World) {
    metrics::begin_tick(world);
    let now = current_tick(world);
    // Same-tick order: cleanup invalid instances, then natural expiry, then
    // periodic execution. Deadlines are sorted Expire before Period.
    cleanup_lifecycle(world);
    let mark = metrics::mark();
    let due = world
        .get_resource_mut::<EffectSchedule>()
        .map(|mut schedule| schedule.take_due(now))
        .unwrap_or_default();
    metrics::add_count(
        world,
        |counters| &mut counters.processed_deadlines,
        due.len() as u64,
    );
    for deadline in due {
        handle_deadline(world, deadline, now);
    }
    metrics::finish(world, mark, |stats| &mut stats.deadline_ns);
    compact_effect_schedule_if_needed(world);
}

fn collect_effect_requests(
    mut reader: MessageReader<EffectRequest>,
    mut pending: ResMut<PendingEffectRequests>,
) {
    pending.0.extend(reader.read().cloned());
}

fn apply_effects(world: &mut World) {
    let mut batch = world
        .get_resource_mut::<PendingEffectRequests>()
        .map(|mut pending| std::mem::take(&mut pending.0))
        .unwrap_or_default();
    let sort_mark = metrics::mark();
    batch.sort_by_key(|request| (request.target, request.order));
    metrics::finish(world, sort_mark, |stats| &mut stats.request_sort_ns);
    let permission_mark = metrics::mark();
    flush_deferred_permissions(world);
    metrics::finish(world, permission_mark, |stats| &mut stats.permission_ns);
    let mut requests = batch.into_iter().peekable();
    while let Some(first) = requests.next() {
        let target = first.target;
        let order = first.order;
        if requests
            .peek()
            .is_some_and(|next| next.target == target && next.order == order)
        {
            let mut rejected = Vec::new();
            if let EffectCommand::Apply { effect, instigator } = first.command {
                rejected.push((effect, instigator));
            }
            while requests
                .peek()
                .is_some_and(|next| next.target == target && next.order == order)
            {
                let next = requests.next().expect("peeked request exists");
                if let EffectCommand::Apply { effect, instigator } = next.command {
                    rejected.push((effect, instigator));
                }
            }
            rejected.sort();
            for (effect, _instigator) in rejected {
                emit(
                    world,
                    target,
                    effect,
                    None,
                    EffectEventKind::Rejected(EffectError::DuplicateOrder),
                );
                metrics::count(world, |counters| &mut counters.rejected);
            }
        } else {
            execute_command(world, first);
        }
    }
    cleanup_lifecycle(world);
    compact_effect_schedule_if_needed(world);
}

fn execute_command(world: &mut World, request: EffectRequest) {
    let target = request.target;
    match request.command {
        EffectCommand::Apply { effect, instigator } => {
            let application_mark = metrics::mark();
            let result = apply_effect(world, target, effect, instigator);
            metrics::finish(world, application_mark, |stats| &mut stats.application_ns);
            if let Err(error) = result {
                emit(
                    world,
                    target,
                    effect,
                    None,
                    EffectEventKind::Rejected(error),
                );
                metrics::count(world, |counters| &mut counters.rejected);
            }
        }
        EffectCommand::Remove { instance } => {
            let now = current_tick(world);
            remove_instance(world, target, instance, RemovalReason::Removed, now, false);
        }
        EffectCommand::Dispel { query } => {
            dispel(world, target, &query);
        }
        EffectCommand::Clear => {
            let now = current_tick(world);
            let ids: Vec<EffectInstanceId> = world
                .get::<ActiveEffects>(target)
                .map(|active| active.iter().map(|effect| effect.instance).collect())
                .unwrap_or_default();
            for instance in ids {
                remove_instance(world, target, instance, RemovalReason::Cleared, now, false);
            }
        }
    }
}

fn dispel(world: &mut World, target: Entity, query: &TagQuery) {
    if query.is_empty() {
        return;
    }
    let now = current_tick(world);
    let Some(registry) = world.get_resource::<EffectRegistry>().cloned() else {
        return;
    };
    let tags = registry.tags();
    let ids: Vec<EffectInstanceId> = world
        .get::<ActiveEffects>(target)
        .map(|active| {
            active
                .iter()
                .filter(|effect| {
                    registry.get(effect.definition).is_some_and(|def| {
                        def.effect_tags.iter().any(|tag| {
                            query.contains(*tag)
                                || tags
                                    .ancestors(*tag)
                                    .iter()
                                    .any(|parent| query.contains(*parent))
                        })
                    })
                })
                .map(|effect| effect.instance)
                .collect()
        })
        .unwrap_or_default();
    for instance in ids {
        remove_instance(world, target, instance, RemovalReason::Dispel, now, false);
    }
}

fn apply_stacked_modifiers(
    world: &mut World,
    target: Entity,
    def: &EffectDefinition,
    sources: &[SourceToken],
    stacks: u16,
) -> Result<(), EffectError> {
    if def.modifiers.is_empty() {
        return Ok(());
    }
    let Some(mut attributes) = world.get_mut::<AttributeSet>(target) else {
        return Err(EffectError::MissingAttributeSet);
    };
    for (modifier, source) in def.modifiers.iter().zip(sources) {
        let operation = scaled_operation(modifier.operation, stacks)?;
        attributes
            .apply_modifier(
                AttributeModifier::new(*source, modifier.attribute, operation)
                    .priority(modifier.priority),
            )
            .map_err(EffectError::Attribute)?;
    }
    Ok(())
}

fn restore_stacked_modifiers(
    world: &mut World,
    target: Entity,
    def: &EffectDefinition,
    sources: &[SourceToken],
    stacks: u16,
) {
    let Some(mut attributes) = world.get_mut::<AttributeSet>(target) else {
        return;
    };
    for (modifier, source) in def.modifiers.iter().zip(sources) {
        if let Ok(operation) = scaled_operation(modifier.operation, stacks) {
            let _ = attributes.apply_modifier(
                AttributeModifier::new(*source, modifier.attribute, operation)
                    .priority(modifier.priority),
            );
        }
    }
}

fn apply_effect(
    world: &mut World,
    target: Entity,
    effect_id: EffectId,
    instigator: Option<Entity>,
) -> Result<(), EffectError> {
    let now = current_tick(world);
    let registry = world
        .get_resource::<EffectRegistry>()
        .cloned()
        .ok_or(EffectError::UnknownEffect(effect_id))?;
    let def = registry
        .get(effect_id)
        .ok_or(EffectError::UnknownEffect(effect_id))?;

    let validation_mark = metrics::mark();
    validate_target_state(world, target, instigator, def)?;
    metrics::finish(world, validation_mark, |stats| &mut stats.validation_ns);

    let duration_ticks = match def.duration {
        DurationPolicy::Instant => None,
        DurationPolicy::Duration { ticks } => Some(ticks),
        DurationPolicy::Infinite => None,
    };
    let new_expire = match def.duration {
        DurationPolicy::Instant => None,
        DurationPolicy::Duration { ticks } => {
            Some(now.checked_add(ticks).ok_or(EffectError::TickOverflow)?)
        }
        DurationPolicy::Infinite => None,
    };
    let next_period = match def.period {
        Some(period) => Some(
            now.checked_add(period.ticks)
                .ok_or(EffectError::TickOverflow)?,
        ),
        None => None,
    };

    if matches!(def.duration, DurationPolicy::Instant) {
        prevalidate_executions(world, target, &def.executions, def.execution_scaling, 1)?;
        commit_executions(world, target, &def.executions, def.execution_scaling, 1)?;
        emit(world, target, effect_id, None, EffectEventKind::Executed);
        return Ok(());
    }

    match def.stacking {
        StackingPolicy::Independent => {}
        StackingPolicy::Refresh => {
            let matching = world.get::<ActiveEffects>(target).and_then(|active| {
                active
                    .iter()
                    .find(|effect| matches_scope(effect, def, instigator))
                    .map(|effect| effect.instance)
            });
            if let Some(instance_id) = matching {
                if duration_ticks.is_some() {
                    refresh_expiry(world, target, instance_id, new_expire);
                }
                emit(
                    world,
                    target,
                    effect_id,
                    Some(instance_id),
                    EffectEventKind::Refreshed,
                );
                metrics::count(world, |counters| &mut counters.refreshed);
                return Ok(());
            }
        }
        StackingPolicy::Replace => {
            let matching: Vec<EffectInstanceId> = world
                .get::<ActiveEffects>(target)
                .map(|active| {
                    active
                        .iter()
                        .filter(|effect| matches_scope(effect, def, instigator))
                        .map(|effect| effect.instance)
                        .collect()
                })
                .unwrap_or_default();
            if !matching.is_empty() {
                // New tokens must be reserved and all values prevalidated
                // before revoking the old instance so a failed allocation or
                // invalid contribution cannot leave the target bare.
                let (main_source, modifier_sources) =
                    allocate_tokens(world, 1 + def.modifiers.len())?;
                prevalidate_modifiers(world, target, &def.modifiers, &modifier_sources, 1)?;
                prevalidate_executions(world, target, &def.executions, def.execution_scaling, 1)?;
                for instance in matching {
                    remove_instance(world, target, instance, RemovalReason::Replaced, now, false);
                }
                return apply_new_instance(
                    world,
                    target,
                    def,
                    instigator,
                    now,
                    new_expire,
                    next_period,
                    main_source,
                    modifier_sources,
                );
            }
        }
        StackingPolicy::Stack {
            max_stacks,
            refresh_duration,
        } => {
            let matching = world.get::<ActiveEffects>(target).and_then(|active| {
                active
                    .iter()
                    .find(|effect| matches_scope(effect, def, instigator))
                    .map(|effect| (effect.instance, effect.stacks))
            });
            if let Some((instance_id, stacks)) = matching {
                let Some(existing) = world
                    .get::<ActiveEffects>(target)
                    .and_then(|active| active.get(instance_id))
                    .cloned()
                else {
                    return Ok(());
                };
                let next_stacks = stacks.saturating_add(1).min(max_stacks);
                let stack_changed = next_stacks != stacks;
                let execute_on_apply = def.period.is_some_and(|period| period.execute_on_apply);
                if stack_changed {
                    prevalidate_modifiers(
                        world,
                        target,
                        &def.modifiers,
                        &existing.modifier_sources,
                        next_stacks,
                    )?;
                }
                if execute_on_apply {
                    prevalidate_executions(
                        world,
                        target,
                        &def.executions,
                        def.execution_scaling,
                        next_stacks,
                    )?;
                }
                if stack_changed
                    && let Err(error) = apply_stacked_modifiers(
                        world,
                        target,
                        def,
                        &existing.modifier_sources,
                        next_stacks,
                    )
                {
                    restore_stacked_modifiers(
                        world,
                        target,
                        def,
                        &existing.modifier_sources,
                        stacks,
                    );
                    return Err(error);
                }
                if execute_on_apply
                    && let Err(error) = commit_executions(
                        world,
                        target,
                        &def.executions,
                        def.execution_scaling,
                        next_stacks,
                    )
                {
                    if stack_changed {
                        restore_stacked_modifiers(
                            world,
                            target,
                            def,
                            &existing.modifier_sources,
                            stacks,
                        );
                    }
                    return Err(error);
                }
                if stack_changed {
                    if let Some(mut active) = world.get_mut::<ActiveEffects>(target)
                        && let Some(live) = active.get_mut(instance_id)
                    {
                        live.stacks = next_stacks;
                    }
                    emit(
                        world,
                        target,
                        effect_id,
                        Some(instance_id),
                        EffectEventKind::StackChanged,
                    );
                    metrics::count(world, |counters| &mut counters.stacked);
                }
                if refresh_duration {
                    if duration_ticks.is_some() {
                        refresh_expiry(world, target, instance_id, new_expire);
                    }
                    emit(
                        world,
                        target,
                        effect_id,
                        Some(instance_id),
                        EffectEventKind::Refreshed,
                    );
                    metrics::count(world, |counters| &mut counters.refreshed);
                }
                if execute_on_apply {
                    emit(
                        world,
                        target,
                        effect_id,
                        Some(instance_id),
                        EffectEventKind::PeriodExecuted,
                    );
                }
                return Ok(());
            }
        }
    }

    let (main_source, modifier_sources) = allocate_tokens(world, 1 + def.modifiers.len())?;
    apply_new_instance(
        world,
        target,
        def,
        instigator,
        now,
        new_expire,
        next_period,
        main_source,
        modifier_sources,
    )
}

#[allow(clippy::too_many_arguments)]
fn apply_new_instance(
    world: &mut World,
    target: Entity,
    def: &EffectDefinition,
    instigator: Option<Entity>,
    now: u64,
    expire_tick: Option<u64>,
    next_period_tick: Option<u64>,
    main_source: SourceToken,
    modifier_sources: Vec<SourceToken>,
) -> Result<(), EffectError> {
    prevalidate_modifiers(world, target, &def.modifiers, &modifier_sources, 1)?;
    prevalidate_executions(world, target, &def.executions, def.execution_scaling, 1)?;
    let execute_on_apply = def.period.is_some_and(|period| period.execute_on_apply);
    let instance_id = next_instance_id(world)?;

    let mut applied_modifier_sources = Vec::with_capacity(modifier_sources.len());
    if let Some(mut attributes) = world.get_mut::<AttributeSet>(target) {
        for (modifier, source) in def.modifiers.iter().zip(&modifier_sources) {
            let result = attributes.apply_modifier(
                AttributeModifier::new(*source, modifier.attribute, modifier.operation)
                    .priority(modifier.priority),
            );
            if let Err(error) = result {
                for applied in applied_modifier_sources {
                    attributes.remove_source(applied);
                }
                return Err(EffectError::Attribute(error));
            }
            applied_modifier_sources.push(*source);
        }
    }
    if let Some(mut tags) = world.get_mut::<TagSet>(target) {
        for tag in &def.granted_tags {
            tags.grant(main_source, *tag);
        }
    }

    if execute_on_apply
        && let Err(error) =
            commit_executions(world, target, &def.executions, def.execution_scaling, 1)
    {
        if let Some(mut attributes) = world.get_mut::<AttributeSet>(target) {
            for source in &modifier_sources {
                attributes.remove_source(*source);
            }
        }
        if let Some(mut tags) = world.get_mut::<TagSet>(target) {
            tags.remove_source(main_source);
        }
        return Err(error);
    }

    let instance = ActiveEffect {
        instance: instance_id,
        definition: def.id,
        instigator,
        start_tick: now,
        expire_tick,
        next_period_tick,
        stacks: 1,
        generation: 0,
        source: main_source,
        modifier_sources,
    };
    if let Some(mut active) = world.get_mut::<ActiveEffects>(target) {
        active.push(instance);
    } else {
        world
            .entity_mut(target)
            .insert(ActiveEffects::from_instance(instance));
    }
    schedule_all(
        world,
        target,
        instance_id,
        def.id,
        0,
        expire_tick,
        next_period_tick,
    );
    if def
        .permissions
        .as_ref()
        .is_some_and(EffectPermissions::is_effective)
    {
        let source = def.permissions.as_ref().expect("checked above").to_source();
        send_capability(world, target, CapabilityUpdate::Set(main_source, source));
    }
    emit(
        world,
        target,
        def.id,
        Some(instance_id),
        EffectEventKind::Applied,
    );
    metrics::count(world, |counters| &mut counters.applied);
    if execute_on_apply {
        emit(
            world,
            target,
            def.id,
            Some(instance_id),
            EffectEventKind::PeriodExecuted,
        );
    }
    Ok(())
}
