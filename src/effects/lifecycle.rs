//! Lifecycle cleanup for death, despawn, missing definitions, and lost instigators.

use std::collections::HashMap;

use smallvec::SmallVec;

use bevy::{
    ecs::{lifecycle::HookContext, world::DeferredWorld},
    prelude::*,
};

use super::contribution::send_capability;
use super::dispatch::{current_tick, emit};
use super::metrics;
use super::plugin::{
    DeferredPermissionRemoval, DeferredPermissionRemovals, EffectPermissionProducer,
};
use super::scratch::EffectScratch;
use super::{
    ActiveEffects, EffectInstanceId, EffectPermissions, EffectSchedule, RemovalPolicy,
    RemovalReason,
};
use crate::{
    ActorEffects, ActorInstance, ActorOrder, ActorRuntime, AttributeSet, CapabilityMessage,
    CapabilityUpdate, EffectEvent, EffectEventKind, EffectRegistry, TagSet,
};

/// Reverse index from an instigator entity to the removable effect instances
/// it owns. Each instigator bucket is ordered, so cleanup is deterministic.
type InstigatorEntries = SmallVec<[(Entity, EffectInstanceId); 2]>;

fn insert_instigator_entry(entries: &mut InstigatorEntries, key: (Entity, EffectInstanceId)) {
    let position = entries.partition_point(|existing| *existing < key);
    if entries.get(position) != Some(&key) {
        entries.insert(position, key);
    }
}

fn remove_instigator_entry(entries: &mut InstigatorEntries, key: (Entity, EffectInstanceId)) {
    if let Ok(position) = entries.binary_search(&key) {
        entries.remove(position);
    }
}

#[derive(Resource, Default, Debug)]
pub(crate) struct InstigatorIndex {
    by_instigator: HashMap<Entity, InstigatorEntries>,
    instigator_of: HashMap<(Entity, EffectInstanceId), Entity>,
}

impl InstigatorIndex {
    fn insert(&mut self, instigator: Entity, target: Entity, instance: EffectInstanceId) -> bool {
        let key = (target, instance);
        if let Some(previous) = self.instigator_of.insert(key, instigator) {
            if previous != instigator {
                let mut empty = false;
                if let Some(entries) = self.by_instigator.get_mut(&previous) {
                    remove_instigator_entry(entries, key);
                    empty = entries.is_empty();
                }
                if empty {
                    self.by_instigator.remove(&previous);
                }
                insert_instigator_entry(self.by_instigator.entry(instigator).or_default(), key);
            }
            return false;
        }
        insert_instigator_entry(self.by_instigator.entry(instigator).or_default(), key);
        true
    }

    fn remove(&mut self, target: Entity, instance: EffectInstanceId) {
        let key = (target, instance);
        if let Some(instigator) = self.instigator_of.remove(&key) {
            let mut empty = false;
            if let Some(entries) = self.by_instigator.get_mut(&instigator) {
                remove_instigator_entry(entries, key);
                empty = entries.is_empty();
            }
            if empty {
                self.by_instigator.remove(&instigator);
            }
        }
    }

    fn has_instigator(&self, instigator: Entity) -> bool {
        self.by_instigator.contains_key(&instigator)
    }

    fn remove_instigator_into(
        &mut self,
        instigator: Entity,
        out: &mut Vec<(Entity, EffectInstanceId)>,
    ) {
        if let Some(entries) = self.by_instigator.remove(&instigator) {
            for (target, instance) in entries {
                self.instigator_of.remove(&(target, instance));
                out.push((target, instance));
            }
        }
    }
}

/// Deferred, instance-specific lifecycle validation and instigator-loss work.
/// Entries identify exact instances so removing and reinserting `ActiveEffects`
/// in the same tick cannot delete a newly created instance.
#[derive(Resource, Default)]
pub(crate) struct PendingEffectCleanup {
    pub(crate) instances: Vec<(Entity, EffectInstanceId)>,
    pub(crate) lost_instigators: Vec<Entity>,
    registry: Option<EffectRegistry>,
}

/// Internal marker placed on instigators that currently own removable effects.
#[derive(Component)]
#[component(on_discard = effect_instigator_discarded)]
struct EffectInstigatorMarker;

fn effect_instigator_discarded(mut world: DeferredWorld, context: HookContext) {
    let instigator = context.entity;
    let tracked = world
        .get_resource::<InstigatorIndex>()
        .is_some_and(|index| index.has_instigator(instigator));
    if tracked && let Some(mut pending) = world.get_resource_mut::<PendingEffectCleanup>() {
        pending.lost_instigators.push(instigator);
    }
}

