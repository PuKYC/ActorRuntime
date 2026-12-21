use super::*;

fn assert_isolated(actor: &ActorInstance, cause: &str) {
    assert_eq!(actor.fault(), Some(cause));
    assert!(actor.snapshot.is_none());
    assert!(actor.sources.is_empty());
    assert_eq!(actor.movement(), MovementIntent::Idle);
    assert_eq!(actor.action(), None);
    assert_eq!(actor.modifiers(), MovementModifiers::default());
}

#[test]
fn removing_and_reinserting_the_same_runtime_does_not_revive_actors() {
    for tick_without_runtime in [false, true] {
        let mut app = app(prototype().unwrap());
        let armed = spawn(app.world_mut(), "player");
        let idle = spawn(app.world_mut(), "player");
        let arm = app
            .world()
            .resource::<ActorRuntime>()
            .custom_event("demo.timer", 0)
            .unwrap();
        source(
            &mut app,
            armed,
            0,
            PermissionSource {
                modifiers: MovementModifiers {
                    speed_multiplier: 0.5,
                    movement_locked: false,
                },
                ..Default::default()
            },
        );
        let attack = app
            .world()
            .resource::<ActorRuntime>()
            .request_ability("attack")
            .unwrap();
        event(&mut app, armed, 0, arm);
        event(&mut app, armed, 1, ActorEvent::Move);
        event(&mut app, armed, 2, attack);
        fixed(&mut app);
        let actor = app.world().get::<ActorInstance>(armed).unwrap();
        assert_eq!(actor.movement(), MovementIntent::Run);
        assert!(actor.action().is_some());
        assert_eq!(actor.modifiers().speed_multiplier, 0.5);
        assert_eq!(
            app.world().resource::<ActorEffects>().pending_timers(armed),
            2
        );

        let runtime = app.world_mut().remove_resource::<ActorRuntime>().unwrap();
        for entity in [armed, idle] {
            assert_isolated(
                app.world().get::<ActorInstance>(entity).unwrap(),
                RUNTIME_DISCARDED,
            );
            assert_eq!(
                app.world()
                    .resource::<ActorEffects>()
                    .pending_timers(entity),
                0
            );
        }
        assert!(app.world().resource::<ActorEffects>().effects().is_empty());
        if tick_without_runtime {
            event(&mut app, armed, 0, arm);
            fixed(&mut app);
        }
        let signal = runtime.custom_event("demo.timer", 3).unwrap();
        app.insert_resource(runtime);
        let fresh = spawn(app.world_mut(), "player");
        event(&mut app, armed, 0, signal);
        event(&mut app, fresh, 0, signal);
        fixed(&mut app);
        assert_eq!(
            app.world().resource::<ActorEffects>().effects(),
            &[(fresh, ActorEffect::Signal(3))]
        );
        assert_isolated(
            app.world().get::<ActorInstance>(armed).unwrap(),
            RUNTIME_DISCARDED,
        );
        fixed(&mut app);
        assert!(app.world().resource::<ActorEffects>().effects().is_empty());
    }
}

#[test]
fn replacing_runtime_after_timer_extraction_discards_old_work() {
    #[derive(Component)]
    struct CustomDisabled;

    let mut app = app(coordination_probe());
    app.world_mut()
        .register_disabling_component::<CustomDisabled>();
    let retired = spawn(app.world_mut(), "probe");
    app.world_mut().entity_mut(retired).insert(CustomDisabled);
    assert_eq!(
        app.world()
            .resource::<ActorEffects>()
            .pending_timers(retired),
        1
    );
    app.add_systems(
        FixedUpdate,
        (move |world: &mut World| {
            if world.resource::<ActorEffects>().tick() != 1 {
                return;
            }
            let work = &world.resource::<Inbox>().work;
            assert!(
                work.iter()
                    .any(|item| matches!(item, Work::Initial(..)) && item.target() == retired)
            );
            assert!(
                work.iter()
                    .any(|item| matches!(item, Work::Timer(..)) && item.target() == retired)
            );
            world.insert_resource(coordination_probe());
            assert_isolated(
                world.get::<ActorInstance>(retired).unwrap(),
                RUNTIME_DISCARDED,
            );
            assert_eq!(world.resource::<ActorEffects>().pending_timers(retired), 0);
        })
        .after(ActorSet::UpdateCapabilities)
        .before(ActorSet::Dispatch),
    );
    fixed(&mut app);
    assert!(app.world().resource::<ActorEffects>().effects().is_empty());

    let fresh = spawn(app.world_mut(), "probe");
    fixed(&mut app);
    assert_eq!(
        app.world().resource::<ActorEffects>().effects(),
        &[
            (fresh, ActorEffect::Movement(MovementIntent::Swim)),
            (fresh, ActorEffect::Signal(1))
        ]
    );
}

