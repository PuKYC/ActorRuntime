//! Fixed-tick Bevy integration. One dispatcher drives all actor snapshots.

#[cfg(all(feature = "parallel-dispatch", not(target_arch = "wasm32")))]
mod parallel;

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use bevy::{
    ecs::{
        entity::EntityHashSet, entity_disabling::Disabled, lifecycle::HookContext,
        message::MessageCursor, query::Allow, world::DeferredWorld,
    },
    prelude::*,
};
use plusthree::{Effect, Effects, Outcome, Snapshot, Status, TimerKey, ir::StateSet};
use thiserror::Error;

use crate::{
    ActionIntent, ActorEffect, ActorEvent, ActorRuntime, ArchetypeId, CapabilityId, MovementIntent,
    MovementModifiers, PermissionSource, SourceToken, StateKey,
    adapter::{Kernel, KernelEvent},
    graph::StateIds,
    model::Intents,
    perf::{self, Sections},
    permissions::PermissionScratch,
    timers::{DueTimer, TimerQueue},
};

const DEFAULT_TIMESTEP: Duration = Duration::from_micros(15_625);
const RUNTIME_DISCARDED: &str = "ActorRuntime was removed or replaced";
const ACTOR_DETACHED: &str = "ActorInstance was detached";

/// The producer's deterministic ordering key. A producer must use a unique
/// sequence per target and message kind within the next dispatch batch.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct ActorOrder {
    pub producer: u32,
    pub sequence: u64,
}

#[derive(Message, Clone, Copy, Debug)]
pub struct ActorMessage {
    pub target: Entity,
    pub order: ActorOrder,
    pub event: ActorEvent,
}

#[derive(Clone, Debug)]
pub enum CapabilityUpdate {
    Set(SourceToken, PermissionSource),
    Remove(SourceToken),
}

#[derive(Message, Clone, Debug)]
pub struct CapabilityMessage {
    pub target: Entity,
    pub order: ActorOrder,
    pub update: CapabilityUpdate,
}

/// Producer systems go in Collect. ApplyEffects and Simulate can read the
/// resulting intents; messages written there are delivered on the next tick.
#[derive(SystemSet, Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ActorSet {
    Collect,
    UpdateCapabilities,
    Dispatch,
    ApplyEffects,
    Simulate,
}

#[derive(Resource, Clone, Copy, Debug)]
pub struct RuntimeSettings {
    /// Maximum permission patch/fallback rounds per external macrostep.
    pub max_coordination_rounds: usize,
    /// Maximum accepted messages and live timer firings per actor per tick.
    /// Exceeding the limit isolates the actor instead of silently dropping work.
    pub max_events_per_entity: usize,
    /// Used when Bevy has no Time<Fixed> resource. Zero uses the default.
    /// Timer delays are rounded up to at least one tick at scheduling time.
    pub fixed_timestep: Duration,
}

impl Default for RuntimeSettings {
    fn default() -> Self {
        Self {
            max_coordination_rounds: 8,
            max_events_per_entity: 256,
            fixed_timestep: DEFAULT_TIMESTEP,
        }
    }
}

fn timestep(fixed: Option<&Time<Fixed>>, settings: &RuntimeSettings) -> Duration {
    let step = fixed.map_or(settings.fixed_timestep, Time::timestep);
    if step.is_zero() {
        DEFAULT_TIMESTEP
    } else {
        step
    }
}

/// How the dispatcher processes independent actors within a fixed tick.
/// This does not select or replace the host Bevy schedule executor.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ActorDispatchMode {
    #[default]
    Serial,
    /// Use Bevy's compute pool at or above this number of distinct targets.
    /// Needs at least two targets and two pool threads; otherwise runs serially.
    /// Guards and actions must not depend on execution order across actors.
    #[cfg(all(feature = "parallel-dispatch", not(target_arch = "wasm32")))]
    Parallel { min_actors: usize },
}

#[derive(Default)]
pub struct ActorRuntimePlugin;

impl Plugin for ActorRuntimePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<RuntimeSettings>()
            .init_resource::<ActorDispatchMode>()
            .init_resource::<Inbox>()
            .init_resource::<ActorEffects>()
            .add_message::<ActorMessage>()
            .add_message::<CapabilityMessage>()
            .configure_sets(
                FixedUpdate,
                (
                    ActorSet::Collect,
                    ActorSet::UpdateCapabilities,
                    ActorSet::Dispatch,
                    ActorSet::ApplyEffects,
                    ActorSet::Simulate,
                )
                    .chain(),
            )
            .add_systems(
                FixedUpdate,
                (
                    begin_tick
                        .before(ActorSet::Collect)
                        .before(ActorSet::UpdateCapabilities),
                    (collect, prepare_work)
                        .chain()
                        .in_set(ActorSet::UpdateCapabilities),
                    dispatch.in_set(ActorSet::Dispatch),
                ),
            )
            .add_systems(Last, collect);
    }
}

