//! Acceptance example for the v2.3 gameplay data foundation:
//! attributes, modifiers, tags, multi-source expiry, and permissions.
//! Run with `cargo run --example gameplay_data`.

use std::{error::Error, path::Path, time::Duration};

use actor_runtime::prelude::*;
use actor_runtime::{CallbackRegistry, load_actor_runtime};
use bevy::prelude::*;

#[derive(Clone, Copy)]
struct TimedFreeze {
    remaining_ticks: u32,
    source: SourceToken,
}

#[derive(Component)]
struct Freezes(Vec<TimedFreeze>);

#[derive(Resource)]
struct ExampleOrder(ActorProducer);

struct FreezeLifecyclePlugin;

impl Plugin for FreezeLifecyclePlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(FixedUpdate, expire_freezes.in_set(ActorSet::PreCollect));
    }
}

fn expire_freezes(
    mut commands: Commands,
    mut query: Query<(Entity, &mut Freezes)>,
    mut tags: Query<&mut TagSet>,
    mut order: ResMut<ExampleOrder>,
    mut capabilities: MessageWriter<CapabilityMessage>,
) {
    for (entity, mut freezes) in &mut query {
        let mut index = 0;
        while index < freezes.0.len() {
            if freezes.0[index].remaining_ticks > 1 {
                freezes.0[index].remaining_ticks -= 1;
                index += 1;
                continue;
            }
            let source = freezes.0[index].source;
            if let Ok(mut tag_set) = tags.get_mut(entity) {
                tag_set.remove_source(source);
            }
            capabilities.write(CapabilityMessage {
                target: entity,
                order: order.0.next_order(),
                update: CapabilityUpdate::Remove(source),
            });
            freezes.0.remove(index);
        }
        if freezes.0.is_empty() {
            commands.entity(entity).remove::<Freezes>();
        }
    }
}

fn tick(app: &mut App) {
    app.world_mut().run_schedule(FixedUpdate);
}

