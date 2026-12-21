use std::time::Duration;

use actor_runtime::prelude::*;
use bevy::prelude::*;

fn order(sequence: u64) -> ActorOrder {
    ActorOrder {
        producer: 0,
        sequence,
    }
}

#[test]
fn public_builder_constructs_a_runnable_chart_without_json() {
    let runtime = ActorBuilder::new("demo")
        .event("actor.die")
        .event("actor.revive")
        .event("move")
        .event("stop")
        .capability("walk")
        .state(StateBuilder::compound("demo", "demo.alive"))
        .state(StateBuilder::parallel("demo.alive").parent("demo"))
        .state(StateBuilder::atomic("demo.dead").parent("demo"))
        .state(StateBuilder::compound("region", "idle").parent("demo.alive"))
        .state(StateBuilder::atomic("idle").parent("region"))
        .state(
            StateBuilder::atomic("run")
                .parent("region")
                .requires(["walk"])
                .fallback("idle"),
        )
        .transition(TransitionBuilder::event("die", "demo.alive", "actor.die").target("demo.dead"))
        .transition(
            TransitionBuilder::event("revive", "demo.dead", "actor.revive").target("demo.alive"),
        )
        .transition(TransitionBuilder::event("move", "idle", "move").target("run"))
        .transition(TransitionBuilder::event("stop", "run", "stop").target("idle"))
        .archetype(
            ArchetypeBuilder::new("walker")
                .grant_capabilities(["walk"])
                .grant_states(["run"]),
        )
        .build()
        .expect("builder chart is valid");

    assert_eq!(runtime.machine_id(), "demo");
    assert_eq!(runtime.state_count(), 6);
    let run = runtime.state_key("run").unwrap();

    let mut app = App::new();
    app.insert_resource(runtime)
        .insert_resource(RuntimeSettings {
            fixed_timestep: Duration::from_millis(10),
            ..Default::default()
        })
        .add_plugins(ActorRuntimePlugin);
    let archetype = app
        .world()
        .resource::<ActorRuntime>()
        .archetype_id("walker")
        .unwrap();
    let entity = spawn_actor(app.world_mut(), archetype).unwrap();
    app.world_mut()
        .write_message(ActorMessage {
            target: entity,
            order: order(1),
            event: ActorEvent::Move,
        })
        .unwrap();
    app.world_mut().run_schedule(FixedUpdate);

    let runtime = app.world().resource::<ActorRuntime>();
    let actor = app.world().get::<ActorInstance>(entity).unwrap();
    assert!(actor.is_active(runtime, run));
}

#[test]
fn public_builder_rejects_reserved_events_at_declaration() {
    for name in [
        "attack",
        "attack.heavy",
        "action.finished",
        "capabilities.changed",
    ] {
        let Err(error) = ActorBuilder::new("demo").event(name).build() else {
            panic!("reserved event {name:?} must be rejected");
        };
        assert!(
            error
                .to_string()
                .contains(&format!("event {name:?} is reserved for the dispatcher")),
            "{error}"
        );
    }
}

#[test]
fn public_builder_reports_invalid_names() {
    let Err(duplicate) = ActorBuilder::new("demo")
        .event("move")
        .event("move")
        .build()
    else {
        panic!("duplicate event name must be rejected");
    };
    assert!(
        duplicate.to_string().contains("duplicate ID"),
        "{duplicate}"
    );

    let Err(unknown) = ActorBuilder::new("demo")
        .state(StateBuilder::compound("demo", "demo.alive"))
        .state(StateBuilder::parallel("demo.alive").parent("demo"))
        .state(StateBuilder::atomic("demo.dead").parent("demo"))
        .state(
            StateBuilder::atomic("bad")
                .parent("demo.alive")
                .requires(["missing"]),
        )
        .build()
    else {
        panic!("unknown capability must be rejected");
    };
    assert!(
        unknown
            .to_string()
            .contains("unknown capability \"missing\""),
        "{unknown}"
    );
}
