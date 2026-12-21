//! Acceptance example: an extension plugin that applies a timed freeze,
//! restricts movement through permissions, and removes itself automatically.
//! Run with `cargo run --example freeze_plugin`.

use std::time::Duration;

use actor_runtime::prelude::*;
use actor_runtime::prototype;
use bevy::prelude::*;

#[derive(Component)]
struct Frozen {
    remaining_ticks: u32,
    source: SourceToken,
}

#[derive(Resource)]
struct FreezeIds {
    producer: ActorProducer,
    tokens: SourceTokenAllocator,
    duration_ticks: u32,
}

struct FreezePlugin;

impl Plugin for FreezePlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(FixedUpdate, advance_freeze.in_set(ActorSet::PreCollect))
            .add_systems(FixedUpdate, apply_freeze.in_set(ActorSet::ApplyEffects));
    }
}

fn apply_freeze(
    runtime: Res<ActorRuntime>,
    effects: Res<ActorEffects>,
    mut ids: ResMut<FreezeIds>,
    frozen: Query<&Frozen>,
    mut commands: Commands,
    mut capabilities: MessageWriter<CapabilityMessage>,
) {
    let walk = runtime.capability_id("walk").unwrap();
    for &(entity, effect) in effects.effects() {
        if !matches!(effect, ActorEffect::ActionExecuted(_)) || frozen.contains(entity) {
            continue;
        }
        // Allocate a fresh token from this plugin's reserved namespace.
        let source = ids.tokens.allocate();
        capabilities.write(CapabilityMessage {
            target: entity,
            order: ids.producer.next_order(),
            update: CapabilityUpdate::Set(
                source,
                PermissionSource {
                    block_capabilities: vec![walk],
                    ..Default::default()
                },
            ),
        });
        commands.entity(entity).insert(Frozen {
            remaining_ticks: ids.duration_ticks,
            source,
        });
    }
}

fn advance_freeze(
    mut ids: ResMut<FreezeIds>,
    mut frozen: Query<(Entity, &mut Frozen)>,
    mut commands: Commands,
    mut capabilities: MessageWriter<CapabilityMessage>,
) {
    for (entity, mut freeze) in &mut frozen {
        freeze.remaining_ticks -= 1;
        if freeze.remaining_ticks == 0 {
            capabilities.write(CapabilityMessage {
                target: entity,
                order: ids.producer.next_order(),
                update: CapabilityUpdate::Remove(freeze.source),
            });
            commands.entity(entity).remove::<Frozen>();
        }
    }
}

fn fixed(app: &mut App) {
    app.world_mut().run_schedule(FixedUpdate);
}

fn main() {
    let mut app = App::new();
    app.insert_resource(prototype().expect("prototype compiles"))
        .insert_resource(RuntimeSettings {
            fixed_timestep: Duration::from_millis(10),
            ..Default::default()
        })
        .add_plugins((ActorRuntimePlugin, FreezePlugin));

    // Reserve a producer ID and a dynamic SourceToken namespace once.
    let (command_producer, freeze_producer, freeze_tokens) = {
        let mut ids = app.world_mut().resource_mut::<ExtensionIdAllocator>();
        (
            ActorProducer::new(ids.allocate_producer()),
            ActorProducer::new(ids.allocate_producer()),
            ids.allocate_source_token_allocator(),
        )
    };
    app.insert_resource(FreezeIds {
        producer: freeze_producer,
        tokens: freeze_tokens,
        duration_ticks: 3,
    });
    let mut commands = command_producer;

    let archetype = app
        .world()
        .resource::<ActorRuntime>()
        .archetype_id("player")
        .expect("player archetype");
    let player = spawn_actor(app.world_mut(), archetype).expect("player spawns");
    let attack = app
        .world()
        .resource::<ActorRuntime>()
        .request_ability("attack")
        .expect("attack ability");

    for (tick, events) in [
        (1, vec![ActorEvent::Move, attack]),
        (2, vec![]),
        (3, vec![ActorEvent::Move]),
        (4, vec![]),
        (5, vec![ActorEvent::Move]),
    ] {
        for event in events {
            app.world_mut()
                .write_message(ActorMessage {
                    target: player,
                    order: commands.next_order(),
                    event,
                })
                .unwrap();
        }
        fixed(&mut app);
        let actor = app.world().get::<ActorInstance>(player).unwrap();
        println!(
            "tick {tick}: movement={:?}, frozen={}, walk={}",
            actor.movement(),
            app.world().get::<Frozen>(player).is_some(),
            actor.has_capability(
                app.world()
                    .resource::<ActorRuntime>()
                    .capability_id("walk")
                    .unwrap()
            )
        );
    }
}
