use std::time::Duration;

use actor_runtime::prelude::*;
use actor_runtime::prototype;
use bevy::prelude::*;
#[cfg(all(feature = "parallel-dispatch", not(target_arch = "wasm32")))]
use bevy::tasks::{ComputeTaskPool, TaskPoolBuilder};

#[derive(Resource, Default)]
struct OrderLog(Vec<&'static str>);

#[derive(Resource, Clone, Copy)]
struct Target(Entity);

#[derive(Resource, Clone, Copy)]
struct ProducerId(u32);

#[derive(Resource, Clone, Copy)]
struct SourceId(SourceToken);

fn base_app() -> App {
    let mut app = App::new();
    app.insert_resource(prototype().unwrap())
        .insert_resource(RuntimeSettings {
            fixed_timestep: Duration::from_millis(10),
            ..Default::default()
        })
        .add_plugins(ActorRuntimePlugin);
    app
}

fn spawn_player(app: &mut App) -> Entity {
    let archetype = app
        .world()
        .resource::<ActorRuntime>()
        .archetype_id("player")
        .unwrap();
    spawn_actor(app.world_mut(), archetype).unwrap()
}

fn tick(app: &mut App) {
    app.world_mut().run_schedule(FixedUpdate);
}

fn write_event(app: &mut App, target: Entity, order: ActorOrder, event: ActorEvent) {
    app.world_mut()
        .write_message(ActorMessage {
            target,
            order,
            event,
        })
        .unwrap();
}

fn mark_pre(
    mut log: ResMut<OrderLog>,
    target: Res<Target>,
    output: Res<ActorEffects>,
    mut messages: MessageWriter<ActorMessage>,
) {
    // begin_tick runs before PreCollect, so the tick has advanced and the
    // previous tick's effects are already cleared.
    assert_eq!(output.tick(), 1);
    assert!(output.effects().is_empty());
    messages.write(ActorMessage {
        target: target.0,
        order: ActorOrder {
            producer: 1,
            sequence: 1,
        },
        event: ActorEvent::Move,
    });
    log.0.push("PreCollect");
}

fn mark_collect(mut log: ResMut<OrderLog>) {
    log.0.push("Collect");
}

fn mark_update(mut log: ResMut<OrderLog>) {
    log.0.push("UpdateCapabilities");
}

fn mark_dispatch(mut log: ResMut<OrderLog>) {
    log.0.push("Dispatch");
}

fn mark_apply(mut log: ResMut<OrderLog>, effects: Res<ActorEffects>) {
    assert!(
        effects
            .effects()
            .iter()
            .any(|&(_, effect)| { effect == ActorEffect::Movement(MovementIntent::Run) })
    );
    log.0.push("ApplyEffects");
}

fn mark_post_effects(mut log: ResMut<OrderLog>) {
    log.0.push("PostEffects");
}

fn mark_simulate(mut log: ResMut<OrderLog>, target: Res<Target>, actors: Query<&ActorInstance>) {
    let actor = actors.get(target.0).expect("actor exists");
    assert_eq!(actor.movement(), MovementIntent::Run);
    log.0.push("Simulate");
}

fn mark_post_simulate(mut log: ResMut<OrderLog>) {
    log.0.push("PostSimulate");
}

#[test]
fn fixed_tick_extension_phases_run_in_documented_order() {
    let mut app = base_app();
    let player = spawn_player(&mut app);
    app.insert_resource(Target(player));
    app.init_resource::<OrderLog>();
    app.add_systems(FixedUpdate, mark_pre.in_set(ActorSet::PreCollect))
        .add_systems(FixedUpdate, mark_collect.in_set(ActorSet::Collect))
        .add_systems(
            FixedUpdate,
            mark_update.in_set(ActorSet::UpdateCapabilities),
        )
        .add_systems(FixedUpdate, mark_dispatch.in_set(ActorSet::Dispatch))
        .add_systems(FixedUpdate, mark_apply.in_set(ActorSet::ApplyEffects))
        .add_systems(FixedUpdate, mark_post_effects.in_set(ActorSet::PostEffects))
        .add_systems(FixedUpdate, mark_simulate.in_set(ActorSet::Simulate))
        .add_systems(
            FixedUpdate,
            mark_post_simulate.in_set(ActorSet::PostSimulate),
        );

    tick(&mut app);
    assert_eq!(
        app.world().resource::<OrderLog>().0,
        [
            "PreCollect",
            "Collect",
            "UpdateCapabilities",
            "Dispatch",
            "ApplyEffects",
            "PostEffects",
            "Simulate",
            "PostSimulate",
        ]
    );
    let actor = app.world().get::<ActorInstance>(player).unwrap();
    assert_eq!(actor.movement(), MovementIntent::Run);
}

#[test]
fn actor_effects_are_cleared_between_ticks() {
    let mut app = base_app();
    let player = spawn_player(&mut app);

    tick(&mut app);
    assert_eq!(app.world().resource::<ActorEffects>().tick(), 1);
    assert!(app.world().resource::<ActorEffects>().effects().is_empty());

    write_event(
        &mut app,
        player,
        ActorOrder {
            producer: 0,
            sequence: 1,
        },
        ActorEvent::Move,
    );
    tick(&mut app);
    let effects = app.world().resource::<ActorEffects>();
    assert_eq!(effects.tick(), 2);
    assert_eq!(
        effects.effects(),
        &[(player, ActorEffect::Movement(MovementIntent::Run))]
    );

    tick(&mut app);
    assert_eq!(app.world().resource::<ActorEffects>().tick(), 3);
    assert!(app.world().resource::<ActorEffects>().effects().is_empty());

    tick(&mut app);
    assert!(app.world().resource::<ActorEffects>().effects().is_empty());
}

fn block_walk_in_pre_collect(
    runtime: Res<ActorRuntime>,
    target: Res<Target>,
    producer: Res<ProducerId>,
    source: Res<SourceId>,
    mut capabilities: MessageWriter<CapabilityMessage>,
) {
    capabilities.write(CapabilityMessage {
        target: target.0,
        order: ActorOrder {
            producer: producer.0,
            sequence: 1,
        },
        update: CapabilityUpdate::Set(
            source.0,
            PermissionSource {
                block_capabilities: vec![runtime.capability_id("walk").unwrap()],
                ..Default::default()
            },
        ),
    });
}

#[test]
fn pre_collect_permission_update_applies_in_the_same_tick() {
    let mut app = base_app();
    let player = spawn_player(&mut app);
    let (producer, source) = {
        let mut ids = app.world_mut().resource_mut::<ExtensionIdAllocator>();
        (ids.allocate_producer(), ids.allocate_source_token())
    };
    app.insert_resource(Target(player))
        .insert_resource(ProducerId(producer))
        .insert_resource(SourceId(source))
        .add_systems(
            FixedUpdate,
            block_walk_in_pre_collect.in_set(ActorSet::PreCollect),
        );

    write_event(
        &mut app,
        player,
        ActorOrder {
            producer: 0,
            sequence: 1,
        },
        ActorEvent::Move,
    );
    tick(&mut app);

    let walk = app
        .world()
        .resource::<ActorRuntime>()
        .capability_id("walk")
        .unwrap();
    let actor = app.world().get::<ActorInstance>(player).unwrap();
    assert!(!actor.has_capability(walk));
    assert_eq!(actor.movement(), MovementIntent::Idle);
    assert!(
        !app.world()
            .resource::<ActorEffects>()
            .effects()
            .iter()
            .any(|&(_, effect)| effect == ActorEffect::Movement(MovementIntent::Run))
    );
}

#[derive(Resource, Default)]
struct SendStopOnce {
    enabled: bool,
    sent: bool,
}

fn stop_in_post_effects(
    mut state: ResMut<SendStopOnce>,
    target: Res<Target>,
    producer: Res<ProducerId>,
    mut messages: MessageWriter<ActorMessage>,
) {
    if state.enabled && !state.sent {
        state.sent = true;
        messages.write(ActorMessage {
            target: target.0,
            order: ActorOrder {
                producer: producer.0,
                sequence: 1,
            },
            event: ActorEvent::Stop,
        });
    }
}

#[test]
fn post_effects_feedback_is_applied_on_the_next_tick() {
    let mut app = base_app();
    let player = spawn_player(&mut app);
    let producer = app
        .world_mut()
        .resource_mut::<ExtensionIdAllocator>()
        .allocate_producer();
    app.insert_resource(Target(player))
        .insert_resource(ProducerId(producer))
        .insert_resource(SendStopOnce {
            enabled: true,
            sent: false,
        })
        .add_systems(
            FixedUpdate,
            stop_in_post_effects.in_set(ActorSet::PostEffects),
        );

    write_event(
        &mut app,
        player,
        ActorOrder {
            producer: 0,
            sequence: 1,
        },
        ActorEvent::Move,
    );
    tick(&mut app);
    assert_eq!(
        app.world().get::<ActorInstance>(player).unwrap().movement(),
        MovementIntent::Run
    );
    assert!(
        app.world()
            .resource::<ActorEffects>()
            .effects()
            .contains(&(player, ActorEffect::Movement(MovementIntent::Run)))
    );

    tick(&mut app);
    assert_eq!(
        app.world().get::<ActorInstance>(player).unwrap().movement(),
        MovementIntent::Idle
    );
    assert!(
        app.world()
            .resource::<ActorEffects>()
            .effects()
            .contains(&(player, ActorEffect::Movement(MovementIntent::Idle)))
    );
}

#[derive(Resource, Default)]
struct SendMoveOnce {
    enabled: bool,
    sent: bool,
}

fn move_in_post_simulate(
    mut state: ResMut<SendMoveOnce>,
    target: Res<Target>,
    producer: Res<ProducerId>,
    mut messages: MessageWriter<ActorMessage>,
) {
    if state.enabled && !state.sent {
        state.sent = true;
        messages.write(ActorMessage {
            target: target.0,
            order: ActorOrder {
                producer: producer.0,
                sequence: 1,
            },
            event: ActorEvent::Move,
        });
    }
}

#[test]
fn post_simulate_feedback_is_applied_on_the_next_tick() {
    let mut app = base_app();
    let player = spawn_player(&mut app);
    let producer = app
        .world_mut()
        .resource_mut::<ExtensionIdAllocator>()
        .allocate_producer();
    app.insert_resource(Target(player))
        .insert_resource(ProducerId(producer))
        .insert_resource(SendMoveOnce {
            enabled: true,
            sent: false,
        })
        .add_systems(
            FixedUpdate,
            move_in_post_simulate.in_set(ActorSet::PostSimulate),
        );

    tick(&mut app);
    assert_eq!(
        app.world().get::<ActorInstance>(player).unwrap().movement(),
        MovementIntent::Idle
    );
    assert!(app.world().resource::<ActorEffects>().effects().is_empty());

    tick(&mut app);
    assert_eq!(
        app.world().get::<ActorInstance>(player).unwrap().movement(),
        MovementIntent::Run
    );
    let effects = app.world().resource::<ActorEffects>();
    assert_eq!(
        effects.effects(),
        &[(player, ActorEffect::Movement(MovementIntent::Run))]
    );
}

#[derive(Resource, Default)]
struct EmitEnabled(bool);

fn emit_move(
    enabled: Res<EmitEnabled>,
    target: Res<Target>,
    producer: Res<MoveProducer>,
    mut messages: MessageWriter<ActorMessage>,
) {
    if enabled.0 {
        messages.write(ActorMessage {
            target: target.0,
            order: ActorOrder {
                producer: producer.0,
                sequence: 1,
            },
            event: ActorEvent::Move,
        });
    }
}

fn emit_stop(
    enabled: Res<EmitEnabled>,
    target: Res<Target>,
    producer: Res<StopProducer>,
    mut messages: MessageWriter<ActorMessage>,
) {
    if enabled.0 {
        messages.write(ActorMessage {
            target: target.0,
            order: ActorOrder {
                producer: producer.0,
                sequence: 1,
            },
            event: ActorEvent::Stop,
        });
    }
}

struct StopPlugin;

impl Plugin for StopPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            FixedUpdate,
            emit_stop.before(emit_move).in_set(ActorSet::Collect),
        );
    }
}

