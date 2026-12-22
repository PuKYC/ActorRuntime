//! Permission stabilization, kernel effect capture, and transactional commit.

use std::{collections::BTreeMap, time::Duration};

use bevy::prelude::Entity;
use plusthree::{Effect, Effects, Outcome, Snapshot, Status, TimerKey, ir::StateSet};

use crate::{
    ActorEffect, ActorRuntime, MovementModifiers, PermissionSource, SourceToken,
    adapter::{Kernel, KernelEvent},
    model::Intents,
    perf::{self, Sections},
    permissions::PermissionScratch,
    timers::{DueTimer, TimerQueue},
};

use super::Tick;

pub(super) struct BatchOutput<'a, T> {
    pub(super) timers: &'a mut T,
    pub(super) effects: &'a mut Vec<(Entity, ActorEffect)>,
    pub(super) diagnostics: &'a mut Vec<(Entity, String)>,
    pub(super) deaths: &'a mut Vec<Entity>,
}

pub(super) struct Stabilizer<'a> {
    pub(super) runtime: &'a ActorRuntime,
    pub(super) base: &'a PermissionSource,
    pub(super) sources: &'a BTreeMap<SourceToken, PermissionSource>,
    pub(super) tick: Tick,
}

impl Stabilizer<'_> {
    #[inline]
    pub(super) fn contributions_changed(
        &self,
        snapshot: &Snapshot<Kernel>,
        scratch: &mut Reconciler,
    ) -> bool {
        let mark = perf::mark();
        let changed = self
            .runtime
            .contributions_changed(&scratch.prior_config, snapshot.config());
        scratch.perf.add_permissions(mark);
        changed
    }

    #[inline]
    fn needs_fallback(&self, snapshot: &Snapshot<Kernel>, scratch: &mut Reconciler) -> bool {
        let mark = perf::mark();
        let needed = self.runtime.needs_fallback(snapshot);
        scratch.perf.add_fallback(mark);
        needed
    }

    pub(super) fn reconcile(
        &self,
        snapshot: &mut Snapshot<Kernel>,
        modifiers: &mut MovementModifiers,
        mut dirty: bool,
        scratch: &mut Reconciler,
    ) -> Result<(), String> {
        let mut rounds = 0;
        loop {
            let clear = self.runtime.dead(snapshot)
                && (!snapshot.timers().is_empty()
                    || snapshot.context().intents != Intents::default());
            let patch = if dirty {
                // Active contributions are implicit (entity, state) sources.
                // Each active state contributes once and only while active.
                let mark = perf::mark();
                let action = snapshot.context().intents.action;
                let (view, movement) = self.runtime.derive_permissions(
                    self.base,
                    self.sources,
                    Some(snapshot.config()),
                    action,
                    &mut scratch.permissions,
                );
                *modifiers = movement;
                let patch = (view != &snapshot.context().permissions).then(|| view.clone());
                scratch.perf.add_permissions(mark);
                patch
            } else {
                None
            };

            if !clear && patch.is_none() && !self.needs_fallback(snapshot, scratch) {
                return Ok(());
            }
            if rounds == self.tick.max_coordination_rounds {
                return Err("permission coordination round limit exceeded".into());
            }
            rounds += 1;

            if clear {
                // Built-in timers are canceled by kernel exits; the public
                // writer only creates named raises, which need explicit cleanup.
                let names = snapshot
                    .timers()
                    .iter()
                    .map(|timer| match &timer.key {
                        TimerKey::Id(name) => Ok(name.clone()),
                        _ => Err("unaddressable timer survived actor death".to_owned()),
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                if scratch.step(snapshot, KernelEvent::ClearTimers(names), self, true)? {
                    dirty = true;
                    continue;
                }
            }

            if let Some(view) = patch
                && scratch.step(snapshot, KernelEvent::Patch(view), self, true)?
            {
                // An eventless transition ran with the patched permissions.
                // Settle any changed contributions before evaluating revocations.
                dirty = self.contributions_changed(snapshot, scratch);
                continue;
            }
            // A separate event is essential: guards see the permissions from
            // before their microstep, not the action's pending Context patch.
            dirty = self.needs_fallback(snapshot, scratch)
                && scratch.step(snapshot, KernelEvent::Fallback, self, true)?
                && self.contributions_changed(snapshot, scratch);
        }
    }
}

#[derive(Default)]
pub(super) struct Reconciler {
    pub(super) kernel: Effects<Kernel>,
    pub(super) prior_config: StateSet,
    pub(super) permissions: PermissionScratch,
    timers: Vec<TimerOp>,
    signals: Vec<ActorEffect>,
    pub(super) perf: Sections,
}

pub(super) enum TimerOp {
    Schedule(TimerKey, u64),
    Cancel(TimerKey),
}

pub(super) trait TimerSink {
    fn consume(&mut self, timer: &DueTimer) -> bool;
    fn apply(&mut self, entity: Entity, op: TimerOp);
    fn cancel_all(&mut self, entity: Entity);
}

impl TimerSink for TimerQueue {
    fn consume(&mut self, timer: &DueTimer) -> bool {
        TimerQueue::consume(self, timer)
    }

    fn apply(&mut self, entity: Entity, op: TimerOp) {
        match op {
            TimerOp::Schedule(key, due) => self.schedule(entity, key, due),
            TimerOp::Cancel(key) => self.cancel(entity, &key),
        }
    }

    fn cancel_all(&mut self, entity: Entity) {
        self.cancel_entity(entity);
    }
}

impl Reconciler {
    pub(super) fn step(
        &mut self,
        snapshot: &mut Snapshot<Kernel>,
        event: KernelEvent,
        stable: &Stabilizer<'_>,
        required: bool,
    ) -> Result<bool, String> {
        let config_mark = perf::mark();
        self.prior_config.clone_from(snapshot.config());
        let step_mark = self.perf.add_config(config_mark);
        let outcome = stable
            .runtime
            .machine
            .step(snapshot, event, &mut self.kernel);
        let capture_mark = self.perf.add_step(step_mark);
        self.finish_step(snapshot, outcome, stable.tick, required, capture_mark)
    }

    #[inline]
    pub(super) fn finish_step(
        &mut self,
        snapshot: &Snapshot<Kernel>,
        outcome: Outcome,
        tick: Tick,
        required: bool,
        capture_mark: perf::Mark,
    ) -> Result<bool, String> {
        self.capture(snapshot, Some(outcome), tick.now, tick.step)?;
        let config_mark = self.perf.add_capture(capture_mark);
        if required && outcome != Outcome::Handled {
            return Err("actor coordination event was not handled".into());
        }
        let changed = self.prior_config != *snapshot.config();
        self.perf.add_config(config_mark);
        Ok(changed)
    }

    pub(super) fn capture(
        &mut self,
        snapshot: &Snapshot<Kernel>,
        outcome: Option<Outcome>,
        now: u64,
        step: Duration,
    ) -> Result<(), String> {
        if snapshot.status() != Status::Active || outcome == Some(Outcome::Errored) {
            self.kernel.drain();
            return Err(snapshot.error().map_or_else(
                || format!("actor kernel is {:?}", snapshot.status()),
                |error| format!("actor kernel error: {error}"),
            ));
        }
        // Each kernel call clears its own effect list. Drain it now into a
        // transaction-local staging area; commit only after permissions settle.
        for effect in self.kernel.drain() {
            match effect {
                Effect::Action(effect) => record_effect(&mut self.signals, effect),
                Effect::Schedule(timer) => {
                    let due = deadline(now, step, timer.delay).ok_or("timer deadline overflow")?;
                    self.timers.push(TimerOp::Schedule(timer.key, due));
                }
                Effect::Cancel(key) => self.timers.push(TimerOp::Cancel(key)),
                _ => return Err("unsupported actor kernel effect".into()),
            }
        }
        Ok(())
    }

    pub(super) fn commit_snapshot(
        &mut self,
        entity: Entity,
        before: Intents,
        snapshot: &Snapshot<Kernel>,
        runtime: &ActorRuntime,
        output: &mut BatchOutput<impl TimerSink>,
    ) {
        self.commit(
            entity,
            before,
            snapshot.context().intents,
            runtime.dead(snapshot),
            output.timers,
            output.effects,
            output.deaths,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn commit(
        &mut self,
        entity: Entity,
        before: Intents,
        after: Intents,
        dead: bool,
        timers: &mut impl TimerSink,
        output: &mut Vec<(Entity, ActorEffect)>,
        deaths: &mut Vec<Entity>,
    ) {
        if dead {
            self.timers.clear();
            timers.cancel_all(entity);
            deaths.push(entity);
        } else {
            for op in self.timers.drain(..) {
                timers.apply(entity, op);
            }
        }
        if before.movement != after.movement {
            output.push((entity, ActorEffect::Movement(after.movement)));
        }
        output.extend(self.signals.drain(..).map(|effect| (entity, effect)));
    }

    pub(super) fn discard(&mut self) {
        self.kernel.drain();
        self.timers.clear();
        self.signals.clear();
    }
}

/// Exit and transition callbacks can both observe the same ending action
/// during one microstep. Lifecycle notifications are idempotent per instance:
/// one start, one execution, one stop, and no repeated phase entry.
fn record_effect(signals: &mut Vec<ActorEffect>, effect: ActorEffect) {
    let duplicate = match effect {
        ActorEffect::ActionStarted(action) => signals.iter().any(|existing| {
            matches!(
                existing,
                ActorEffect::ActionStarted(seen) if seen.instance == action.instance
            )
        }),
        ActorEffect::ActionExecuted(action) => signals.iter().any(|existing| {
            matches!(
                existing,
                ActorEffect::ActionExecuted(seen) if seen.instance == action.instance
            )
        }),
        ActorEffect::ActionStopped(action) => signals.iter().any(|existing| {
            matches!(
                existing,
                ActorEffect::ActionStopped(seen) if seen.instance == action.instance
            )
        }),
        ActorEffect::ActionPhaseChanged(action) => signals.iter().any(|existing| {
            matches!(
                existing,
                ActorEffect::ActionPhaseChanged(seen)
                    if seen.instance == action.instance && seen.phase == action.phase
            )
        }),
        ActorEffect::Movement(_) | ActorEffect::Signal(_) => false,
    };
    if !duplicate {
        signals.push(effect);
    }
}

pub(super) fn deadline(now: u64, step: Duration, delay: Duration) -> Option<u64> {
    let ticks = delay.as_nanos().div_ceil(step.as_nanos()).max(1);
    now.checked_add(u64::try_from(ticks).ok()?)
}
