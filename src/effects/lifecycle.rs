//! Lifecycle cleanup for death, despawn, missing definitions, and lost instigators.

use bevy::{ecs::world::DeferredWorld, prelude::*};

use super::contribution::send_capability;
use super::dispatch::{current_tick, emit};
use super::metrics;
use super::plugin::{
    DeferredPermissionRemoval, DeferredPermissionRemovals, EffectPermissionProducer,
};
use super::{
    ActiveEffect, ActiveEffects, EffectInstanceId, EffectPermissions, EffectSchedule, RemovalReason,
};
use crate::{
    ActorInstance, ActorOrder, ActorRuntime, AttributeSet, CapabilityMessage, CapabilityUpdate,
    EffectEventKind, EffectRegistry, TagSet,
};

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

pub(crate) fn remove_instance(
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

pub(crate) fn cleanup_lifecycle(world: &mut World) {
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