/// An actor installed by [`spawn_actor`]. Removing or replacing the component
/// unloads it; a value returned by Bevy's `take` cannot be reinserted as a live actor.
#[derive(Component)]
#[component(on_discard = actor_discarded)]
pub struct ActorInstance {
    archetype: ArchetypeId,
    runtime_ids: StateIds,
    snapshot: Option<Snapshot<Kernel>>,
    sources: BTreeMap<SourceToken, PermissionSource>,
    modifiers: MovementModifiers,
    fault: Option<String>,
}

impl ActorInstance {
    pub fn is_active(&self, runtime: &ActorRuntime, state: StateKey) -> bool {
        self.belongs_to(runtime)
            && self.snapshot.as_ref().is_some_and(|snapshot| {
                runtime
                    .state_id(state)
                    .is_some_and(|id| snapshot.config().contains(id))
            })
    }

    pub fn movement(&self) -> MovementIntent {
        self.snapshot
            .as_ref()
            .map_or(MovementIntent::default(), |s| s.context().intents.movement)
    }

    pub fn action(&self) -> Option<ActionIntent> {
        self.snapshot
            .as_ref()
            .and_then(|s| s.context().intents.action)
    }

    pub fn modifiers(&self) -> MovementModifiers {
        self.modifiers
    }

    pub fn has_capability(&self, capability: CapabilityId) -> bool {
        self.snapshot
            .as_ref()
            .is_some_and(|s| s.context().permissions.has_capability(capability))
    }

    /// An isolated actor no longer has a live Snapshot or accepts messages.
    pub fn fault(&self) -> Option<&str> {
        self.fault.as_deref()
    }

    fn belongs_to(&self, runtime: &ActorRuntime) -> bool {
        // Each compilation owns a distinct ID map, even for identical definitions.
        Arc::ptr_eq(&self.runtime_ids, &runtime.state_ids)
    }

    fn isolate(&mut self, fault: String) {
        self.snapshot = None;
        self.sources.clear();
        self.modifiers = MovementModifiers::default();
        self.fault = Some(fault);
    }
}

/// Stable outputs and diagnostics from the most recent fixed dispatch.
/// Spawning installs timers and intents immediately, but its notifications
/// are published on the next tick. Effects are not a persistent event log.
#[derive(Resource, Default)]
pub struct ActorEffects {
    tick: u64,
    parallel_tasks: usize,
    sections: Sections,
    effects: Vec<(Entity, ActorEffect)>,
    initial: Vec<(Entity, ActorEffect)>,
    diagnostics: Vec<(Entity, String)>,
    timers: TimerQueue,
}

impl ActorEffects {
    pub fn effects(&self) -> &[(Entity, ActorEffect)] {
        &self.effects
    }

    pub fn diagnostics(&self) -> &[(Entity, String)] {
        &self.diagnostics
    }

    pub fn tick(&self) -> u64 {
        self.tick
    }

    /// Number of chunks submitted to Bevy's compute pool this tick. Zero
    /// means serial dispatch. This is not a count of distinct OS threads.
    pub fn parallel_tasks(&self) -> usize {
        self.parallel_tasks
    }

    pub fn pending_timers(&self, entity: Entity) -> usize {
        self.timers.pending(entity)
    }

    /// Phase attribution for this tick. Empty unless built with
    /// `perf-sections`. The parallel path sums worker time, so the parts can
    /// exceed the dispatch wall clock.
    pub fn sections(&self) -> Sections {
        self.sections
    }
}

fn actor_discarded(mut world: DeferredWorld, context: HookContext) {
    let entity = context.entity;
    // Bevy runs discard before extracting the value for take or a component move.
    if let Some(mut actor) = world.get_mut::<ActorInstance>(entity)
        && actor.snapshot.is_some()
    {
        actor.isolate(ACTOR_DETACHED.into());
    }
    if let Some(mut output) = world.get_resource_mut::<ActorEffects>() {
        output.timers.cancel_entity(entity);
        output.initial.retain(|(target, _)| *target != entity);
        output.effects.retain(|(target, _)| *target != entity);
    }
}

