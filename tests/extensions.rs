use std::time::Duration;

use actor_runtime::prelude::*;
use actor_runtime::prototype;

#[derive(Resource, Default)]
struct OrderLog(Vec<&'static str>);

#[derive(Resource, Clone, Copy)]
struct Target(Entity);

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
    assert!(effects.effects().iter().any(|&(_, effect)| {
        effect == ActorEffect::Movement(MovementIntent::Run)
    }));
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
    let mut app = App::new();
    app.insert_resource(prototype().unwrap())
        .insert_resource(RuntimeSettings {
            fixed_timestep: Duration::from_millis(10),
            ..Default::default()
        })
        .add_plugins(ActorRuntimePlugin);
    let archetype = app
        .world()
        .resource::<ActorRuntime>()
        .archetype_id("player")
        .unwrap();
    let player = spawn_actor(app.world_mut(), archetype).unwrap();
    app.insert_resource(Target(player));
    app.init_resource::<OrderLog>();
    app.add_systems(
        FixedUpdate,
        mark_pre.in_set(ActorSet::PreCollect),
    )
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

    app.world_mut().run_schedule(FixedUpdate);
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

#[derive(Component, Default)]
struct ActionCounter {
    executed: u64,
    restricted: bool,
}

fn count_actions(
    runtime: Res<ActorRuntime>,
    effects: Res<ActorEffects>,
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
                    producer: 7,
                    sequence: 1,
                },
                update: CapabilityUpdate::Set(
                    SourceToken(42),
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
        app.add_systems(
            FixedUpdate,
            count_actions.in_set(ActorSet::ApplyEffects),
        );
    }
}

fn player_app() -> (App, Entity) {
    let mut app = App::new();
    app.insert_resource(prototype().unwrap())
        .insert_resource(RuntimeSettings {
            fixed_timestep: Duration::from_millis(10),
            ..Default::default()
        })
        .add_plugins((ActorRuntimePlugin, ActionCounterPlugin));
    let archetype = app
        .world()
        .resource::<ActorRuntime>()
        .archetype_id("player")
        .unwrap();
    let player = spawn_actor(app.world_mut(), archetype).unwrap();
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
    app.world_mut()
        .write_message(ActorMessage {
            target,
            order: ActorOrder {
                producer: 1,
                sequence,
            },
            event: attack,
        })
        .unwrap();
}

#[test]
fn extension_plugin_reads_effects_and_feedback_arrives_next_tick() {
    let (mut app, player) = player_app();

    // Tick 1: the action starts; ApplyEffects observes ActionExecuted same tick.
    request_attack(&mut app, player, 1);
    app.world_mut().run_schedule(FixedUpdate);
    let counter = app.world().get::<ActionCounter>(player).unwrap();
    assert_eq!(counter.executed, 1);
    assert!(!counter.restricted);
    assert!(app.world().get::<ActorInstance>(player).unwrap().action().is_some());

    // Tick 2: repeat the channel request to finish the current action.
    request_attack(&mut app, player, 2);
    app.world_mut().run_schedule(FixedUpdate);
    assert_eq!(
        app.world().get::<ActionCounter>(player).unwrap().executed,
        1
    );

    // Tick 3: start a second action. ApplyEffects writes a CapabilityMessage,
    // which must not affect this tick but is handled on the next one.
    request_attack(&mut app, player, 3);
    app.world_mut().run_schedule(FixedUpdate);
    let counter = app.world().get::<ActionCounter>(player).unwrap();
    assert_eq!(counter.executed, 2);
    assert!(counter.restricted);
    let actor = app.world().get::<ActorInstance>(player).unwrap();
    assert!(actor.action().is_some());
    assert!(actor.has_capability(app.world().resource::<ActorRuntime>().capability_id("attack").unwrap()));

    // Tick 4: the queued permission update is collected and revokes attack.
    app.world_mut().run_schedule(FixedUpdate);
    let actor = app.world().get::<ActorInstance>(player).unwrap();
    assert_eq!(actor.action(), None);
    assert!(!actor.has_capability(app.world().resource::<ActorRuntime>().capability_id("attack").unwrap()));
    assert!(app.world().resource::<ActorEffects>().diagnostics().is_empty());
}