fn main() -> Result<(), Box<dyn Error>> {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/demo/manifest.json");
    let runtime = load_actor_runtime(&manifest, &CallbackRegistry::demo())?;

    let mut app = App::new();
    app.insert_resource(runtime)
        .insert_resource(RuntimeSettings {
            fixed_timestep: Duration::from_millis(10),
            ..Default::default()
        })
        .add_plugins((
            ActorRuntimePlugin,
            AttributePlugin,
            TagPlugin,
            FreezeLifecyclePlugin,
        ));
    let command_producer = {
        let mut ids = app.world_mut().resource_mut::<ExtensionIdAllocator>();
        ActorProducer::new(ids.allocate_producer())
    };
    app.insert_resource(ExampleOrder(command_producer));

    let registry = app
        .world()
        .resource::<ActorRuntime>()
        .attribute_registry()
        .clone();
    let tag_registry = app
        .world()
        .resource::<ActorRuntime>()
        .tag_registry()
        .clone();
    let health = registry.id("Health").unwrap();
    let mana = registry.id("Mana").unwrap();
    let attack = registry.id("Attack").unwrap();
    let move_speed = registry.id("MoveSpeed").unwrap();
    let frozen_tag = tag_registry.id("State.Frozen").unwrap();

    let archetype = app
        .world()
        .resource::<ActorRuntime>()
        .archetype_id("player")
        .unwrap();
    let player = spawn_actor(app.world_mut(), archetype)?;

    let attributes = AttributeSet::new(&registry);
    assert_eq!(attributes.get(health), 100.0);
    assert_eq!(attributes.get(mana), 50.0);
    assert_eq!(attributes.get(attack), 10.0);
    assert_eq!(attributes.get(move_speed), 5.0);
    app.world_mut()
        .entity_mut(player)
        .insert((attributes, TagSet::new(&tag_registry)));

    let weapon = SourceToken(1);
    let speed_buff = SourceToken(2);
    let freeze_a = SourceToken(3);
    let freeze_b = SourceToken(4);

    // Equipment and buffs enter through modifiers; freezes enter through both
    // tags and permissions so the two systems stay independent.
    {
        let mut attributes = app.world_mut().get_mut::<AttributeSet>(player).unwrap();
        attributes.apply_modifier(AttributeModifier::new(
            weapon,
            attack,
            ModifierOp::Add(20.0),
        ))?;
        attributes.apply_modifier(AttributeModifier::new(
            speed_buff,
            move_speed,
            ModifierOp::AddPercent(0.5),
        ))?;
    }
    {
        let mut tags = app.world_mut().get_mut::<TagSet>(player).unwrap();
        tags.grant(freeze_a, frozen_tag);
        tags.grant(freeze_b, frozen_tag);
    }
    let walk = app
        .world()
        .resource::<ActorRuntime>()
        .capability_id("walk")
        .unwrap();
    let orders = {
        let mut order = app.world_mut().resource_mut::<ExampleOrder>();
        [order.0.next_order(), order.0.next_order()]
    };
    for (source, order) in [freeze_a, freeze_b].into_iter().zip(orders) {
        app.world_mut()
            .write_message(CapabilityMessage {
                target: player,
                order,
                update: CapabilityUpdate::Set(
                    source,
                    PermissionSource {
                        block_capabilities: vec![walk],
                        ..Default::default()
                    },
                ),
            })
            .ok_or("CapabilityMessage must be registered")?;
    }
    app.world_mut().entity_mut(player).insert(Freezes(vec![
        TimedFreeze {
            remaining_ticks: 1,
            source: freeze_a,
        },
        TimedFreeze {
            remaining_ticks: 3,
            source: freeze_b,
        },
    ]));

    tick(&mut app);
    {
        let attributes = app.world().get::<AttributeSet>(player).unwrap();
        assert_eq!(attributes.get(attack), 30.0);
        assert_eq!(attributes.get(move_speed), 7.5);
        let tags = app.world().get::<TagSet>(player).unwrap();
        assert!(tags.has(frozen_tag));
        let actor = app.world().get::<ActorInstance>(player).unwrap();
        assert!(!actor.has_capability(walk));
    }
    println!(
        "tick 1: attack=30.0, move_speed=7.5, frozen={}, walk={}",
        app.world().get::<TagSet>(player).unwrap().has(frozen_tag),
        app.world()
            .get::<ActorInstance>(player)
            .unwrap()
            .has_capability(walk)
    );

    // Freeze A expires (remaining 1 -> 0 in PreCollect); freeze B still keeps
    // the actor frozen and blocked by its own source.
    tick(&mut app);
    {
        let tags = app.world().get::<TagSet>(player).unwrap();
        assert!(tags.has(frozen_tag));
        let actor = app.world().get::<ActorInstance>(player).unwrap();
        assert!(!actor.has_capability(walk));
    }
    println!(
        "tick 2: source A expired, frozen={}, walk={}",
        app.world().get::<TagSet>(player).unwrap().has(frozen_tag),
        app.world()
            .get::<ActorInstance>(player)
            .unwrap()
            .has_capability(walk)
    );

    // Freeze B has 3 ticks: it expires on the fourth tick.
    tick(&mut app);
    tick(&mut app);
    {
        let tags = app.world().get::<TagSet>(player).unwrap();
        assert!(!tags.has(frozen_tag));
        let actor = app.world().get::<ActorInstance>(player).unwrap();
        assert!(actor.has_capability(walk));
    }
    println!(
        "tick 4: source B expired, frozen={}, walk={}",
        app.world().get::<TagSet>(player).unwrap().has(frozen_tag),
        app.world()
            .get::<ActorInstance>(player)
            .unwrap()
            .has_capability(walk)
    );

    // Removing gear restores base-derived values.
    let mut attributes = app.world_mut().get_mut::<AttributeSet>(player).unwrap();
    assert!(attributes.remove_source(weapon));
    assert!(attributes.remove_source(speed_buff));
    let changes = attributes.recalculate();
    assert!(changes.iter().any(|change| change.attribute == attack));
    assert_eq!(attributes.get(attack), 10.0);
    assert_eq!(attributes.get(move_speed), 5.0);
    println!(
        "gear removed: attack={}, move_speed={}",
        attributes.get(attack),
        attributes.get(move_speed)
    );
    Ok(())
}