pub(crate) fn active_effects_added(mut world: DeferredWorld, context: HookContext) {
    let entity = context.entity;
    let instances: SmallVec<[EffectInstanceId; 4]> = world
        .get::<ActiveEffects>(entity)
        .map(|active| active.iter().map(|effect| effect.instance).collect())
        .unwrap_or_default();
    if instances.is_empty() {
        return;
    }
    if let Some(mut pending) = world.get_resource_mut::<PendingEffectCleanup>() {
        pending
            .instances
            .extend(instances.into_iter().map(|instance| (entity, instance)));
    }
}

pub(crate) fn register_instigator(
    world: &mut World,
    target: Entity,
    instance: EffectInstanceId,
    instigator: Option<Entity>,
    track: bool,
) {
    if !track {
        return;
    }
    let Some(instigator) = instigator else {
        return;
    };
    let inserted = world
        .get_resource_mut::<InstigatorIndex>()
        .is_some_and(|mut index| index.insert(instigator, target, instance));
    if inserted
        && world.get_entity(instigator).is_ok()
        && world.get::<EffectInstigatorMarker>(instigator).is_none()
    {
        world.entity_mut(instigator).insert(EffectInstigatorMarker);
    }
}

fn untrack_instigator(world: &mut World, target: Entity, instance: EffectInstanceId) {
    if let Some(mut index) = world.get_resource_mut::<InstigatorIndex>() {
        index.remove(target, instance);
    }
}

