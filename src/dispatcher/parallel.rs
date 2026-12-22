//! Scoped cross-actor execution. The caller owns the Bevy borrows before
//! and after the scope; workers only receive distinct ActorInstance borrows.

use bevy::{
    ecs::{entity::EntityIndexSet, entity_disabling::Disabled, query::Allow},
    prelude::{Entity, Mut, Query},
    tasks::ComputeTaskPool,
};
use bumpalo::Bump;

use crate::{
    ActorEffect, ActorRuntime,
    perf::{self, Sections},
    timers::{DueTimer, TimerQueue},
};

use super::{
    ActorEffects, ActorInstance, Tick,
    dispatch::{run_actor, same_target, take_work},
    inbox::Work,
    reconcile::{BatchOutput, Reconciler, TimerOp, TimerSink},
};

#[derive(Default)]
pub(super) struct ParallelScratch {
    targets: EntityIndexSet,
    workers: Vec<WorkerScratch>,
    jobs: Bump,
}

impl ParallelScratch {
    pub(super) fn try_run(
        &mut self,
        min_actors: usize,
        runtime: &ActorRuntime,
        tick: Tick,
        work: &mut Vec<Work>,
        actors: &mut Query<(Entity, &mut ActorInstance), Allow<Disabled>>,
        output: &mut ActorEffects,
    ) -> bool {
        let min_actors = min_actors.max(2);
        if work.len() < min_actors {
            return false;
        }
        let Some(pool) = ComputeTaskPool::try_get().filter(|pool| pool.thread_num() >= 2) else {
            return false;
        };

        let mark = perf::mark();
        // The inbox was sorted by (target, order). Build a proof of uniqueness
        // for Bevy, and preserve the same target order as the serial path.
        self.targets.clear();
        self.targets.extend(
            work.chunk_by(|left, right| left.target() == right.target())
                .map(|batch| batch[0].target()),
        );
        let targets = self.targets.len();
        if targets < min_actors {
            return false;
        }
        let chunk_size = targets.div_ceil(pool.thread_num());
        let tasks = targets.div_ceil(chunk_size);
        if self.workers.len() < tasks {
            self.workers.resize_with(tasks, WorkerScratch::default);
        }
        let workers = &mut self.workers[..tasks];

        // These ECS borrows cannot be stored across ticks. Retain the arena's
        // backing allocation instead, and lend disjoint slices to the scope.
        self.jobs.reset();
        let timers = &output.timers;
        let mut batches = work.chunk_by_mut(same_target);
        let mut actors = actors.iter_many_unique_mut(&self.targets).peekable();
        let jobs = self.jobs.alloc_slice_fill_with(targets, |_| {
            let batch = batches.next().expect("one batch per distinct target");
            let entity = batch[0].target();
            // The query skips missing components/entities; leave the
            // missing batch in its original slot for timer cleanup.
            let actor = actors
                .next_if(|(found, _)| *found == entity)
                .map(|(_, actor)| actor);
            Job { batch, actor }
        });
        debug_assert!(batches.next().is_none() && actors.next().is_none());
        output.sections.add_query(mark);
        pool.scope(|scope| {
            for (worker, jobs) in workers.iter_mut().zip(jobs.chunks_mut(chunk_size)) {
                scope.spawn(async move {
                    for job in jobs {
                        worker.run(runtime, tick, timers, job.batch, job.actor.take());
                    }
                });
            }
        });
        work.clear();

        // Chunk order is target order, regardless of completion order. Flush
        // even successful ops preceding a later actor fault so schedule ties
        // receive the same generations as in single-threaded execution.
        for worker in workers {
            for (entity, edit) in worker.timer_edits.drain(..) {
                match edit {
                    TimerEdit::Apply(op) => output.timers.apply(entity, op),
                    TimerEdit::CancelAll => output.timers.cancel_all(entity),
                    TimerEdit::Consume(timer) => {
                        let current = output.timers.consume(&timer);
                        debug_assert!(current, "worker consumed a stale host timer");
                    }
                }
            }
            output.effects.append(&mut worker.effects);
            output.diagnostics.append(&mut worker.diagnostics);
            output.deaths.append(&mut worker.deaths);
            output.sections.add(&worker.reconciler.perf);
            worker.reconciler.perf = Sections::default();
        }
        output.parallel_tasks = tasks;
        true
    }
}

struct Job<'work, 'world> {
    batch: &'work mut [Work],
    actor: Option<Mut<'world, ActorInstance>>,
}

// Resetting the arena does not run destructors, including after a panic.
const _: () = assert!(!std::mem::needs_drop::<Job<'static, 'static>>());

#[derive(Default)]
struct WorkerScratch {
    reconciler: Reconciler,
    timer_edits: Vec<(Entity, TimerEdit)>,
    effects: Vec<(Entity, ActorEffect)>,
    diagnostics: Vec<(Entity, String)>,
    deaths: Vec<Entity>,
}

impl WorkerScratch {
    fn run(
        &mut self,
        runtime: &ActorRuntime,
        tick: Tick,
        timers: &TimerQueue,
        batch: &mut [Work],
        actor: Option<Mut<ActorInstance>>,
    ) {
        let entity = batch[0].target();
        let first = self.timer_edits.len();
        let mut journal = TimerJournal {
            host: timers,
            edits: &mut self.timer_edits,
            first,
        };
        let mut output = BatchOutput {
            timers: &mut journal,
            effects: &mut self.effects,
            diagnostics: &mut self.diagnostics,
            deaths: &mut self.deaths,
        };
        run_actor(
            entity,
            take_work(batch),
            Some(runtime),
            actor,
            tick,
            &mut self.reconciler,
            &mut output,
        );
    }
}

enum TimerEdit {
    Apply(TimerOp),
    CancelAll,
    Consume(DueTimer),
}

struct TimerJournal<'a> {
    host: &'a TimerQueue,
    edits: &'a mut Vec<(Entity, TimerEdit)>,
    first: usize,
}

impl TimerSink for TimerJournal<'_> {
    fn consume(&mut self, timer: &DueTimer) -> bool {
        // Check the original generation at dispatch (not just extraction).
        // Then check earlier edits for THIS actor. New schedules cannot fire
        // this tick and invalidate any old due handle for the same key.
        if !self.host.is_current(timer)
            || self.edits[self.first..]
                .iter()
                .rev()
                .any(|(_, edit)| match edit {
                    TimerEdit::Apply(TimerOp::Schedule(key, _) | TimerOp::Cancel(key)) => {
                        *key == timer.key
                    }
                    TimerEdit::CancelAll => true,
                    TimerEdit::Consume(earlier) => earlier.key == timer.key,
                })
        {
            return false;
        }
        self.edits
            .push((timer.entity, TimerEdit::Consume(timer.clone())));
        true
    }

    fn apply(&mut self, entity: Entity, op: TimerOp) {
        self.edits.push((entity, TimerEdit::Apply(op)));
    }

    fn cancel_all(&mut self, entity: Entity) {
        self.edits.push((entity, TimerEdit::CancelAll));
    }
}
