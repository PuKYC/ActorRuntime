//! Serial dispatch loop and per-actor statechart stepping.

use crate::{
    ActorEvent, ActorRuntime,
    adapter::KernelEvent,
    perf::{self, Sections},
};
use bevy::{
    ecs::{entity_disabling::Disabled, query::Allow},
    prelude::*,
};

use super::{
    ActorDispatchMode, ActorEffects, ActorInstance, RuntimeSettings, Tick,
    inbox::{CapabilityUpdate, Inbox, Order, Work},
    lifecycle::RUNTIME_DISCARDED,
    reconcile::{BatchOutput, Reconciler, Stabilizer, TimerSink},
};

#[derive(Default)]
pub(super) struct DispatchScratch {
    serial: Reconciler,
    #[cfg(all(feature = "parallel-dispatch", not(target_arch = "wasm32")))]
    parallel: super::parallel::ParallelScratch,
}

pub(super) fn dispatch(
    runtime: Option<Res<ActorRuntime>>,
    (settings, fixed, mode): (
        Res<RuntimeSettings>,
        Option<Res<Time<Fixed>>>,
        Res<ActorDispatchMode>,
    ),
    mut inbox: ResMut<Inbox>,
    mut output: ResMut<ActorEffects>,
    mut actors: Query<(Entity, &mut ActorInstance), Allow<Disabled>>,
    mut scratch: Local<DispatchScratch>,
) {
    let tick = Tick::new(output.tick, fixed.as_deref(), &settings);
    let runtime = runtime.as_deref();
    let output = &mut *output;

    #[cfg(all(feature = "parallel-dispatch", not(target_arch = "wasm32")))]
    if let (Some(runtime), ActorDispatchMode::Parallel { min_actors }) = (runtime, *mode)
        && scratch.parallel.try_run(
            min_actors,
            runtime,
            tick,
            &mut inbox.work,
            &mut actors,
            output,
        )
    {
        return;
    }
    #[cfg(not(all(feature = "parallel-dispatch", not(target_arch = "wasm32"))))]
    let _ = mode;

    let ActorEffects {
        timers,
        effects,
        diagnostics,
        deaths,
        sections: published,
        ..
    } = &mut *output;
    let mut output = BatchOutput {
        timers,
        effects,
        diagnostics,
        deaths,
    };
    let mut sections = Sections::default();
    // Walk the sorted slice directly: the same batch shape the parallel path
    // uses, without a chained iterator per actor.
    let work = &mut inbox.work;
    for batch in work.chunk_by_mut(same_target) {
        let entity = batch[0].target();
        let mark = perf::mark();
        let actor = actors.get_mut(entity).ok().map(|(_, actor)| actor);
        sections.add_query(mark);
        run_actor(
            entity,
            take_work(batch),
            runtime,
            actor,
            tick,
            &mut scratch.serial,
            &mut output,
        );
    }
    inbox.work.clear();
    sections.add(&scratch.serial.perf);
    scratch.serial.perf = Sections::default();
    published.add(&sections);
}

pub(super) fn same_target(left: &Work, right: &Work) -> bool {
    left.target() == right.target()
}

/// Moves each batch item out, leaving the sentinel behind. Both dispatch paths
/// borrow batches as slices; the inbox is cleared after the tick.
pub(super) fn take_work(batch: &mut [Work]) -> impl Iterator<Item = Work> + '_ {
    batch
        .iter_mut()
        .map(|item| std::mem::replace(item, Work::Taken))
}

