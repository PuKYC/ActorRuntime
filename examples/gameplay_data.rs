//! Acceptance example for the v2.4 Gameplay Effect System.
//!
//! Attributes, tags, permissions, durations, periodic damage, stacking,
//! dispelling, and reversible equipment modifiers are all driven by JSON
//! definitions and `EffectRequest` commands. There are no Rust systems
//! dedicated to freeze, poison, or gear.
//!
//! Run with:
//! `cargo run --example gameplay_data --features effects`

use std::{error::Error, path::Path, time::Duration};

use actor_runtime::prelude::*;
use actor_runtime::{CallbackRegistry, load_actor_runtime};
use bevy::prelude::*;

fn tick(app: &mut App) {
    app.world_mut().run_schedule(FixedUpdate);
}

fn request(app: &mut App, target: Entity, order: &mut ActorProducer, command: EffectCommand) {
    app.world_mut().write_message(EffectRequest {
        target,
        order: order.next_order(),
        command,
    });
}

fn spawn_player(app: &mut App, archetype: &str) -> Entity {
    let runtime = app.world().resource::<ActorRuntime>();
    let archetype_id = runtime.archetype_id(archetype).unwrap();
    let attributes = AttributeSet::new(runtime.attribute_registry());
    let tags = TagSet::new(runtime.tag_registry());
    let entity = spawn_actor(app.world_mut(), archetype_id).unwrap();
    app.world_mut()
        .entity_mut(entity)
        .insert((attributes, tags));
    entity
}