#[test]
fn taking_an_actor_unloads_it_even_when_reinserted() {
    for same_entity in [false, true] {
        let mut app = app(coordination_probe());
        let original = spawn(app.world_mut(), "probe");
        let control = spawn(app.world_mut(), "probe");
        assert_eq!(
            app.world()
                .resource::<ActorEffects>()
                .pending_timers(original),
            1
        );
        let world = app.world_mut();
        let taken = world.entity_mut(original).take::<ActorInstance>().unwrap();
        assert_isolated(&taken, ACTOR_DETACHED);
        assert_eq!(world.resource::<ActorEffects>().pending_timers(original), 0);
        let destination = if same_entity {
            world.entity_mut(original).insert(taken).id()
        } else {
            world.spawn(taken).id()
        };
        let pulse = world
            .resource::<ActorRuntime>()
            .custom_event("pulse", 0)
            .unwrap();
        event(&mut app, destination, 0, pulse);
        fixed(&mut app);
        assert_isolated(
            app.world().get::<ActorInstance>(destination).unwrap(),
            ACTOR_DETACHED,
        );
        assert_eq!(
            app.world().resource::<ActorEffects>().effects(),
            &[
                (control, ActorEffect::Movement(MovementIntent::Swim)),
                (control, ActorEffect::Signal(1))
            ]
        );
    }
}

#[test]
fn spawn_observer_cannot_publish_startup_work_after_runtime_removal() {
    let mut app = app(coordination_probe());
    app.add_observer(|_: On<Add, ActorInstance>, mut commands: Commands| {
        commands.queue(|world: &mut World| {
            let runtime = world.remove_resource::<ActorRuntime>().unwrap();
            world.insert_resource(runtime);
        });
    });
    let entity = spawn(app.world_mut(), "probe");
    assert_isolated(
        app.world().get::<ActorInstance>(entity).unwrap(),
        RUNTIME_DISCARDED,
    );
    let output = app.world().resource::<ActorEffects>();
    assert_eq!(output.pending_timers(entity), 0);
    assert!(output.initial.is_empty());
    fixed(&mut app);
    assert!(app.world().resource::<ActorEffects>().effects().is_empty());
}

#[test]
fn discarding_a_duplicate_resource_leaves_installed_actors_live() {
    let mut app = app(coordination_probe());
    let live = spawn(app.world_mut(), "probe");
    let duplicate = coordination_probe();
    assert!(
        !app.world()
            .get::<ActorInstance>(live)
            .unwrap()
            .is_active(&duplicate, StateKey(4))
    );
    let rejected = app.world_mut().spawn(duplicate).id();
    assert!(app.world().get::<ActorRuntime>(rejected).is_none());
    assert_eq!(
        app.world().get::<ActorInstance>(live).unwrap().fault(),
        None
    );
    assert_eq!(
        app.world().resource::<ActorEffects>().pending_timers(live),
        1
    );
    fixed(&mut app);
    assert_eq!(
        app.world().resource::<ActorEffects>().effects(),
        &[
            (live, ActorEffect::Movement(MovementIntent::Swim)),
            (live, ActorEffect::Signal(1))
        ]
    );
}