pub(crate) fn cleanup_discarded_active_effects(world: &mut DeferredWorld, entity: Entity) {
    let effects = world
        .get_mut::<ActiveEffects>(entity)
        .map(|mut active| active.take_instances())
        .unwrap_or_default();
    if let Some(mut schedule) = world.get_resource_mut::<EffectSchedule>() {
        schedule.remove_entity(entity);
    }
    if !effects.is_empty() {
        if let Some(mut index) = world.get_resource_mut::<InstigatorIndex>() {
            for effect in &effects {
                index.remove(entity, effect.instance);
            }
        }
        for effect in &effects {
            let _ = world.write_message(EffectEvent {
                target: entity,
                effect: effect.definition,
                instance: Some(effect.instance),
                kind: EffectEventKind::Removed(RemovalReason::Cleanup),
            });
        }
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
    if effect.instigator.is_some() {
        untrack_instigator(world, target, instance_id);
    }
    if let Some(mut schedule) = world.get_resource_mut::<EffectSchedule>() {
        schedule.cancel_instance(target, instance_id);
    }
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

pub(crate) fn cleanup_lifecycle(world: &mut World, scratch: &mut EffectScratch) {
    let mark = metrics::mark();
    cleanup_lifecycle_inner(world, scratch);
    metrics::finish(world, mark, |stats| &mut stats.lifecycle_ns);
}

fn target_is_dead(world: &World, target: Entity) -> bool {
    match (
        world.get::<ActorInstance>(target),
        world.get_resource::<ActorRuntime>(),
    ) {
        (Some(actor), Some(runtime)) => actor.is_dead(runtime),
        _ => false,
    }
}

fn lifecycle_removal_reason(
    world: &World,
    target: Entity,
    instance: EffectInstanceId,
    dead: bool,
    registry: &EffectRegistry,
) -> Option<RemovalReason> {
    let effect = world.get::<ActiveEffects>(target)?.get(instance)?;
    let Some(def) = registry.get(effect.definition) else {
        return Some(RemovalReason::Cleanup);
    };
    if dead && def.cleanup.on_death == RemovalPolicy::Remove {
        return Some(RemovalReason::TargetDied);
    }
    if def.cleanup.on_instigator_lost == RemovalPolicy::Remove
        && let Some(instigator) = effect.instigator
        && world.get_entity(instigator).is_err()
    {
        return Some(RemovalReason::InstigatorLost);
    }
    None
}

fn cleanup_lifecycle_inner(world: &mut World, scratch: &mut EffectScratch) {
    let now = current_tick(world);
    let Some(registry) = world.get_resource::<EffectRegistry>().cloned() else {
        return;
    };
    let registry_changed = match world.get_resource_mut::<PendingEffectCleanup>() {
        Some(mut pending) => {
            let changed = pending
                .registry
                .as_ref()
                .is_none_or(|previous| !previous.same_inner(&registry));
            pending.registry = Some(registry.clone());
            scratch.cleanup_validations.append(&mut pending.instances);
            scratch
                .lost_instigators
                .append(&mut pending.lost_instigators);
            changed
        }
        None => false,
    };
    if let Some(mut output) = world.get_resource_mut::<ActorEffects>() {
        output.take_deaths_into(&mut scratch.dead_targets);
    }
    if registry_changed {
        scratch.targets.clear();
        scratch.targets.extend(
            world
                .query_filtered::<Entity, With<ActiveEffects>>()
                .iter(world),
        );
        for target_index in 0..scratch.targets.len() {
            let target = scratch.targets[target_index];
            if let Some(active) = world.get::<ActiveEffects>(target) {
                for effect in active.iter() {
                    scratch.cleanup_validations.push((target, effect.instance));
                }
            }
        }
        scratch.targets.clear();
    }

    scratch.cleanup_validations.sort_unstable();
    scratch.cleanup_validations.dedup();
    scratch.dead_targets.sort_unstable();
    scratch.dead_targets.dedup();
    scratch.lost_instigators.sort_unstable();
    scratch.lost_instigators.dedup();
    scratch.cleanup_candidates.clear();

    for target_index in 0..scratch.dead_targets.len() {
        let target = scratch.dead_targets[target_index];
        if world.get_entity(target).is_err() || !target_is_dead(world, target) {
            continue;
        }
        if let Some(active) = world.get::<ActiveEffects>(target) {
            for effect in active.iter() {
                scratch.cleanup_candidates.push((target, effect.instance));
            }
        }
    }
    for instigator_index in 0..scratch.lost_instigators.len() {
        let instigator = scratch.lost_instigators[instigator_index];
        if world.get_entity(instigator).is_ok() {
            let needs_marker = world
                .get_resource::<InstigatorIndex>()
                .is_some_and(|index| index.has_instigator(instigator))
                && world.get::<EffectInstigatorMarker>(instigator).is_none();
            if needs_marker {
                world.entity_mut(instigator).insert(EffectInstigatorMarker);
            }
            continue;
        }
        if let Some(mut index) = world.get_resource_mut::<InstigatorIndex>() {
            index.remove_instigator_into(instigator, &mut scratch.cleanup_candidates);
        }
    }
    for validation_index in 0..scratch.cleanup_validations.len() {
        let (target, instance) = scratch.cleanup_validations[validation_index];
        if world
            .get::<ActiveEffects>(target)
            .and_then(|active| active.get(instance))
            .is_some()
        {
            scratch.cleanup_candidates.push((target, instance));
        }
    }
    scratch.cleanup_candidates.sort_unstable();
    scratch.cleanup_candidates.dedup();

    let mut scanned_targets = 0u64;
    let mut previous_target = None;
    for &(target, _) in &scratch.cleanup_candidates {
        if previous_target != Some(target) {
            scanned_targets += 1;
            previous_target = Some(target);
        }
    }
    metrics::add_count(
        world,
        |counters| &mut counters.scanned_entities,
        scanned_targets,
    );
    metrics::add_count(
        world,
        |counters| &mut counters.scanned_instances,
        scratch.cleanup_candidates.len() as u64,
    );

    for candidate_index in 0..scratch.cleanup_candidates.len() {
        let (target, instance) = scratch.cleanup_candidates[candidate_index];
        if world.get_entity(target).is_err() {
            continue;
        }
        let dead = target_is_dead(world, target);
        if let Some(reason) = lifecycle_removal_reason(world, target, instance, dead, &registry) {
            remove_instance(world, target, instance, reason, now, true);
        }
    }

    // Externally inserted ActiveEffects (via from_instance) still become
    // indexed once validated, so later instigator loss is incremental too.
    for validation_index in 0..scratch.cleanup_validations.len() {
        let (target, instance) = scratch.cleanup_validations[validation_index];
        let info = world
            .get::<ActiveEffects>(target)
            .and_then(|active| active.get(instance))
            .map(|effect| {
                let track = registry
                    .get(effect.definition)
                    .is_some_and(|def| def.cleanup.on_instigator_lost == RemovalPolicy::Remove);
                (effect.instigator, track)
            });
        if let Some((instigator, track)) = info {
            register_instigator(world, target, instance, instigator, track);
        }
    }
    scratch.cleanup_validations.clear();
    scratch.cleanup_candidates.clear();
    scratch.dead_targets.clear();
    scratch.lost_instigators.clear();
}