struct MovePlugin;

impl Plugin for MovePlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(FixedUpdate, emit_move.in_set(ActorSet::Collect));
    }
}

#[test]
fn multiple_plugins_are_ordered_by_producer_and_sequence() {
    let mut app = base_app();
    let player = spawn_player(&mut app);
    let (move_producer, stop_producer) = {
        let mut ids = app.world_mut().resource_mut::<ExtensionIdAllocator>();
        (ids.allocate_producer(), ids.allocate_producer())
    };
    app.insert_resource(Target(player))
        .insert_resource(EmitEnabled(true));
    app.insert_resource(StopProducer(stop_producer));
    app.add_plugins(StopPlugin);
    app.insert_resource(MoveProducer(move_producer));
    app.add_plugins(MovePlugin);

    // Stop arrives first, but Move has the lower producer ID and is therefore
    // applied first. The final state and effect order must be deterministic.
    tick(&mut app);
    assert_eq!(
        app.world().get::<ActorInstance>(player).unwrap().movement(),
        MovementIntent::Idle
    );
    assert_eq!(
        app.world().resource::<ActorEffects>().effects(),
        &[
            (player, ActorEffect::Movement(MovementIntent::Run)),
            (player, ActorEffect::Movement(MovementIntent::Idle)),
        ]
    );

    tick(&mut app);
    assert_eq!(
        app.world().get::<ActorInstance>(player).unwrap().movement(),
        MovementIntent::Idle
    );
    assert_eq!(
        app.world().resource::<ActorEffects>().effects(),
        &[
            (player, ActorEffect::Movement(MovementIntent::Run)),
            (player, ActorEffect::Movement(MovementIntent::Idle)),
        ]
    );
}