pub(crate) fn runtime_discarded(mut world: DeferredWorld, context: HookContext) {
    let Some(runtime) = world.get::<ActorRuntime>(context.entity) else {
        return;
    };
    let Some(component) = world.component_id::<ActorInstance>() else {
        return;
    };
    // This scan only runs on removal/replacement. Use the archetype index so
    // disabled actors are included, even with custom Bevy query filters.
    let archetypes = world.archetypes();
    let Some(with_actors) = archetypes.component_index().get(&component) else {
        return;
    };
    let affected: EntityHashSet = with_actors
        .keys()
        .flat_map(|&id| archetypes[id].entities())
        .map(|entity| entity.id())
        .filter(|&entity| {
            world
                .get::<ActorInstance>(entity)
                .is_some_and(|actor| actor.snapshot.is_some() && actor.belongs_to(runtime))
        })
        .collect();
    for &entity in &affected {
        world
            .get_mut::<ActorInstance>(entity)
            .expect("actor still exists in the discard hook")
            .isolate(RUNTIME_DISCARDED.into());
    }
    if !affected.is_empty()
        && let Some(mut output) = world.get_resource_mut::<ActorEffects>()
    {
        for &entity in &affected {
            // Cancel through the live map, including any timers already in the inbox.
            output.timers.cancel_entity(entity);
        }
        output
            .initial
            .retain(|(target, _)| !affected.contains(target));
        output
            .effects
            .retain(|(target, _)| !affected.contains(target));
    }
}

#[derive(Debug, Error)]
pub enum SpawnError {
    #[error("ActorRuntime is not installed")]
    MissingRuntime,
    #[error("ActorRuntimePlugin is not installed")]
    MissingPlugin,
    #[error("unknown actor archetype {0:?}")]
    UnknownArchetype(ArchetypeId),
    #[error("failed to initialize actor: {0}")]
    Initialization(String),
}

/// Initializes an actor to its first stable configuration before inserting it.
/// A failed initialization installs neither an entity nor its effects/timers.
pub fn spawn_actor(world: &mut World, archetype: ArchetypeId) -> Result<Entity, SpawnError> {
    spawn_actor_with(world, archetype, |world, actor| world.spawn(actor).id())
}

fn spawn_actor_with(
    world: &mut World,
    archetype: ArchetypeId,
    insert: impl FnOnce(&mut World, ActorInstance) -> Entity,
) -> Result<Entity, SpawnError> {
    let runtime = world
        .get_resource::<ActorRuntime>()
        .ok_or(SpawnError::MissingRuntime)?;
    let settings = *world
        .get_resource::<RuntimeSettings>()
        .ok_or(SpawnError::MissingPlugin)?;
    let output = world
        .get_resource::<ActorEffects>()
        .ok_or(SpawnError::MissingPlugin)?;
    let tick = Tick::new(output.tick, world.get_resource::<Time<Fixed>>(), &settings);
    let base = runtime
        .base(archetype)
        .ok_or(SpawnError::UnknownArchetype(archetype))?;
    let sources = BTreeMap::new();
    // Spawn is an exclusive World API; dispatched events share a Local scratch
    // buffer instead. No World resource is temporarily removed during spawn.
    let mut scratch = Reconciler::default();
    let (permission, mut modifiers) =
        runtime.derive_permissions(base, &sources, None, None, &mut scratch.permissions);
    let mut snapshot = runtime
        .machine
        .initial(permission.clone(), &mut scratch.kernel)
        .map_err(|error| SpawnError::Initialization(error.into()))?;
    let stable = Stabilizer {
        runtime,
        base,
        sources: &sources,
        tick,
    };
    scratch
        .capture(&snapshot, None, tick.now, tick.step)
        .and_then(|()| stable.reconcile(&mut snapshot, &mut modifiers, true, &mut scratch))
        .map_err(SpawnError::Initialization)?;
    let after = snapshot.context().intents;
    let dead = runtime.dead(&snapshot);

    let actor = ActorInstance {
        archetype,
        runtime_ids: Arc::clone(&runtime.state_ids),
        snapshot: Some(snapshot),
        sources,
        modifiers,
        fault: None,
    };
    let entity = insert(world, actor);
    // Spawn observers can detach the instance or discard the runtime before
    // spawn returns. Neither case may publish the old actor's initial work.
    if world
        .get::<ActorInstance>(entity)
        .is_some_and(|actor| actor.snapshot.is_some())
    {
        let mut output = world.resource_mut::<ActorEffects>();
        let output = &mut *output;
        scratch.commit(
            entity,
            Intents::default(),
            after,
            dead,
            &mut output.timers,
            &mut output.initial,
        );
    }
    Ok(entity)
}

#[derive(Resource, Default)]
struct Inbox {
    actor_cursor: MessageCursor<ActorMessage>,
    capability_cursor: MessageCursor<CapabilityMessage>,
    work: Vec<Work>,
}