pub(super) fn run_actor(
    entity: Entity,
    work: impl Iterator<Item = Work>,
    runtime: Option<&ActorRuntime>,
    actor: Option<Mut<ActorInstance>>,
    tick: Tick,
    scratch: &mut Reconciler,
    output: &mut BatchOutput<impl TimerSink>,
) {
    let Some(mut actor) = actor else {
        // A timer may have been extracted before its actor was removed.
        output.timers.cancel_all(entity);
        return;
    };
    if actor.snapshot.is_none() {
        return;
    }

    let output_start = output.effects.len();
    let result = match runtime {
        Some(runtime) if actor.belongs_to(runtime) => {
            dispatch_actor(entity, work, runtime, &mut actor, tick, scratch, output)
        }
        Some(_) | None => Err(RUNTIME_DISCARDED.into()),
    };
    if let Err(fault) = result {
        // Earlier effects for this actor in the tick have not been observed.
        output.effects.truncate(output_start);
        output.timers.cancel_all(entity);
        output.diagnostics.push((entity, fault.clone()));
        actor.isolate(fault);
        scratch.discard();
    }
    // Grants are valid only for the dispatch tick that created them. Anything
    // not consumed is dropped before the next tick can reuse the order key.
    #[cfg(feature = "ability-gameplay")]
    actor.clear_ability_activations();
}

