//! Request collection, deterministic ordering, conflict rejection, and command dispatch.

use bevy::prelude::*;

use super::metrics;
use super::{
    EffectCommand, EffectError, EffectId, EffectInstanceId, EffectOwnership, RemovalReason,
    application::apply_effect,
    contribution::flush_deferred_permissions,
    lifecycle::{cleanup_lifecycle, remove_instance},
    scheduler::compact_effect_schedule_if_needed,
    scratch::EffectScratch,
};
use crate::{
    ActiveEffects, ActorEffects, EffectEvent, EffectEventKind, EffectReceipt, EffectReceiptOutcome,
    EffectRegistry, EffectRequest, TagQuery,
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

pub(crate) fn emit_receipt(
    world: &mut World,
    target: Entity,
    order: crate::ActorOrder,
    effect: Option<EffectId>,
    instance: Option<EffectInstanceId>,
    outcome: EffectReceiptOutcome,
) {
    let tick = current_tick(world);
    let _ = world.write_message(EffectReceipt {
        target,
        order,
        tick,
        effect,
        instance,
        outcome,
    });
}

fn command_identity(
    world: &World,
    request: &EffectRequest,
) -> (Option<EffectId>, Option<EffectInstanceId>) {
    match &request.command {
        EffectCommand::Apply { effect, .. } => (Some(*effect), None),
        EffectCommand::Remove { instance } => {
            let effect = world
                .get::<ActiveEffects>(request.target)
                .and_then(|active| active.get(*instance))
                .map(|effect| effect.definition);
            (effect, Some(*instance))
        }
        EffectCommand::Dispel { .. } | EffectCommand::Clear => (None, None),
    }
}

pub(crate) fn collect_effect_requests(
    messages: Res<Messages<EffectRequest>>,
    mut scratch: ResMut<EffectScratch>,
) {
    let scratch = &mut *scratch;
    scratch
        .requests
        .extend(scratch.request_cursor.read(&messages).cloned());
}

pub(crate) fn apply_effects(world: &mut World) {
    {
        let mut scratch = std::mem::take(&mut *world.resource_mut::<EffectScratch>());
        let mut requests = std::mem::take(&mut scratch.requests);
        let sort_mark = metrics::mark();
        requests.sort_unstable_by_key(|request| (request.target, request.order));
        metrics::finish(world, sort_mark, |stats| &mut stats.request_sort_ns);
        let permission_mark = metrics::mark();
        flush_deferred_permissions(world);
        metrics::finish(world, permission_mark, |stats| &mut stats.permission_ns);
        {
            let mut requests_iter = requests.drain(..).peekable();
            while let Some(first) = requests_iter.next() {
                let target = first.target;
                let order = first.order;
                if requests_iter
                    .peek()
                    .is_some_and(|next| next.target == target && next.order == order)
                {
                    let mut group = vec![first];
                    while requests_iter
                        .peek()
                        .is_some_and(|next| next.target == target && next.order == order)
                    {
                        group.push(requests_iter.next().expect("peeked request exists"));
                    }
                    let mut rejected_effects = Vec::new();
                    for request in &group {
                        let (effect, instance) = command_identity(world, request);
                        if let EffectCommand::Apply { effect, instigator } = &request.command {
                            rejected_effects.push((*effect, *instigator));
                        }
                        emit_receipt(
                            world,
                            target,
                            order,
                            effect,
                            instance,
                            EffectReceiptOutcome::Rejected(EffectError::DuplicateOrder),
                        );
                    }
                    rejected_effects.sort();
                    for (effect, _instigator) in rejected_effects {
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
                    execute_command(world, first, &mut scratch);
                }
            }
        }
        requests.clear();
        scratch.requests = requests;
        cleanup_lifecycle(world, &mut scratch);
        *world.resource_mut::<EffectScratch>() = scratch;
    }
    compact_effect_schedule_if_needed(world);
}

pub(crate) fn execute_command(
    world: &mut World,
    request: EffectRequest,
    scratch: &mut EffectScratch,
) {
    let target = request.target;
    match request.command {
        EffectCommand::Apply { effect, instigator } => {
            let application_mark = metrics::mark();
            let result = apply_effect(world, target, effect, instigator);
            metrics::finish(world, application_mark, |stats| &mut stats.application_ns);
            match result {
                Ok(applied) => emit_receipt(
                    world,
                    target,
                    request.order,
                    Some(effect),
                    applied.instance,
                    EffectReceiptOutcome::Applied {
                        change: applied.change,
                    },
                ),
                Err(error) => {
                    emit(
                        world,
                        target,
                        effect,
                        None,
                        EffectEventKind::Rejected(error.clone()),
                    );
                    emit_receipt(
                        world,
                        target,
                        request.order,
                        Some(effect),
                        None,
                        EffectReceiptOutcome::Rejected(error),
                    );
                    metrics::count(world, |counters| &mut counters.rejected);
                }
            }
        }
        EffectCommand::Remove { instance } => {
            let now = current_tick(world);
            let effect = world
                .get::<ActiveEffects>(target)
                .and_then(|active| active.get(instance))
                .map(|effect| effect.definition);
            let removed =
                remove_instance(world, target, instance, RemovalReason::Removed, now, false);
            emit_receipt(
                world,
                target,
                request.order,
                effect,
                Some(instance),
                EffectReceiptOutcome::Removed { removed },
            );
        }
        EffectCommand::Dispel { query } => {
            let removed = dispel(world, target, &query, scratch);
            emit_receipt(
                world,
                target,
                request.order,
                None,
                None,
                EffectReceiptOutcome::Dispelled { removed },
            );
        }
        EffectCommand::Clear => {
            let now = current_tick(world);
            let registry = world.get_resource::<EffectRegistry>().cloned();
            scratch.removals.clear();
            if let Some(active) = world.get::<ActiveEffects>(target) {
                scratch.removals.extend(
                    active
                        .iter()
                        .filter(|effect| {
                            !registry.as_ref().is_some_and(|registry| {
                                registry
                                    .get(effect.definition)
                                    .is_some_and(|def| def.ownership == EffectOwnership::Protected)
                            })
                        })
                        .map(|effect| effect.instance),
                );
            }
            let mut removed = 0u32;
            for index in 0..scratch.removals.len() {
                let instance = scratch.removals[index];
                if remove_instance(world, target, instance, RemovalReason::Cleared, now, false) {
                    removed += 1;
                }
            }
            scratch.removals.clear();
            emit_receipt(
                world,
                target,
                request.order,
                None,
                None,
                EffectReceiptOutcome::Cleared { removed },
            );
        }
    }
}

pub(crate) fn dispel(
    world: &mut World,
    target: Entity,
    query: &TagQuery,
    scratch: &mut EffectScratch,
) -> u32 {
    if query.is_empty() {
        return 0;
    }
    let now = current_tick(world);
    let Some(registry) = world.get_resource::<EffectRegistry>().cloned() else {
        return 0;
    };
    let tags = registry.tags();
    scratch.removals.clear();
    if let Some(active) = world.get::<ActiveEffects>(target) {
        scratch.removals.extend(
            active
                .iter()
                .filter(|effect| {
                    registry.get(effect.definition).is_some_and(|def| {
                        def.ownership != EffectOwnership::Protected
                            && def.effect_tags.iter().any(|tag| {
                                query.contains(*tag)
                                    || tags
                                        .ancestors(*tag)
                                        .iter()
                                        .any(|parent| query.contains(*parent))
                            })
                    })
                })
                .map(|effect| effect.instance),
        );
    }
    let mut removed = 0u32;
    for index in 0..scratch.removals.len() {
        let instance = scratch.removals[index];
        if remove_instance(world, target, instance, RemovalReason::Dispel, now, false) {
            removed += 1;
        }
    }
    scratch.removals.clear();
    removed
}