fn effect_instance(app: &App, target: Entity, effect: EffectId) -> EffectInstanceId {
    app.world()
        .get::<ActiveEffects>(target)
        .and_then(|active| {
            active
                .iter()
                .find(|active| active.definition == effect)
                .map(|active| active.instance)
        })
        .unwrap()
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
        .add_plugins((ActorRuntimePlugin, EffectPlugin));

    let player = spawn_player(&mut app, "player");
    let enemy_a = spawn_player(&mut app, "player");
    let enemy_b = spawn_player(&mut app, "player");

    let (
        freeze,
        poison,
        flame_sword,
        attack,
        move_speed,
        health,
        walk,
        attack_capability,
        frozen_tag,
        poisoned_tag,
        poison_query,
    ) = {
        let runtime = app.world().resource::<ActorRuntime>();
        (
            runtime.effect_id("freeze").unwrap(),
            runtime.effect_id("poison").unwrap(),
            runtime.effect_id("flame_sword").unwrap(),
            runtime.attribute_id("Attack").unwrap(),
            runtime.attribute_id("MoveSpeed").unwrap(),
            runtime.attribute_id("Health").unwrap(),
            runtime.capability_id("walk").unwrap(),
            runtime.capability_id("attack").unwrap(),
            runtime.tag_id("State.Frozen").unwrap(),
            runtime.tag_id("State.Poisoned").unwrap(),
            TagQuery::from_tags(runtime.tag_registry(), ["Effect.Debuff.Poison"]).unwrap(),
        )
    };
    let mut order = ActorProducer::new(1);

    // Permanent gear contributes reversible modifiers to Attack.
    request(
        &mut app,
        player,
        &mut order,
        EffectCommand::Apply {
            effect: flame_sword,
            instigator: None,
        },
    );
    tick(&mut app);
    let attack_with_sword = app.world().get::<AttributeSet>(player).unwrap().get(attack);
    assert_eq!(attack_with_sword, 34.5);
    println!("Flame sword equipped: Attack 10.0 -> {attack_with_sword}");

    // Two independent freezes from two enemies both contribute restrictions.
    request(
        &mut app,
        player,
        &mut order,
        EffectCommand::Apply {
            effect: freeze,
            instigator: Some(enemy_a),
        },
    );
    request(
        &mut app,
        player,
        &mut order,
        EffectCommand::Apply {
            effect: freeze,
            instigator: Some(enemy_b),
        },
    );
    tick(&mut app);
    tick(&mut app); // Permissions from ApplyEffects reach Dispatch next tick.
    {
        let actor = app.world().get::<ActorInstance>(player).unwrap();
        assert!(!actor.has_capability(walk));
        assert!(!actor.has_capability(attack_capability));
        assert!(app.world().get::<TagSet>(player).unwrap().has(frozen_tag));
        assert_eq!(
            app.world()
                .get::<AttributeSet>(player)
                .unwrap()
                .get(move_speed),
            0.0
        );
    }
    println!("Frozen by two enemies: movement locked, walk/attack denied");

    // Removing one freeze keeps the target frozen through the remaining source.
    let first_freeze = effect_instance(&app, player, freeze);
    request(
        &mut app,
        player,
        &mut order,
        EffectCommand::Remove {
            instance: first_freeze,
        },
    );
    tick(&mut app);
    tick(&mut app);
    {
        let actor = app.world().get::<ActorInstance>(player).unwrap();
        assert!(!actor.has_capability(walk));
        assert!(app.world().get::<TagSet>(player).unwrap().has(frozen_tag));
        let remaining = app
            .world()
            .get::<ActiveEffects>(player)
            .unwrap()
            .iter()
            .filter(|active| active.definition == freeze)
            .count();
        assert_eq!(remaining, 1);
    }
    println!("One freeze removed: still frozen and blocked by the second source");

    // Six applications of a poison stack to the cap of five.
    for _ in 0..6 {
        request(
            &mut app,
            player,
            &mut order,
            EffectCommand::Apply {
                effect: poison,
                instigator: Some(enemy_a),
            },
        );
    }
    tick(&mut app);
    tick(&mut app);
    {
        let active = app
            .world()
            .get::<ActiveEffects>(player)
            .unwrap()
            .iter()
            .find(|active| active.definition == poison)
            .unwrap();
        assert_eq!(active.stacks, 5);
        assert!(app.world().get::<TagSet>(player).unwrap().has(poisoned_tag));
        let current_health = app.world().get::<AttributeSet>(player).unwrap().get(health);
        // execute_on_apply fired on each of the six applications.
        assert_eq!(current_health, 40.0);
        println!(
            "Stacked poison at {} stacks: Health 100.0 -> {current_health}",
            active.stacks
        );
    }

    // Dispel only poison; the remaining freeze and gear remain intact.
    request(
        &mut app,
        player,
        &mut order,
        EffectCommand::Dispel {
            query: poison_query,
        },
    );
    tick(&mut app);
    {
        let tags = app.world().get::<TagSet>(player).unwrap();
        assert!(!tags.has(poisoned_tag));
        assert!(tags.has(frozen_tag));
    }
    for _ in 0..5 {
        tick(&mut app);
    }
    assert_eq!(
        app.world().get::<AttributeSet>(player).unwrap().get(health),
        40.0
    );
    println!("Poison dispelled: no further periodic damage, Health remains 40.0");

    // Let the remaining freeze expire naturally. The half-open [start, expire)
    // lifetime and deferred permission cleanup are handled by the runtime.
    let mut freeze_expired = false;
    for _ in 0..220 {
        tick(&mut app);
        let gone = !app
            .world()
            .get::<ActiveEffects>(player)
            .unwrap()
            .iter()
            .any(|active| active.definition == freeze);
        if gone {
            freeze_expired = true;
            break;
        }
    }
    assert!(freeze_expired);
    tick(&mut app);
    {
        let actor = app.world().get::<ActorInstance>(player).unwrap();
        assert!(actor.has_capability(walk));
        assert!(actor.has_capability(attack_capability));
        let attributes = app.world().get::<AttributeSet>(player).unwrap();
        assert_eq!(attributes.get(move_speed), 5.0);
        assert_eq!(attributes.get(health), 40.0);
    }
    println!("Freeze expired: movement restored, previous poison damage remains 40.0");

    // Unequipping the sword removes only its reversible modifiers.
    let sword_instance = effect_instance(&app, player, flame_sword);
    request(
        &mut app,
        player,
        &mut order,
        EffectCommand::Remove {
            instance: sword_instance,
        },
    );
    tick(&mut app);
    let attributes = app.world().get::<AttributeSet>(player).unwrap();
    assert_eq!(attributes.get(attack), 10.0);
    assert_eq!(attributes.get(health), 40.0);
    println!("Flame sword unequipped: Attack restored to 10.0, Health remains 40.0");
    println!("Gameplay data acceptance scenario completed successfully.");

    Ok(())
}
