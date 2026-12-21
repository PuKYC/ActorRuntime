//! Example extension plugin built only on the public runtime API.
//! Run with `cargo run --example custom_plugin`.

use std::time::Duration;

use actor_runtime::prelude::*;
use actor_runtime::prototype;
use bevy::prelude::*;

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

struct ActionCounterPlugin;

impl Plugin for ActionCounterPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(FixedUpdate, count_actions.in_set(ActorSet::ApplyEffects));
    }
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
            // Written in ApplyEffects, so the runtime applies this on the next
            // fixed tick rather than mutating the actor during dispatch.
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

fn main() {
    let mut app = App::new();
    app.insert_resource(prototype().expect("prototype compiles"))
        .insert_resource(RuntimeSettings {
            fixed_timestep: Duration::from_millis(10),
            ..Default::default()
        })
        .add_plugins(ActorRuntimePlugin);

    // The host allocates identifier ranges centrally while building the app.
    let (command_producer, plugin_producer, plugin_source) = {
        let mut ids = app.world_mut().resource_mut::<ExtensionIdAllocator>();
        (
            ids.allocate_producer(),
            ids.allocate_producer(),
            ids.allocate_source_token(),
        )
    };
    app.insert_resource(ActionCounterIds {
        producer: plugin_producer,
        source: plugin_source,
    })
    .add_plugins(ActionCounterPlugin);

    let archetype = app
        .world()
        .resource::<ActorRuntime>()
        .archetype_id("player")
        .expect("player archetype");
    let player = spawn_actor(app.world_mut(), archetype).expect("player spawns");
    app.world_mut()
        .entity_mut(player)
        .insert(ActionCounter::default());

    let attack = app
        .world()
        .resource::<ActorRuntime>()
        .request_ability("attack")
        .expect("attack ability");
    app.world_mut()
        .write_message(ActorMessage {
            target: player,
            order: ActorOrder {
                producer: command_producer,
                sequence: 1,
            },
            event: attack,
        })
        .unwrap();
    fixed(&mut app);

    app.world_mut()
        .write_message(ActorMessage {
            target: player,
            order: ActorOrder {
                producer: command_producer,
                sequence: 2,
            },
            event: attack,
        })
        .unwrap();
    fixed(&mut app);

    app.world_mut()
        .write_message(ActorMessage {
            target: player,
            order: ActorOrder {
                producer: command_producer,
                sequence: 3,
            },
            event: attack,
        })
        .unwrap();
    fixed(&mut app);
    let counter = app.world().get::<ActionCounter>(player).unwrap();
    println!(
        "after two actions: executed={}, restricted={}, action={:?}",
        counter.executed,
        counter.restricted,
        app.world().get::<ActorInstance>(player).unwrap().action()
    );

    // The restriction was requested in ApplyEffects, so it takes effect now.
    fixed(&mut app);
    let actor = app.world().get::<ActorInstance>(player).unwrap();
    println!(
        "next tick: action={:?}, attack={}",
        actor.action(),
        actor.has_capability(
            app.world()
                .resource::<ActorRuntime>()
                .capability_id("attack")
                .unwrap()
        )
    );
}

fn fixed(app: &mut App) {
    app.world_mut().run_schedule(FixedUpdate);
}
