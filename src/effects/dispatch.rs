//! Request collection, deterministic ordering, conflict rejection, and command dispatch.

use bevy::{ecs::message::MessageReader, prelude::*};

use super::metrics;
use super::plugin::PendingEffectRequests;
use super::{
    EffectCommand, EffectError, EffectId, EffectInstanceId, RemovalReason,
    application::apply_effect,
    contribution::flush_deferred_permissions,
    lifecycle::{cleanup_lifecycle, remove_instance},
    scheduler::compact_effect_schedule_if_needed,
};
use crate::{
    ActiveEffects, ActorEffects, EffectEvent, EffectEventKind, EffectRegistry, EffectRequest,
    TagQuery,
};

pub(crate) fn current_tick(world: &World) -> u64 {
    world
        .get_resource::<ActorEffects>()
        .map_or(0, |effects| effects.tick())
}

pub(crate) fn emit(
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

pub(crate) fn collect_effect_requests(
    mut reader: MessageReader<EffectRequest>,
    mut pending: ResMut<PendingEffectRequests>,
) {
    pending.0.extend(reader.read().cloned());
}

pub(crate) fn apply_effects(world: &mut World) {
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

pub(crate) fn execute_command(world: &mut World, request: EffectRequest) {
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

pub(crate) fn dispel(world: &mut World, target: Entity, query: &TagQuery) {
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