fn exercise_recycling_after_timer_extraction(mode: ActorDispatchMode, parallel: bool) {
    use ActorEffect::Signal;

    let mut app = app(prototype().unwrap());
    app.insert_resource(mode);
    let retired = spawn(app.world_mut(), "player");
    let other = spawn(app.world_mut(), "player");
    let replacement =
        Entity::from_index_and_generation(retired.index(), retired.generation().after_versions(1));
    let runtime = app.world().resource::<ActorRuntime>();
    let player = runtime.archetype_id("player").unwrap();
    let arm = runtime.custom_event("demo.timer", 4).unwrap(); // Two at +2, one at +4.
    let stale = runtime.custom_event("demo.timer", 3).unwrap();
    app.add_systems(
        FixedUpdate,
        (move |world: &mut World| {
            if world.resource::<ActorEffects>().tick() != 3 {
                return;
            }
            let extracted = world
                .resource::<Inbox>()
                .work
                .iter()
                .filter(|item| matches!(item, Work::Timer(..)) && item.target() == retired)
                .count();
            assert_eq!(extracted, 2);
            let recycled = world.despawn_no_free(retired).unwrap();
            assert_eq!(recycled, replacement);
            // Create a fresh actor through the normal initialization path, but
            // use the exact ID returned by Bevy instead of allocator reuse.
            spawn_actor_with(world, player, |world, actor| {
                world.spawn_at(recycled, actor).unwrap().id()
            })
            .unwrap();
        })
        .after(ActorSet::UpdateCapabilities)
        .before(ActorSet::Dispatch),
    );
    event(&mut app, retired, 0, arm);
    event(&mut app, other, 0, arm);
    fixed(&mut app);
    assert_eq!(
        app.world()
            .resource::<ActorEffects>()
            .pending_timers(retired),
        3
    );
    fixed(&mut app);

    event(&mut app, retired, 0, stale);
    event(&mut app, replacement, 0, arm);
    fixed(&mut app);
    let world = app.world();
    let output = world.resource::<ActorEffects>();
    assert_eq!(output.parallel_tasks() > 1, parallel);
    assert!(world.get::<ActorInstance>(retired).is_none());
    assert_eq!(
        world.get::<ActorInstance>(replacement).unwrap().fault(),
        None
    );
    assert_eq!(output.pending_timers(retired), 0);
    assert_eq!(output.pending_timers(replacement), 3);
    assert_eq!(output.effects(), &[(other, Signal(5)), (other, Signal(6))]);
    assert!(output.diagnostics().is_empty());

    fixed(&mut app);
    assert!(app.world().resource::<ActorEffects>().effects().is_empty());
    fixed(&mut app);
    let mut expected = [
        (other, Signal(7)),
        (replacement, Signal(5)),
        (replacement, Signal(6)),
    ];
    expected.sort_by_key(|&(entity, _)| entity);
    assert_eq!(app.world().resource::<ActorEffects>().effects(), &expected);
    fixed(&mut app);
    fixed(&mut app);
    let output = app.world().resource::<ActorEffects>();
    assert_eq!(output.effects(), &[(replacement, Signal(7))]);
    assert_eq!(output.pending_timers(replacement), 0);
}

#[test]
fn recycled_actor_cannot_consume_old_generation_work() {
    exercise_recycling_after_timer_extraction(ActorDispatchMode::Serial, false);
}

#[cfg(all(feature = "parallel-dispatch", not(target_arch = "wasm32")))]
#[test]
fn recycled_actor_cannot_consume_old_generation_work_in_parallel() {
    use bevy::tasks::{ComputeTaskPool, TaskPoolBuilder};

    ComputeTaskPool::get_or_init(|| TaskPoolBuilder::new().num_threads(3).build());
    exercise_recycling_after_timer_extraction(ActorDispatchMode::Parallel { min_actors: 2 }, true);
}
