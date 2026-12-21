//! Run the multi-file Actor demo with `cargo run --example demo`.

use std::{error::Error, path::Path};

use actor_runtime::{
    ActorEvent, ActorInstance, ActorMessage, ActorOrder, ActorRuntime, ActorRuntimePlugin,
    CallbackRegistry, load_actor_runtime, spawn_actor,
};
use bevy::{
    app::FixedUpdate,
    prelude::{App, Entity},
};

fn main() -> Result<(), Box<dyn Error>> {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/demo/manifest.json");
    let runtime = load_actor_runtime(&manifest, &CallbackRegistry::demo())?;
    let crouch = runtime
        .custom_event("crouch", 0)
        .ok_or("demo manifest must declare crouch")?;
    let attack = runtime
        .request_ability("attack")
        .ok_or("demo manifest must declare attack")?;
    let heavy = runtime
        .request_ability("heavy")
        .ok_or("demo manifest must declare heavy")?;

    let mut app = App::new();
    app.insert_resource(runtime).add_plugins(ActorRuntimePlugin);

    let bird = spawn(&mut app, "bird")?;
    let player = spawn(&mut app, "player")?;
    let fish = spawn(&mut app, "fish")?;
    let actors = [("bird", bird), ("player", player), ("fish", fish)];

    let mut sequence = 1;
    for (target, event) in [
        (bird, ActorEvent::Fly),
        (bird, heavy), // Only the player is allowed a heavy ability.
        (bird, attack),
        (player, ActorEvent::Move),
        (player, crouch),
        (player, heavy),
        (fish, ActorEvent::Swim),
    ] {
        send(&mut app, sequence, target, event);
        sequence += 1;
    }

    // Run explicit fixed ticks: no window, real-time clock, or frame loop is needed.
    app.world_mut().run_schedule(FixedUpdate);
    println!("After directed movement and action inputs:");
    print_snapshot(&app, &actors);

    let action = actor(&app, player)
        .action()
        .ok_or("player did not start an action")?;
    send(
        &mut app,
        sequence,
        player,
        ActorEvent::RequestAbility(action.ability),
    );
    app.world_mut().run_schedule(FixedUpdate);
    println!("After the player finishes its ability:");
    print_snapshot(&app, &actors);
    Ok(())
}

fn spawn(app: &mut App, name: &str) -> Result<Entity, Box<dyn Error>> {
    let archetype = app
        .world()
        .resource::<ActorRuntime>()
        .archetype_id(name)
        .ok_or_else(|| format!("demo manifest is missing archetype {name}"))?;
    Ok(spawn_actor(app.world_mut(), archetype)?)
}

fn send(app: &mut App, sequence: u64, target: Entity, event: ActorEvent) {
    app.world_mut().write_message(ActorMessage {
        target,
        order: ActorOrder {
            producer: 0,
            sequence,
        },
        event,
    });
}

fn actor(app: &App, target: Entity) -> &ActorInstance {
    let actor = app
        .world()
        .get::<ActorInstance>(target)
        .expect("actor exists");
    assert!(actor.fault().is_none(), "actor fault: {:?}", actor.fault());
    actor
}

fn print_snapshot(app: &App, actors: &[(&str, Entity)]) {
    for &(name, target) in actors {
        let actor = actor(app, target);
        println!(
            "{name}: movement={:?}, action={:?}, speed={:.2}",
            actor.movement(),
            actor.action().map(|action| (action.ability, action.phase)),
            actor.modifiers().speed_multiplier,
        );
    }
}