fn collect(
    actor: Res<Messages<ActorMessage>>,
    capability: Res<Messages<CapabilityMessage>>,
    mut inbox: ResMut<Inbox>,
) {
    // FixedUpdate and Last run different system instances but share cursors.
    // Last keeps messages alive even across arbitrarily many no-tick frames.
    let Inbox {
        actor_cursor,
        capability_cursor,
        work,
    } = &mut *inbox;
    work.extend(actor_cursor.read(&actor).copied().map(Work::Actor));
    work.extend(
        capability_cursor
            .read(&capability)
            .cloned()
            .map(Work::Capability),
    );
}

enum Work {
    Initial(Entity, usize, ActorEffect),
    Capability(CapabilityMessage),
    Timer(usize, DueTimer),
    Actor(ActorMessage),
    /// Sits in the inbox slice once a batch item has been moved out.
    Taken,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Order {
    Initial(usize),
    Capability(ActorOrder),
    Timer(u64, usize),
    Actor(ActorOrder),
}

impl Work {
    fn target(&self) -> Entity {
        match self {
            Self::Initial(entity, ..) => *entity,
            Self::Capability(msg) => msg.target,
            Self::Timer(_, timer) => timer.entity,
            Self::Actor(msg) => msg.target,
            Self::Taken => unreachable!("work item was already taken"),
        }
    }

    fn order(&self) -> Order {
        match self {
            Self::Initial(_, index, _) => Order::Initial(*index),
            Self::Capability(msg) => Order::Capability(msg.order),
            Self::Timer(index, timer) => Order::Timer(timer.due_tick, *index),
            Self::Actor(msg) => Order::Actor(msg.order),
            Self::Taken => unreachable!("work item was already taken"),
        }
    }
}

fn begin_tick(mut inbox: ResMut<Inbox>, mut output: ResMut<ActorEffects>) {
    // Collect may spawn actors. Such an actor must schedule relative to this
    // tick, not the previous one, and publish its initial effects next tick.
    output.tick = output
        .tick
        .checked_add(1)
        .expect("actor fixed tick overflow");
    output.parallel_tasks = 0;
    output.sections = Sections::default();
    output.effects.clear();
    output.diagnostics.clear();
    inbox.work.extend(
        output
            .initial
            .drain(..)
            .enumerate()
            .map(|(index, (entity, effect))| Work::Initial(entity, index, effect)),
    );
}

fn prepare_work(
    mut inbox: ResMut<Inbox>,
    mut output: ResMut<ActorEffects>,
    mut due: Local<Vec<DueTimer>>,
) {
    let mark = perf::mark();
    due.clear();
    let now = output.tick;
    output.timers.pop_due_batch(now, &mut due);
    inbox.work.extend(
        due.drain(..)
            .enumerate()
            .map(|(index, timer)| Work::Timer(index, timer)),
    );
    // Sort by target alone: an 8-byte key instead of (Entity, Order) forces
    // far fewer large moves. Order within a target is restored afterwards;
    // such groups hold only the events for one actor in one tick.
    inbox.work.sort_unstable_by_key(Work::target);
    let work = &mut inbox.work[..];
    let mut start = 0;
    while start < work.len() {
        let target = work[start].target();
        let mut end = start + 1;
        while end < work.len() && work[end].target() == target {
            end += 1;
        }
        if end - start > 1 {
            work[start..end].sort_unstable_by_key(Work::order);
        }
        start = end;
    }
    output.sections.add_prepare(mark);
}

#[derive(Clone, Copy)]
struct Tick {
    now: u64,
    step: Duration,
    max_coordination_rounds: usize,
    max_events_per_entity: usize,
}

impl Tick {
    fn new(now: u64, fixed: Option<&Time<Fixed>>, settings: &RuntimeSettings) -> Self {
        Self {
            now,
            step: timestep(fixed, settings),
            max_coordination_rounds: settings.max_coordination_rounds,
            max_events_per_entity: settings.max_events_per_entity,
        }
    }
}

#[derive(Default)]
struct DispatchScratch {
    serial: Reconciler,
    #[cfg(all(feature = "parallel-dispatch", not(target_arch = "wasm32")))]
    parallel: parallel::ParallelScratch,
}

fn dispatch(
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
        sections: published,
        ..
    } = &mut *output;
    let mut output = BatchOutput {
        timers,
        effects,
        diagnostics,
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

fn same_target(left: &Work, right: &Work) -> bool {
    left.target() == right.target()
}

/// Moves each batch item out, leaving the sentinel behind. Both dispatch paths
/// borrow batches as slices; the inbox is cleared after the tick.
fn take_work(batch: &mut [Work]) -> impl Iterator<Item = Work> + '_ {
    batch
        .iter_mut()
        .map(|item| std::mem::replace(item, Work::Taken))
}

// Only the timer sink differs between the two paths: direct heap updates
// for serial dispatch, ordered journal entries for scoped worker groups.
struct BatchOutput<'a, T> {
    timers: &'a mut T,
    effects: &'a mut Vec<(Entity, ActorEffect)>,
    diagnostics: &'a mut Vec<(Entity, String)>,
}

