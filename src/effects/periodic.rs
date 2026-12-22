//! Periodic effect execution, deadline handling, and failure policy.

use bevy::prelude::*;

use super::dispatch::emit;
use super::lifecycle::remove_instance;
use super::metrics;
use super::scheduler::push_deadline;
use super::validation::commit_executions;
use super::{
    ActiveEffects, DeadlineKind, EffectDeadline, EffectId, EffectInstanceId, EffectRegistry,
    PeriodFailurePolicy, RemovalReason,
};
use crate::EffectEventKind;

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

pub(crate) fn handle_deadline(world: &mut World, deadline: EffectDeadline, now: u64) {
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