#[derive(Resource, Clone, Copy)]
struct MoveProducer(u32);

#[derive(Resource, Clone, Copy)]
struct StopProducer(u32);

#[derive(Component, Default)]
struct ActionCounter {
    executed: u64,
    restricted: bool,
}

#[derive(Resource, Clone, Copy)]
struct ActionCounterIds {
    producer: u32,
    source: SourceToken,
}

fn count_actions(
    runtime: Res<ActorRuntime>,
    effects: Res<ActorEffects>,
    ids: Res<ActionCounterIds>,
    mut counters: Query<&mut ActionCounter>,
    mut capabilities: MessageWriter<CapabilityMessage>,
) {
    for &(entity, effect) in effects.effects() {
        if !matches!(effect, ActorEffect::ActionExecuted(_)) {
            continue;
        }
        let Ok(mut counter) = counters.get_mut(entity) else {
            continue;
        };
        counter.executed += 1;
        if counter.executed == 2 && !counter.restricted {
            counter.restricted = true;
            let attack = runtime.capability_id("attack").unwrap();
            capabilities.write(CapabilityMessage {
                target: entity,
                order: ActorOrder {
                    producer: ids.producer,
                    sequence: 1,
                },
                update: CapabilityUpdate::Set(
                    ids.source,
                    PermissionSource {
                        block_capabilities: vec![attack],
                        ..Default::default()
                    },
                ),
            });
        }
    }
}