fn run_actor(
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
    let snapshot = actor
        .snapshot
        .as_mut()
        .expect("only live actors are dispatched");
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
                if skip_duplicate(
                    Order::Actor(msg.order),
                    &mut work,
                    entity,
                    output.diagnostics,
                ) {
                    continue;
                }
                charge_event(&mut used, tick)?;
                scratch.step(snapshot, msg.event.into(), &stable, false)?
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

struct Stabilizer<'a> {
    runtime: &'a ActorRuntime,
    base: &'a PermissionSource,
    sources: &'a BTreeMap<SourceToken, PermissionSource>,
    tick: Tick,
}

impl Stabilizer<'_> {
    #[inline]
    fn contributions_changed(&self, snapshot: &Snapshot<Kernel>, scratch: &mut Reconciler) -> bool {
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

    fn reconcile(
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
struct Reconciler {
    kernel: Effects<Kernel>,
    prior_config: StateSet,
    permissions: PermissionScratch,
    timers: Vec<TimerOp>,
    signals: Vec<ActorEffect>,
    perf: Sections,
}

enum TimerOp {
    Schedule(TimerKey, u64),
    Cancel(TimerKey),
}

trait TimerSink {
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
    fn step(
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
    fn finish_step(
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

    fn capture(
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

    fn commit_snapshot(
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
        );
    }

    fn commit(
        &mut self,
        entity: Entity,
        before: Intents,
        after: Intents,
        dead: bool,
        timers: &mut impl TimerSink,
        output: &mut Vec<(Entity, ActorEffect)>,
    ) {
        if dead {
            self.timers.clear();
            timers.cancel_all(entity);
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

    fn discard(&mut self) {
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

fn deadline(now: u64, step: Duration, delay: Duration) -> Option<u64> {
    let ticks = delay.as_nanos().div_ceil(step.as_nanos()).max(1);
    now.checked_add(u64::try_from(ticks).ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AbilityId, AbilitySpec, AbilityTemplate, ActionArgs, ActionWriter, EventId,
        abilities::AbilityDef,
        graph::{Definition, EventMatch, StateDef, StateKind, TransitionDef, Trigger, compile},
        prototype,
    };

    mod ability_templates;
    mod lifecycle;

    fn app(runtime: ActorRuntime) -> App {
        let mut app = App::new();
        app.insert_resource(runtime)
            .insert_resource(RuntimeSettings {
                fixed_timestep: Duration::from_millis(10),
                ..Default::default()
            })
            .add_plugins(ActorRuntimePlugin);
        app
    }

    fn spawn(world: &mut World, name: &str) -> Entity {
        let id = world.resource::<ActorRuntime>().archetype_id(name).unwrap();
        spawn_actor(world, id).unwrap()
    }

    fn fixed(app: &mut App) {
        app.world_mut().run_schedule(FixedUpdate);
    }

    fn order(sequence: u64) -> ActorOrder {
        ActorOrder {
            producer: 0,
            sequence,
        }
    }

    fn event(app: &mut App, target: Entity, sequence: u64, event: ActorEvent) {
        app.world_mut().write_message(ActorMessage {
            target,
            order: order(sequence),
            event,
        });
    }

    fn source(app: &mut App, target: Entity, sequence: u64, source: PermissionSource) {
        app.world_mut().write_message(CapabilityMessage {
            target,
            order: order(sequence),
            update: CapabilityUpdate::Set(SourceToken(0), source),
        });
    }

    #[test]
    fn last_preserves_messages_and_effect_feedback_runs_next_tick() {
        fn feedback(effects: Res<ActorEffects>, mut events: MessageWriter<ActorMessage>) {
            for &(target, effect) in effects.effects() {
                if effect == ActorEffect::Movement(MovementIntent::Run) {
                    events.write(ActorMessage {
                        target,
                        order: order(2),
                        event: ActorEvent::Stop,
                    });
                }
            }
        }

        let mut app = app(prototype().unwrap());
        app.add_systems(FixedUpdate, feedback.in_set(ActorSet::ApplyEffects));
        let player = spawn(app.world_mut(), "player");
        event(&mut app, player, 1, ActorEvent::Move);
        source(
            &mut app,
            player,
            1,
            PermissionSource {
                modifiers: MovementModifiers {
                    speed_multiplier: 0.5,
                    movement_locked: false,
                },
                ..Default::default()
            },
        );
        for _ in 0..5 {
            app.update(); // No TimePlugin, hence no fixed tick.
        }
        assert_eq!(app.world().resource::<ActorEffects>().tick(), 0);
        assert!(app.world().resource::<Messages<ActorMessage>>().is_empty());
        assert!(
            app.world()
                .resource::<Messages<CapabilityMessage>>()
                .is_empty()
        );

        fixed(&mut app);
        let actor = app.world().get::<ActorInstance>(player).unwrap();
        assert_eq!(actor.movement(), MovementIntent::Run);
        assert_eq!(actor.modifiers().speed_multiplier, 0.5);
        assert_eq!(
            app.world().resource::<ActorEffects>().effects(),
            &[(player, ActorEffect::Movement(MovementIntent::Run))]
        );
        for _ in 0..5 {
            app.update();
        }
        fixed(&mut app);
        assert_eq!(
            app.world().get::<ActorInstance>(player).unwrap().movement(),
            MovementIntent::Idle
        );
        assert_eq!(
            app.world().resource::<ActorEffects>().effects(),
            &[(player, ActorEffect::Movement(MovementIntent::Idle))]
        );
        fixed(&mut app);
        assert!(app.world().resource::<ActorEffects>().effects().is_empty());
    }

    #[test]
    fn duplicate_order_groups_cannot_select_an_arrival_order_winner() {
        for reverse in [false, true] {
            let mut app = app(prototype().unwrap());
            let player = spawn(app.world_mut(), "player");
            let walk = app
                .world()
                .resource::<ActorRuntime>()
                .capability_id("walk")
                .unwrap();
            let mut repeated_events = [ActorEvent::Stop, ActorEvent::Die];
            let mut repeated_sources = [
                PermissionSource {
                    block_capabilities: vec![walk],
                    ..Default::default()
                },
                PermissionSource::default(),
            ];
            if reverse {
                repeated_events.reverse();
                repeated_sources.reverse();
            }
            for candidate in repeated_events {
                event(&mut app, player, 0, candidate);
            }
            for candidate in repeated_sources {
                source(&mut app, player, 1, candidate);
            }
            // Same order as the rejected capability group, but a distinct phase.
            event(&mut app, player, 1, ActorEvent::Move);
            fixed(&mut app);
            let actor = app.world().get::<ActorInstance>(player).unwrap();
            assert_eq!(actor.movement(), MovementIntent::Run);
            assert!(actor.has_capability(walk));
            assert_eq!(actor.fault(), None);
            let diagnostics = app.world().resource::<ActorEffects>().diagnostics();
            assert_eq!(diagnostics.len(), 2);
            assert!(
                diagnostics
                    .iter()
                    .all(|(entity, detail)| *entity == player && detail.contains("duplicate"))
            );
        }
    }

    #[test]
    fn removed_and_overloaded_actors_lose_their_live_timers() {
        let mut app = app(prototype().unwrap());
        app.world_mut()
            .resource_mut::<RuntimeSettings>()
            .max_events_per_entity = 1;
        let removed = spawn(app.world_mut(), "player");
        let overloaded = spawn(app.world_mut(), "player");
        let probe = app
            .world()
            .resource::<ActorRuntime>()
            .custom_event("demo.timer", 4)
            .unwrap();
        event(&mut app, removed, 0, probe);
        event(&mut app, overloaded, 0, probe);
        fixed(&mut app);
        assert!(
            app.world()
                .resource::<ActorEffects>()
                .pending_timers(removed)
                > 0
        );
        assert!(
            app.world()
                .resource::<ActorEffects>()
                .pending_timers(overloaded)
                > 0
        );

        assert!(app.world_mut().despawn(removed));
        assert_eq!(
            app.world()
                .resource::<ActorEffects>()
                .pending_timers(removed),
            0
        );
        let other = spawn(app.world_mut(), "player");
        let attack = app
            .world()
            .resource::<ActorRuntime>()
            .request_ability("attack")
            .unwrap();
        event(&mut app, removed, 1, ActorEvent::Die);
        event(&mut app, overloaded, 1, ActorEvent::Move);
        event(&mut app, overloaded, 2, attack);
        event(&mut app, other, 1, ActorEvent::Move);
        fixed(&mut app);

        let actor = app.world().get::<ActorInstance>(overloaded).unwrap();
        assert_eq!(actor.fault(), Some("per-actor event limit exceeded"));
        assert_eq!(actor.movement(), MovementIntent::Idle);
        let output = app.world().resource::<ActorEffects>();
        assert_eq!(output.pending_timers(overloaded), 0);
        assert_eq!(
            output.effects(),
            &[(other, ActorEffect::Movement(MovementIntent::Run))]
        );
        for _ in 0..5 {
            fixed(&mut app);
            assert!(app.world().resource::<ActorEffects>().effects().is_empty());
        }
    }

    fn coordination_probe() -> ActorRuntime {
        const ROOT: StateKey = StateKey(0);
        const ALIVE: StateKey = StateKey(1);
        const DEAD: StateKey = StateKey(2);
        const LEFT: StateKey = StateKey(3);
        const LEFT_IDLE: StateKey = StateKey(4);
        const LEFT_BUSY: StateKey = StateKey(5);
        const RIGHT: StateKey = StateKey(6);
        const RIGHT_IDLE: StateKey = StateKey(7);
        const RIGHT_BUSY: StateKey = StateKey(8);
        const PULSE: EventId = EventId(2);
        const LEFT_CAP: CapabilityId = CapabilityId(0);
        const RIGHT_CAP: CapabilityId = CapabilityId(1);

        fn state(name: &str, parent: Option<StateKey>, kind: StateKind) -> StateDef {
            StateDef {
                name: name.into(),
                parent,
                kind,
                requires: vec![],
                blocks: vec![],
                modifiers: MovementModifiers::default(),
                entry: vec![],
                exit: vec![],
                fallback: None,
                executes_ability: false,
            }
        }
        fn transition(
            name: &str,
            source: StateKey,
            target: Option<StateKey>,
            trigger: Trigger,
        ) -> TransitionDef {
            TransitionDef {
                name: name.into(),
                source,
                target,
                trigger,
                priority: 0,
                guard: None,
                actions: vec![],
            }
        }
        fn default_entry(
            _: &ActionArgs<'_>,
            writer: &mut ActionWriter<'_, '_>,
        ) -> Result<(), &'static str> {
            writer.movement(MovementIntent::Swim);
            writer.schedule(
                "pulse",
                Duration::ZERO,
                ActorEvent::Custom {
                    id: PULSE,
                    payload: 0,
                },
            )
        }
        fn busy_entry(
            _: &ActionArgs<'_>,
            writer: &mut ActionWriter<'_, '_>,
        ) -> Result<(), &'static str> {
            writer.movement(MovementIntent::Run);
            writer.start_ability(AbilityId(0))?;
            writer.signal(2);
            Ok(())
        }
        fn pulse(
            _: &ActionArgs<'_>,
            writer: &mut ActionWriter<'_, '_>,
        ) -> Result<(), &'static str> {
            writer.signal(1);
            Ok(())
        }

        use StateKind::{Atomic, Compound, Parallel};
        compile(Definition {
            machine_id: "probe".into(),
            capabilities: ["left", "right"].map(str::to_owned).to_vec(),
            abilities: vec![(
                "attack".into(),
                AbilityDef {
                    spec: AbilitySpec {
                        template: AbilityTemplate::Channel,
                        preparation: Duration::ZERO,
                        execution: Duration::ZERO,
                        recovery: Duration::ZERO,
                    },
                    requires: vec![],
                    blocks: vec![],
                    modifiers: MovementModifiers::default(),
                },
            )],
            events: ["actor.die", "actor.revive", "pulse"]
                .map(str::to_owned)
                .to_vec(),
            states: vec![
                state("probe", None, Compound { initial: ALIVE }),
                state("probe.alive", Some(ROOT), Parallel),
                state("probe.dead", Some(ROOT), Atomic),
                state("left", Some(ALIVE), Compound { initial: LEFT_IDLE }),
                StateDef {
                    entry: vec![default_entry],
                    ..state("left.idle", Some(LEFT), Atomic)
                },
                StateDef {
                    requires: vec![LEFT_CAP],
                    blocks: vec![RIGHT_CAP],
                    fallback: Some(LEFT_IDLE),
                    entry: vec![busy_entry],
                    modifiers: MovementModifiers {
                        speed_multiplier: 0.25,
                        movement_locked: false,
                    },
                    ..state("left.busy", Some(LEFT), Atomic)
                },
                state(
                    "right",
                    Some(ALIVE),
                    Compound {
                        initial: RIGHT_IDLE,
                    },
                ),
                state("right.idle", Some(RIGHT), Atomic),
                StateDef {
                    requires: vec![RIGHT_CAP],
                    blocks: vec![LEFT_CAP],
                    fallback: Some(RIGHT_IDLE),
                    ..state("right.busy", Some(RIGHT), Atomic)
                },
            ],
            transitions: vec![
                transition(
                    "die",
                    ALIVE,
                    Some(DEAD),
                    Trigger::Event(EventMatch::named(EventId(0), "actor.die").unwrap()),
                ),
                transition(
                    "revive",
                    DEAD,
                    Some(ALIVE),
                    Trigger::Event(EventMatch::named(EventId(1), "actor.revive").unwrap()),
                ),
                transition("left.always", LEFT_IDLE, Some(LEFT_BUSY), Trigger::Always),
                transition(
                    "right.always",
                    RIGHT_IDLE,
                    Some(RIGHT_BUSY),
                    Trigger::Always,
                ),
                TransitionDef {
                    actions: vec![pulse],
                    ..transition(
                        "pulse",
                        ALIVE,
                        None,
                        Trigger::Event(EventMatch::Custom(PULSE)),
                    )
                },
            ],
            archetypes: vec![(
                "probe".into(),
                PermissionSource {
                    grant_states: vec![LEFT_BUSY, RIGHT_BUSY],
                    ..Default::default()
                },
            )],
        })
        .unwrap()
    }

    #[test]
    fn permission_feedback_loop_isolates_only_the_unstable_actor() {
        let mut app = app(coordination_probe());
        let unstable = spawn(app.world_mut(), "probe");
        let other = spawn(app.world_mut(), "probe");
        assert_eq!(
            app.world()
                .resource::<ActorEffects>()
                .pending_timers(unstable),
            1
        );
        // Both eventless transitions become legal together, then block each
        // other. Fallback removes the blocks and the same cycle runs again.
        source(
            &mut app,
            unstable,
            0,
            PermissionSource {
                grant_capabilities: vec![CapabilityId(0), CapabilityId(1)],
                ..Default::default()
            },
        );
        fixed(&mut app);

        let actor = app.world().get::<ActorInstance>(unstable).unwrap();
        assert_eq!(
            actor.fault(),
            Some("permission coordination round limit exceeded")
        );
        assert_eq!(actor.action(), None);
        assert_eq!(actor.movement(), MovementIntent::Idle);
        assert_eq!(actor.modifiers(), MovementModifiers::default());
        assert!(!actor.has_capability(CapabilityId(0)));
        assert!(!actor.is_active(app.world().resource::<ActorRuntime>(), StateKey(4)));
        let output = app.world().resource::<ActorEffects>();
        assert_eq!(output.pending_timers(unstable), 0);
        assert_eq!(
            output.effects(),
            &[
                (other, ActorEffect::Movement(MovementIntent::Swim)),
                (other, ActorEffect::Signal(1))
            ]
        );
        assert_eq!(
            output.diagnostics(),
            &[(
                unstable,
                "permission coordination round limit exceeded".into()
            )]
        );
        assert_eq!(
            app.world().get::<ActorInstance>(other).unwrap().fault(),
            None
        );
    }

    #[test]
    fn an_actor_spawned_in_collect_cannot_fire_until_the_next_tick() {
        let mut app = app(coordination_probe());
        let mut spawned = false;
        app.add_systems(
            FixedUpdate,
            (move |world: &mut World| {
                if !spawned {
                    spawn(world, "probe");
                    spawned = true;
                }
            })
            .in_set(ActorSet::Collect),
        );
        fixed(&mut app);
        let world = app.world_mut();
        let entity = world
            .query_filtered::<Entity, With<ActorInstance>>()
            .single(world)
            .unwrap();
        let output = world.resource::<ActorEffects>();
        assert_eq!(output.tick(), 1);
        assert_eq!(output.pending_timers(entity), 1);
        assert!(output.effects().is_empty());
        fixed(&mut app);
        let output = app.world().resource::<ActorEffects>();
        assert_eq!(output.pending_timers(entity), 0);
        assert_eq!(
            output.effects(),
            &[
                (entity, ActorEffect::Movement(MovementIntent::Swim)),
                (entity, ActorEffect::Signal(1))
            ]
        );
    }

    #[test]
    fn timer_deadline_rounds_up_and_is_never_due_this_tick() {
        let step = Duration::from_millis(10);
        assert_eq!(deadline(5, step, Duration::ZERO), Some(6));
        assert_eq!(deadline(5, step, step), Some(6));
        assert_eq!(deadline(5, step, step + Duration::from_nanos(1)), Some(7));
        assert_eq!(deadline(u64::MAX, step, step), None);
        assert_eq!(deadline(0, Duration::from_nanos(1), Duration::MAX), None);
    }
}
