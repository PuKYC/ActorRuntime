use std::time::Duration;

use actor_runtime::prelude::*;
use bevy::prelude::*;

const TIMESTEP: Duration = Duration::from_millis(10);

fn on_idle(_: &ActionArgs<'_>, writer: &mut ActionWriter<'_, '_>) -> Result<(), &'static str> {
    writer.movement(MovementIntent::Swim);
    writer.signal(10);
    Ok(())
}

fn on_run(_: &ActionArgs<'_>, writer: &mut ActionWriter<'_, '_>) -> Result<(), &'static str> {
    writer.movement(MovementIntent::Run);
    Ok(())
}

fn on_dead(_: &ActionArgs<'_>, writer: &mut ActionWriter<'_, '_>) -> Result<(), &'static str> {
    writer.movement(MovementIntent::Idle);
    Ok(())
}

fn pulse(_: &ActionArgs<'_>, writer: &mut ActionWriter<'_, '_>) -> Result<(), &'static str> {
    writer.signal(20);
    Ok(())
}

fn fail(_: &ActionArgs<'_>, _: &mut ActionWriter<'_, '_>) -> Result<(), &'static str> {
    Err("intentional action failure")
}

fn runtime() -> ActorRuntime {
    ActorBuilder::new("probe")
        .capability("walk")
        .event("actor.die")
        .event("actor.revive")
        .event("move")
        .event("stop")
        .event("boom")
        .event("pulse")
        .state(StateBuilder::compound("probe", "probe.alive"))
        .state(StateBuilder::parallel("probe.alive").parent("probe"))
        .state(
            StateBuilder::atomic("probe.dead")
                .parent("probe")
                .entry(on_dead),
        )
        .state(StateBuilder::compound("region", "idle").parent("probe.alive"))
        .state(StateBuilder::atomic("idle").parent("region").entry(on_idle))
        .state(
            StateBuilder::atomic("run")
                .parent("region")
                .requires(["walk"])
                .fallback("idle")
                .entry(on_run),
        )
        .transition(
            TransitionBuilder::event("die", "probe.alive", "actor.die").target("probe.dead"),
        )
        .transition(
            TransitionBuilder::event("revive", "probe.dead", "actor.revive").target("probe.alive"),
        )
        .transition(TransitionBuilder::event("move", "idle", "move").target("run"))
        .transition(TransitionBuilder::event("stop", "run", "stop").target("idle"))
        .transition(TransitionBuilder::event("boom", "idle", "boom").action(fail))
        .transition(TransitionBuilder::event("pulse", "idle", "pulse").action(pulse))
        .archetype(
            ArchetypeBuilder::new("walker")
                .grant_capabilities(["walk"])
                .grant_states(["run"]),
        )
        .build()
        .expect("lifecycle test runtime")
}

fn app() -> App {
    let mut app = App::new();
    app.insert_resource(runtime())
        .insert_resource(RuntimeSettings {
            fixed_timestep: TIMESTEP,
            ..Default::default()
        })
        .add_plugins(ActorRuntimePlugin);
    app
}

fn tick(app: &mut App) {
    app.world_mut().run_schedule(FixedUpdate);
}

fn spawn_actor_in(app: &mut App, archetype: &str) -> Entity {
    let id = app
        .world()
        .resource::<ActorRuntime>()
        .archetype_id(archetype)
        .unwrap();
    spawn_actor(app.world_mut(), id).unwrap()
}

fn write_event(app: &mut App, target: Entity, sequence: u64, name: &str) {
    let event = match name {
        "move" => ActorEvent::Move,
        "stop" => ActorEvent::Stop,
        "boom" => app
            .world()
            .resource::<ActorRuntime>()
            .custom_event("boom", 0)
            .unwrap(),
        "pulse" => app
            .world()
            .resource::<ActorRuntime>()
            .custom_event("pulse", 0)
            .unwrap(),
        "die" => ActorEvent::Die,
        "revive" => ActorEvent::Revive,
        other => panic!("unknown test event {other}"),
    };
    app.world_mut()
        .write_message(ActorMessage {
            target,
            order: ActorOrder {
                producer: 0,
                sequence,
            },
            event,
        })
        .unwrap();
}

fn effects(app: &App) -> &[(Entity, ActorEffect)] {
    app.world().resource::<ActorEffects>().effects()
}

#[derive(Resource, Default)]
struct SpawnSlot(Option<Entity>);

#[derive(Resource, Default)]
struct SpawnRequest(bool);

fn spawn_in_pre_collect(world: &mut World) {
    if !world.resource::<SpawnRequest>().0 || world.resource::<SpawnSlot>().0.is_some() {
        return;
    }
    let archetype = world
        .resource::<ActorRuntime>()
        .archetype_id("walker")
        .unwrap();
    let entity = spawn_actor(world, archetype).unwrap();
    world.resource_mut::<SpawnSlot>().0 = Some(entity);
}

#[test]
fn pre_collect_spawn_publishes_initial_notifications_on_the_next_tick() {
    let mut app = app();
    app.init_resource::<SpawnSlot>()
        .insert_resource(SpawnRequest(true))
        .add_systems(
            FixedUpdate,
            spawn_in_pre_collect.in_set(ActorSet::PreCollect),
        );

    tick(&mut app);
    let entity = app.world().resource::<SpawnSlot>().0.unwrap();
    assert_eq!(app.world().resource::<ActorEffects>().tick(), 1);
    assert!(effects(&app).is_empty());
    assert!(app.world().get::<ActorInstance>(entity).is_some());

    tick(&mut app);
    assert_eq!(
        effects(&app),
        &[
            (entity, ActorEffect::Movement(MovementIntent::Swim)),
            (entity, ActorEffect::Signal(10)),
        ]
    );
}

fn spawn_and_move_in_collect(world: &mut World) {
    if !world.resource::<SpawnRequest>().0 || world.resource::<SpawnSlot>().0.is_some() {
        return;
    }
    let archetype = world
        .resource::<ActorRuntime>()
        .archetype_id("walker")
        .unwrap();
    let entity = spawn_actor(world, archetype).unwrap();
    world.resource_mut::<SpawnSlot>().0 = Some(entity);
    world
        .write_message(ActorMessage {
            target: entity,
            order: ActorOrder {
                producer: 0,
                sequence: 1,
            },
            event: ActorEvent::Move,
        })
        .unwrap();
}

#[test]
fn collect_spawn_with_immediate_message_orders_initial_before_behavior() {
    let mut app = app();
    app.init_resource::<SpawnSlot>()
        .insert_resource(SpawnRequest(true))
        .add_systems(
            FixedUpdate,
            spawn_and_move_in_collect.in_set(ActorSet::Collect),
        );

    tick(&mut app);
    let entity = app.world().resource::<SpawnSlot>().0.unwrap();
    // Neither the initial notification nor the same-tick message leaks into
    // the creation tick.
    assert!(effects(&app).is_empty());
    assert_eq!(
        app.world().get::<ActorInstance>(entity).unwrap().movement(),
        MovementIntent::Swim
    );

    tick(&mut app);
    assert_eq!(
        effects(&app),
        &[
            (entity, ActorEffect::Movement(MovementIntent::Swim)),
            (entity, ActorEffect::Signal(10)),
            (entity, ActorEffect::Movement(MovementIntent::Run)),
        ]
    );
    assert_eq!(
        app.world().get::<ActorInstance>(entity).unwrap().movement(),
        MovementIntent::Run
    );
    assert!(
        app.world()
            .resource::<ActorEffects>()
            .diagnostics()
            .is_empty()
    );
}

fn spawn_in_collect_and_destroy_in_apply(world: &mut World) {
    if world.resource::<SpawnRequest>().0 && world.resource::<SpawnSlot>().0.is_none() {
        let archetype = world
            .resource::<ActorRuntime>()
            .archetype_id("walker")
            .unwrap();
        let entity = spawn_actor(world, archetype).unwrap();
        world.resource_mut::<SpawnSlot>().0 = Some(entity);
    }
    if world.resource::<SpawnRequest>().0
        && world.resource::<SpawnSlot>().0.is_some()
        && world.resource::<ActorEffects>().tick() >= 2
    {
        let entity = world.resource::<SpawnSlot>().0.unwrap();
        world
            .write_message(ActorMessage {
                target: entity,
                order: ActorOrder {
                    producer: 0,
                    sequence: 9,
                },
                event: ActorEvent::Move,
            })
            .unwrap();
        assert!(world.despawn(entity));
        world.resource_mut::<SpawnRequest>().0 = false;
    }
}

#[derive(Component)]
struct ExtensionData {
    ticks: u32,
}

#[test]
fn apply_effects_destroy_discards_residual_effects_and_extension_data() {
    let mut app = app();
    app.init_resource::<SpawnSlot>()
        .insert_resource(SpawnRequest(true))
        .add_systems(
            FixedUpdate,
            spawn_in_collect_and_destroy_in_apply.after(ActorSet::ApplyEffects),
        );

    tick(&mut app);
    let entity = app.world().resource::<SpawnSlot>().0.unwrap();
    app.world_mut()
        .entity_mut(entity)
        .insert(ExtensionData { ticks: 0 });

    tick(&mut app);
    // The actor was spawned during tick 1, so tick 2 begins with its initial
    // effects; destroying it in ApplyEffects must remove those residuals.
    assert!(app.world().get::<ActorInstance>(entity).is_none());
    assert!(app.world().get::<ExtensionData>(entity).is_none());
    assert!(effects(&app).is_empty());

    tick(&mut app);
    assert!(effects(&app).is_empty());
    assert!(
        app.world()
            .resource::<ActorEffects>()
            .diagnostics()
            .is_empty()
    );
}

#[test]
fn death_and_revive_preserve_extension_components() {
    let mut app = app();
    let entity = spawn_actor_in(&mut app, "walker");
    app.world_mut()
        .entity_mut(entity)
        .insert(ExtensionData { ticks: 7 });
    tick(&mut app); // Publish spawn notifications.

    write_event(&mut app, entity, 1, "die");
    tick(&mut app);
    let actor = app.world().get::<ActorInstance>(entity).unwrap();
    assert_eq!(actor.fault(), None);
    assert_eq!(app.world().get::<ExtensionData>(entity).unwrap().ticks, 7);
    assert!(
        actor.is_active(
            app.world().resource::<ActorRuntime>(),
            app.world()
                .resource::<ActorRuntime>()
                .state_key("probe.dead")
                .unwrap()
        )
    );

    write_event(&mut app, entity, 2, "revive");
    tick(&mut app);
    let actor = app.world().get::<ActorInstance>(entity).unwrap();
    assert_eq!(actor.fault(), None);
    assert_eq!(app.world().get::<ExtensionData>(entity).unwrap().ticks, 7);
    assert_eq!(actor.movement(), MovementIntent::Swim);
}

fn tick_extensions(
    actors: Query<(Entity, &ActorInstance), With<ExtensionData>>,
    mut data: Query<&mut ExtensionData>,
) {
    for (entity, actor) in &actors {
        if actor.fault().is_none() {
            data.get_mut(entity).unwrap().ticks += 1;
        }
    }
}

#[test]
fn isolated_actor_stops_dispatched_work_and_extensions_must_filter_faults() {
    let mut app = app();
    app.add_systems(FixedUpdate, tick_extensions.in_set(ActorSet::Simulate));
    let entity = spawn_actor_in(&mut app, "walker");
    app.world_mut()
        .entity_mut(entity)
        .insert(ExtensionData { ticks: 0 });
    tick(&mut app); // Initial notifications; extension tick 1.
    assert_eq!(app.world().get::<ExtensionData>(entity).unwrap().ticks, 1);

    write_event(&mut app, entity, 1, "boom");
    tick(&mut app);
    let actor = app.world().get::<ActorInstance>(entity).unwrap();
    let fault = actor.fault().expect("action failure isolates the actor");
    assert!(fault.contains("intentional action failure"), "{fault}");
    assert_eq!(actor.movement(), MovementIntent::Idle);
    assert_eq!(actor.action(), None);
    assert!(actor.modifiers() == MovementModifiers::default());
    assert_eq!(app.world().get::<ExtensionData>(entity).unwrap().ticks, 1);
    assert!(
        app.world()
            .resource::<ActorEffects>()
            .diagnostics()
            .iter()
            .any(|(target, detail)| *target == entity && detail == fault)
    );

    write_event(&mut app, entity, 2, "pulse");
    tick(&mut app);
    assert_eq!(app.world().get::<ExtensionData>(entity).unwrap().ticks, 1);
    assert!(effects(&app).is_empty());
    assert!(
        app.world()
            .resource::<ActorEffects>()
            .diagnostics()
            .is_empty()
    );
}

#[test]
fn removed_actor_instance_stops_core_work_while_extension_data_is_host_owned() {
    let mut app = app();
    let entity = spawn_actor_in(&mut app, "walker");
    app.world_mut()
        .entity_mut(entity)
        .insert(ExtensionData { ticks: 3 });
    tick(&mut app); // Initial notifications.

    app.world_mut().entity_mut(entity).remove::<ActorInstance>();
    // Core never owns or mutates extension components. The host must remove
    // them (or despawn the entity) when unloading an actor.
    assert_eq!(app.world().get::<ExtensionData>(entity).unwrap().ticks, 3);

    write_event(&mut app, entity, 1, "pulse");
    tick(&mut app);
    assert!(effects(&app).is_empty());
    assert!(
        app.world()
            .resource::<ActorEffects>()
            .diagnostics()
            .is_empty()
    );
    assert_eq!(app.world().get::<ExtensionData>(entity).unwrap().ticks, 3);

    app.world_mut().entity_mut(entity).despawn();
    assert!(app.world().get::<ExtensionData>(entity).is_none());
}

#[test]
fn spawn_observer_can_remove_extension_data_on_discard() {
    let mut app = app();
    app.add_observer(
        |trigger: On<Remove, ActorInstance>, mut commands: Commands| {
            commands.entity(trigger.entity).remove::<ExtensionData>();
        },
    );
    let entity = spawn_actor_in(&mut app, "walker");
    app.world_mut()
        .entity_mut(entity)
        .insert(ExtensionData { ticks: 1 });
    tick(&mut app);

    app.world_mut().entity_mut(entity).remove::<ActorInstance>();
    // Observers run in the deferred command queue; flush it before asserting.
    app.world_mut().flush();
    assert!(app.world().get::<ExtensionData>(entity).is_none());
}