struct ActionCounterPlugin;

impl Plugin for ActionCounterPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(FixedUpdate, count_actions.in_set(ActorSet::ApplyEffects));
    }
}

#[derive(Resource, Clone, Copy)]
struct CommandProducer(u32);

fn player_app() -> (App, Entity) {
    let mut app = base_app();
    let (command_producer, producer, source) = {
        let mut ids = app.world_mut().resource_mut::<ExtensionIdAllocator>();
        (
            ids.allocate_producer(),
            ids.allocate_producer(),
            ids.allocate_source_token(),
        )
    };
    app.insert_resource(ActionCounterIds { producer, source })
        .insert_resource(CommandProducer(command_producer))
        .add_plugins(ActionCounterPlugin);
    let player = spawn_player(&mut app);
    app.world_mut()
        .entity_mut(player)
        .insert(ActionCounter::default());
    (app, player)
}

fn request_attack(app: &mut App, target: Entity, sequence: u64) {
    let attack = app
        .world()
        .resource::<ActorRuntime>()
        .request_ability("attack")
        .unwrap();
    let producer = app.world().resource::<CommandProducer>().0;
    write_event(app, target, ActorOrder { producer, sequence }, attack);
}

#[test]
fn extension_plugin_reads_effects_and_feedback_arrives_next_tick() {
    let (mut app, player) = player_app();

    // Tick 1: the action starts; ApplyEffects observes ActionExecuted same tick.
    request_attack(&mut app, player, 1);
    tick(&mut app);
    let counter = app.world().get::<ActionCounter>(player).unwrap();
    assert_eq!(counter.executed, 1);
    assert!(!counter.restricted);
    assert!(
        app.world()
            .get::<ActorInstance>(player)
            .unwrap()
            .action()
            .is_some()
    );

    // Tick 2: repeat the channel request to finish the current action.
    request_attack(&mut app, player, 2);
    tick(&mut app);
    assert_eq!(
        app.world().get::<ActionCounter>(player).unwrap().executed,
        1
    );

    // Tick 3: start a second action. ApplyEffects writes a CapabilityMessage,
    // which must not affect this tick but is handled on the next one.
    request_attack(&mut app, player, 3);
    tick(&mut app);
    let counter = app.world().get::<ActionCounter>(player).unwrap();
    assert_eq!(counter.executed, 2);
    assert!(counter.restricted);
    let actor = app.world().get::<ActorInstance>(player).unwrap();
    assert!(actor.action().is_some());
    let attack = app
        .world()
        .resource::<ActorRuntime>()
        .capability_id("attack")
        .unwrap();
    assert!(actor.has_capability(attack));

    // Tick 4: the queued permission update is collected and revokes attack.
    tick(&mut app);
    let actor = app.world().get::<ActorInstance>(player).unwrap();
    assert_eq!(actor.action(), None);
    assert!(!actor.has_capability(attack));
    assert!(
        app.world()
            .resource::<ActorEffects>()
            .diagnostics()
            .is_empty()
    );
}