fn dispatch_actor(
    entity: Entity,
    work: impl Iterator<Item = Work>,
    runtime: &ActorRuntime,
    actor: &mut ActorInstance,
    tick: Tick,
    scratch: &mut Reconciler,
    output: &mut BatchOutput<impl TimerSink>,
) -> Result<(), String> {
    let base = runtime
        .base(actor.archetype)
        .ok_or("actor's archetype is missing from the runtime")?;
    #[cfg(feature = "ability-gameplay")]
    let ActorInstance {
        snapshot,
        activation_grants,
        denied_ability_activations,
        ..
    } = actor;
    #[cfg(not(feature = "ability-gameplay"))]
    let ActorInstance { snapshot, .. } = actor;
    #[cfg(feature = "ability-gameplay")]
    denied_ability_activations.retain(|entry| entry.2 == tick.now);
    let snapshot = snapshot.as_mut().expect("only live actors are dispatched");
    let mut work = work.peekable();
    let mut used = 0;
    let mut dirty = false;

    while let Some(item) = work.next_if(|item| !matches!(item, Work::Actor(_) | Work::Timer(..))) {
        match item {
            Work::Initial(_, _, effect) => output.effects.push((entity, effect)),
            Work::Capability(msg) => {
                if skip_duplicate(
                    Order::Capability(msg.order),
                    &mut work,
                    entity,
                    output.diagnostics,
                ) {
                    continue;
                }
                charge_event(&mut used, tick)?;
                match msg.update {
                    CapabilityUpdate::Set(token, source) => {
                        match runtime.validate_source(&source) {
                            Ok(()) => {
                                if let Some(existing) = actor.sources.get_mut(&token) {
                                    if *existing != source {
                                        *existing = source;
                                        dirty = true;
                                    }
                                } else {
                                    actor.sources.insert(token, source);
                                    dirty = true;
                                }
                            }
                            Err(error) => output
                                .diagnostics
                                .push((entity, format!("invalid permission source: {error}"))),
                        }
                    }
                    CapabilityUpdate::Remove(token) => {
                        dirty |= actor.sources.remove(&token).is_some()
                    }
                }
            }
            _ => unreachable!("only initial effects and capability updates in this phase"),
        }
    }

    let stable = Stabilizer {
        runtime,
        base,
        sources: &actor.sources,
        tick,
    };
    let modifiers = &mut actor.modifiers;
    if dirty {
        let mark = perf::mark();
        let before = snapshot.context().intents;
        stable.reconcile(snapshot, modifiers, true, scratch)?;
        scratch.perf.add_kernel(mark);
        let mark = perf::mark();
        scratch.commit_snapshot(entity, before, snapshot, runtime, output);
        scratch.perf.add_commit(mark);
    }

    while let Some(item) = work.next() {
        let mark = perf::mark();
        let before = snapshot.context().intents;
        let config_changed = match item {
            Work::Actor(msg) => {
                let order = Order::Actor(msg.order);
                if work.peek().is_some_and(|next| next.order() == order) {
                    #[cfg(feature = "ability-gameplay")]
                    record_duplicate_denial(
                        denied_ability_activations,
                        runtime,
                        tick,
                        &Work::Actor(msg),
                    );
                    while let Some(next) = work.next_if(|next| next.order() == order) {
                        #[cfg(feature = "ability-gameplay")]
                        record_duplicate_denial(denied_ability_activations, runtime, tick, &next);
                        #[cfg(not(feature = "ability-gameplay"))]
                        let _ = next;
                    }
                    output.diagnostics.push((
                        entity,
                        format!("duplicate actor message order {order:?}; all messages with this key ignored"),
                    ));
                    continue;
                }
                charge_event(&mut used, tick)?;
                #[cfg(feature = "ability-gameplay")]
                if let ActorEvent::RequestAbility(ability) = msg.event
                    && runtime.ability_requires_gameplay_activation(ability)
                    && !super::lifecycle::consume_ability_activation(
                        activation_grants,
                        msg.order,
                        ability,
                        tick.now,
                        snapshot.context().intents.action,
                    )
                {
                    // Unauthorized or stale activation: consume the work item
                    // without touching the state machine.
                    scratch.perf.add_kernel(mark);
                    continue;
                }
                let event = match msg.event {
                    ActorEvent::CancelAbility => match snapshot.context().intents.action {
                        Some(action) => KernelEvent::AbilityFinish(action.instance),
                        None => KernelEvent::CancelAbility,
                    },
                    event => event.into(),
                };
                scratch.step(snapshot, event, &stable, false)?
            }
            Work::Timer(_, timer) => {
                // The due batch is not authoritative. An earlier permission
                // change or timer may have canceled/replaced this very key.
                let consume_mark = perf::mark();
                let current = output.timers.consume(&timer);
                scratch.perf.add_timer_consume(consume_mark);
                if !current {
                    scratch.perf.add_kernel(mark);
                    continue;
                }
                charge_event(&mut used, tick)?;
                let config_mark = perf::mark();
                scratch.prior_config.clone_from(snapshot.config());
                let step_mark = scratch.perf.add_config(config_mark);
                let outcome = runtime
                    .machine
                    .fire(snapshot, &timer.key, &mut scratch.kernel);
                let capture_mark = scratch.perf.add_step(step_mark);
                scratch.finish_step(snapshot, outcome, tick, false, capture_mark)?
            }
            _ => unreachable!("only timers and ordinary messages in this phase"),
        };
        let after_action = snapshot.context().intents.action;
        let ability_changed =
            before.action.map(|action| action.ability) != after_action.map(|action| action.ability);
        if config_changed || ability_changed || runtime.dead(snapshot) {
            // A new active state can need fallback even when it contributes
            // nothing. Check legality, but keep the cached view in that case.
            let dirty = ability_changed
                || (config_changed && stable.contributions_changed(snapshot, scratch));
            stable.reconcile(snapshot, modifiers, dirty, scratch)?;
        }
        scratch.perf.add_kernel(mark);
        let mark = perf::mark();
        scratch.commit_snapshot(entity, before, snapshot, runtime, output);
        scratch.perf.add_commit(mark);
    }
    Ok(())
}

#[cfg(feature = "ability-gameplay")]
fn record_duplicate_denial(
    denials: &mut Vec<(crate::ActorOrder, crate::AbilityId, u64)>,
    runtime: &ActorRuntime,
    tick: Tick,
    work: &Work,
) {
    let Work::Actor(msg) = work else {
        return;
    };
    if let ActorEvent::RequestAbility(ability) = msg.event
        && runtime.ability_requires_gameplay_activation(ability)
    {
        denials.push((msg.order, ability, tick.now));
    }
}

fn skip_duplicate(
    order: Order,
    work: &mut std::iter::Peekable<impl Iterator<Item = Work>>,
    entity: Entity,
    diagnostics: &mut Vec<(Entity, String)>,
) -> bool {
    if work.next_if(|next| next.order() == order).is_none() {
        return false;
    }
    while work.next_if(|next| next.order() == order).is_some() {}
    diagnostics.push((
        entity,
        format!("duplicate actor message order {order:?}; all messages with this key ignored"),
    ));
    true
}

fn charge_event(used: &mut usize, tick: Tick) -> Result<(), String> {
    if *used == tick.max_events_per_entity {
        return Err("per-actor event limit exceeded".into());
    }
    *used += 1;
    Ok(())
}
