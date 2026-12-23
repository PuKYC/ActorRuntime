//! Gameplay ability layer demo using declarative JSON definitions.
//!
//! Run with:
//! `cargo run --locked --example gameplay_abilities --features ability-gameplay`

use std::{error::Error, path::Path, time::Duration};

use actor_runtime::prelude::*;
use actor_runtime::{CallbackRegistry, load_actor_runtime};
use bevy::prelude::*;

fn tick(app: &mut App) {
    app.world_mut().run_schedule(FixedUpdate);
}

fn request(
    app: &mut App,
    actor: Entity,
    ability: AbilityId,
    order: ActorOrder,
    target: Option<Entity>,
) {
    app.world_mut().write_message(GameplayAbilityRequest {
        actor,
        ability,
        order,
        target,
        expires_tick: None,
    });
}

fn drain_events(app: &mut App) -> Vec<GameplayAbilityEvent> {
    app.world_mut()
        .resource_mut::<Messages<GameplayAbilityEvent>>()
        .drain()
        .collect()
}

fn spawn_actor_with_sets(app: &mut App, archetype: &str) -> Result<Entity, Box<dyn Error>> {
    let runtime = app.world().resource::<ActorRuntime>();
    let archetype = runtime
        .archetype_id(archetype)
        .ok_or_else(|| format!("missing archetype {archetype}"))?;
    let attributes = AttributeSet::new(runtime.attribute_registry());
    let tags = TagSet::new(runtime.tag_registry());
    let entity = spawn_actor(app.world_mut(), archetype)?;
    app.world_mut()
        .entity_mut(entity)
        .insert((attributes, tags));
    Ok(entity)
}

fn main() -> Result<(), Box<dyn Error>> {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/gameplay/manifest.json");
    let runtime = load_actor_runtime(&manifest, &CallbackRegistry::default())?;
    assert_eq!(runtime.gameplay_ability_registry().len(), 4);

    let mut app = App::new();
    app.insert_resource(runtime)
        .insert_resource(RuntimeSettings {
            fixed_timestep: Duration::from_millis(10),
            ..Default::default()
        })
        .add_plugins((ActorRuntimePlugin, GameplayAbilityPlugin));

    let player = spawn_actor_with_sets(&mut app, "actor")?;
    let target = spawn_actor_with_sets(&mut app, "actor")?;
    let mut producer = ActorProducer::new(1);

    let (instant, cast, channel, alt, mana, attack, ready, target_buff) = {
        let runtime = app.world().resource::<ActorRuntime>();
        (
            runtime.ability_id("instant").unwrap(),
            runtime.ability_id("cast").unwrap(),
            runtime.ability_id("channel").unwrap(),
            runtime.ability_id("alt").unwrap(),
            runtime.attribute_id("Mana").unwrap(),
            runtime.attribute_id("Attack").unwrap(),
            runtime.tag_id("State.Ready").unwrap(),
            runtime.effect_id("battle_focus").unwrap(),
        )
    };

    {
        let mut tags = app.world_mut().get_mut::<TagSet>(player).unwrap();
        tags.grant(SourceToken(1), ready);
    }

    // Instant cast: pays Mana at Execute, starts an independent cooldown, and
    // applies its execute binding to the caster.
    request(&mut app, player, instant, producer.next_order(), None);
    tick(&mut app);
    for event in drain_events(&mut app) {
        println!("instant: {:?}", event.kind);
    }
    assert_eq!(
        app.world().get::<AttributeSet>(player).unwrap().get(mana),
        95.0
    );

    // Cast: checks required tags/attributes, reserves costs, and applies a
    // caster buff while executing.
    request(&mut app, player, cast, producer.next_order(), None);
    tick(&mut app);
    for event in drain_events(&mut app) {
        println!("cast: {:?}", event.kind);
    }
    for _ in 0..8 {
        let finished = app
            .world()
            .get::<ActorInstance>(player)
            .unwrap()
            .action()
            .is_none();
        if finished {
            break;
        }
        tick(&mut app);
        for event in drain_events(&mut app) {
            println!("cast: {:?}", event.kind);
        }
    }
    assert_eq!(
        app.world().get::<AttributeSet>(player).unwrap().get(mana),
        85.0
    );

    // Alt targets another living actor; its persistent target effect remains
    // after the cast finishes.
    request(&mut app, player, alt, producer.next_order(), Some(target));
    tick(&mut app);
    for event in drain_events(&mut app) {
        println!("alt: {:?}", event.kind);
    }
    assert_eq!(
        app.world().get::<AttributeSet>(target).unwrap().get(attack),
        15.0
    );
    assert!(
        app.world()
            .get::<ActiveEffects>(target)
            .is_some_and(|effects| effects
                .iter()
                .any(|effect| effect.definition == target_buff))
    );

    // Channel: periodic cost is paid before the periodic restore effect, and
    // the channel stops cleanly on an explicit cancellation request.
    request(&mut app, player, channel, producer.next_order(), None);
    tick(&mut app);
    for event in drain_events(&mut app) {
        println!("channel: {:?}", event.kind);
    }
    for _ in 0..3 {
        tick(&mut app);
        for event in drain_events(&mut app) {
            println!("channel: {:?}", event.kind);
        }
    }
    app.world_mut().write_message(ActorMessage {
        target: player,
        order: producer.next_order(),
        event: ActorEvent::CancelAbility,
    });
    tick(&mut app);
    for event in drain_events(&mut app) {
        println!("channel stop: {:?}", event.kind);
    }
    assert!(
        app.world()
            .get::<ActorInstance>(player)
            .unwrap()
            .action()
            .is_none()
    );
    assert_eq!(
        app.world().get::<AttributeSet>(player).unwrap().get(mana),
        91.0
    );

    println!("gameplay ability demo completed");
    Ok(())
}