#[derive(Resource, Default)]
struct DestroyFeedbackState {
    sent: bool,
}

fn feedback_from_apply_effects(
    target: Res<Target>,
    producer: Res<ProducerId>,
    source: Res<SourceId>,
    effects: Res<ActorEffects>,
    mut state: ResMut<DestroyFeedbackState>,
    mut events: MessageWriter<ActorMessage>,
    mut capabilities: MessageWriter<CapabilityMessage>,
) {
    if state.sent
        || !effects
            .effects()
            .contains(&(target.0, ActorEffect::Movement(MovementIntent::Run)))
    {
        return;
    }
    state.sent = true;
    events.write(ActorMessage {
        target: target.0,
        order: ActorOrder {
            producer: producer.0,
            sequence: 1,
        },
        event: ActorEvent::Stop,
    });
    capabilities.write(CapabilityMessage {
        target: target.0,
        order: ActorOrder {
            producer: producer.0,
            sequence: 2,
        },
        update: CapabilityUpdate::Remove(source.0),
    });
}

#[test]
fn despawned_actor_leaves_no_extension_feedback() {
    let mut app = base_app();
    let player = spawn_player(&mut app);
    let (producer, source) = {
        let mut ids = app.world_mut().resource_mut::<ExtensionIdAllocator>();
        (ids.allocate_producer(), ids.allocate_source_token())
    };
    app.insert_resource(Target(player))
        .insert_resource(ProducerId(producer))
        .insert_resource(SourceId(source))
        .init_resource::<DestroyFeedbackState>()
        .add_systems(
            FixedUpdate,
            feedback_from_apply_effects.in_set(ActorSet::ApplyEffects),
        );

    write_event(
        &mut app,
        player,
        ActorOrder {
            producer: 0,
            sequence: 1,
        },
        ActorEvent::Move,
    );
    tick(&mut app);
    assert!(
        app.world()
            .resource::<ActorEffects>()
            .effects()
            .contains(&(player, ActorEffect::Movement(MovementIntent::Run)))
    );

    app.world_mut().despawn(player);
    assert!(app.world().get::<ActorInstance>(player).is_none());
    tick(&mut app);
    let effects = app.world().resource::<ActorEffects>();
    assert!(effects.effects().is_empty());
    assert!(effects.diagnostics().is_empty());

    tick(&mut app);
    let effects = app.world().resource::<ActorEffects>();
    assert!(effects.effects().is_empty());
    assert!(effects.diagnostics().is_empty());
    assert!(app.world().get::<ActorInstance>(player).is_none());
}

#[cfg(all(feature = "parallel-dispatch", not(target_arch = "wasm32")))]
#[derive(Debug)]
struct ParallelOutcome {
    first_states: Vec<(MovementIntent, bool)>,
    second_states: Vec<(MovementIntent, bool)>,
    first_effects: Vec<(usize, ActorEffect)>,
    second_effects: Vec<(usize, ActorEffect)>,
    observed_runs: usize,
    feedback_sent: usize,
    parallel_tasks: Vec<usize>,
}

#[cfg(all(feature = "parallel-dispatch", not(target_arch = "wasm32")))]
#[derive(Resource, Default)]
struct ExtensionProbe {
    observed_runs: usize,
    feedback_sent: usize,
}

#[cfg(all(feature = "parallel-dispatch", not(target_arch = "wasm32")))]
#[derive(Resource, Clone, Copy)]
struct FeedbackProducer(u32);

#[cfg(all(feature = "parallel-dispatch", not(target_arch = "wasm32")))]
fn collect_move_all(
    mut sent: Local<bool>,
    actors: Query<Entity, With<ActorInstance>>,
    producer: Res<ProducerId>,
    mut messages: MessageWriter<ActorMessage>,
) {
    if *sent {
        return;
    }
    *sent = true;
    for entity in &actors {
        messages.write(ActorMessage {
            target: entity,
            order: ActorOrder {
                producer: producer.0,
                sequence: 1,
            },
            event: ActorEvent::Move,
        });
    }
}

#[cfg(all(feature = "parallel-dispatch", not(target_arch = "wasm32")))]
fn feedback_after_run(
    runtime: Res<ActorRuntime>,
    effects: Res<ActorEffects>,
    producer: Res<FeedbackProducer>,
    source: Res<SourceId>,
    mut probe: ResMut<ExtensionProbe>,
    mut capabilities: MessageWriter<CapabilityMessage>,
) {
    let walk = runtime.capability_id("walk").unwrap();
    for &(entity, effect) in effects.effects() {
        if effect != ActorEffect::Movement(MovementIntent::Run) {
            continue;
        }
        probe.observed_runs += 1;
        probe.feedback_sent += 1;
        capabilities.write(CapabilityMessage {
            target: entity,
            order: ActorOrder {
                producer: producer.0,
                sequence: 2,
            },
            update: CapabilityUpdate::Set(
                source.0,
                PermissionSource {
                    block_capabilities: vec![walk],
                    ..Default::default()
                },
            ),
        });
    }
}

#[cfg(all(feature = "parallel-dispatch", not(target_arch = "wasm32")))]
fn mapped_effects(app: &App, actors: &[Entity]) -> Vec<(usize, ActorEffect)> {
    app.world()
        .resource::<ActorEffects>()
        .effects()
        .iter()
        .map(|&(entity, effect)| {
            let index = actors
                .iter()
                .position(|&actor| actor == entity)
                .expect("effect belongs to a tracked actor");
            (index, effect)
        })
        .collect()
}

#[cfg(all(feature = "parallel-dispatch", not(target_arch = "wasm32")))]
fn actor_states(app: &App, actors: &[Entity]) -> Vec<(MovementIntent, bool)> {
    let runtime = app.world().resource::<ActorRuntime>();
    let walk = runtime.capability_id("walk").unwrap();
    actors
        .iter()
        .map(|&entity| {
            let actor = app.world().get::<ActorInstance>(entity).unwrap();
            (actor.movement(), actor.has_capability(walk))
        })
        .collect()
}

#[cfg(all(feature = "parallel-dispatch", not(target_arch = "wasm32")))]
fn run_parallel_extension(mode: ActorDispatchMode) -> ParallelOutcome {
    ComputeTaskPool::get_or_init(|| TaskPoolBuilder::new().num_threads(3).build());
    let mut app = base_app();
    app.insert_resource(mode);
    let actors: Vec<Entity> = (0..4).map(|_| spawn_player(&mut app)).collect();
    let (command_producer, feedback_producer, source) = {
        let mut ids = app.world_mut().resource_mut::<ExtensionIdAllocator>();
        (
            ids.allocate_producer(),
            ids.allocate_producer(),
            ids.allocate_source_token(),
        )
    };
    app.insert_resource(ProducerId(command_producer))
        .insert_resource(FeedbackProducer(feedback_producer))
        .insert_resource(SourceId(source))
        .init_resource::<ExtensionProbe>()
        .add_systems(FixedUpdate, collect_move_all.in_set(ActorSet::Collect))
        .add_systems(
            FixedUpdate,
            feedback_after_run.in_set(ActorSet::ApplyEffects),
        );

    tick(&mut app);
    let first_states = actor_states(&app, &actors);
    let first_effects = mapped_effects(&app, &actors);
    let first_parallel_tasks = app.world().resource::<ActorEffects>().parallel_tasks();

    tick(&mut app);
    let second_states = actor_states(&app, &actors);
    let second_effects = mapped_effects(&app, &actors);
    let second_parallel_tasks = app.world().resource::<ActorEffects>().parallel_tasks();
    let probe = app.world().resource::<ExtensionProbe>();

    ParallelOutcome {
        first_states,
        second_states,
        first_effects,
        second_effects,
        observed_runs: probe.observed_runs,
        feedback_sent: probe.feedback_sent,
        parallel_tasks: vec![first_parallel_tasks, second_parallel_tasks],
    }
}

#[cfg(all(feature = "parallel-dispatch", not(target_arch = "wasm32")))]
#[test]
fn extension_behavior_is_identical_under_serial_and_parallel_dispatch() {
    let serial = run_parallel_extension(ActorDispatchMode::Serial);
    let parallel = run_parallel_extension(ActorDispatchMode::Parallel { min_actors: 2 });

    assert_eq!(serial.first_states, parallel.first_states);
    assert_eq!(serial.second_states, parallel.second_states);
    assert_eq!(serial.first_effects, parallel.first_effects);
    assert_eq!(serial.second_effects, parallel.second_effects);
    assert_eq!(serial.observed_runs, parallel.observed_runs);
    assert_eq!(serial.feedback_sent, parallel.feedback_sent);
    assert_eq!(serial.observed_runs, 4);
    assert_eq!(serial.feedback_sent, 4);
    assert!(
        serial
            .first_states
            .iter()
            .all(|&(movement, walk)| { movement == MovementIntent::Run && walk })
    );
    assert!(
        serial
            .second_states
            .iter()
            .all(|&(movement, walk)| { movement == MovementIntent::Idle && !walk })
    );
    assert_eq!(serial.parallel_tasks, [0, 0]);
    assert!(parallel.parallel_tasks.iter().all(|&tasks| tasks > 1));
}

#[test]
fn actor_producer_and_dynamic_source_token_namespaces_are_deterministic() {
    let mut producer = ActorProducer::new(7);
    assert_eq!(producer.id(), 7);
    assert_eq!(producer.sequence(), 0);
    assert_eq!(
        producer.next_order(),
        ActorOrder {
            producer: 7,
            sequence: 0
        }
    );
    assert_eq!(
        producer.next_order(),
        ActorOrder {
            producer: 7,
            sequence: 1
        }
    );
    assert_eq!(producer.sequence(), 2);

    let mut allocator = ExtensionIdAllocator::default();
    assert_eq!(allocator.allocate_source_token(), SourceToken(0));
    let mut first = allocator.allocate_source_token_allocator();
    let mut second = allocator.allocate_source_token_allocator();
    let individual = allocator.allocate_source_token();
    assert_eq!(first.remaining(), 1 << 32);
    let a = first.allocate();
    let b = first.allocate();
    assert_eq!((a, b), (SourceToken(1 << 32), SourceToken((1 << 32) + 1)));
    assert_eq!(first.remaining(), (1 << 32) - 2);
    assert_eq!(second.allocate(), SourceToken(2 << 32));
    assert_eq!(individual, SourceToken(3 << 32));
    assert!(!first.is_exhausted());
}
