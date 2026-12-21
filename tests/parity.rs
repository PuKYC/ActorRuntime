#![cfg(feature = "assets-json")]

use std::{
    fs, io,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

use actor_runtime::prelude::*;
use bevy::prelude::*;
use serde_json::{Value, json};

const TIMESTEP: Duration = Duration::from_millis(10);

fn move_idle(_: &ActionArgs<'_>, writer: &mut ActionWriter<'_, '_>) -> Result<(), &'static str> {
    writer.movement(MovementIntent::Idle);
    Ok(())
}

fn move_run(_: &ActionArgs<'_>, writer: &mut ActionWriter<'_, '_>) -> Result<(), &'static str> {
    writer.movement(MovementIntent::Run);
    Ok(())
}

fn move_fly(_: &ActionArgs<'_>, writer: &mut ActionWriter<'_, '_>) -> Result<(), &'static str> {
    writer.movement(MovementIntent::Fly);
    Ok(())
}

fn cast_spec() -> AbilitySpec {
    AbilitySpec {
        template: AbilityTemplate::Cast,
        preparation: Duration::from_millis(10),
        execution: Duration::from_millis(10),
        recovery: Duration::from_millis(10),
    }
}

fn typed_runtime() -> ActorRuntime {
    ActorBuilder::new("actor")
        .capability("walk")
        .capability("flight")
        .event("actor.die")
        .event("actor.revive")
        .event("move")
        .event("stop")
        .event("ability.request")
        .event("ability.phase")
        .event("ability.finish")
        .event("tick")
        .event("choose")
        .ability(AbilityBuilder::new("cast", cast_spec()))
        .state(StateBuilder::compound("actor", "actor.alive"))
        .state(StateBuilder::parallel("actor.alive").parent("actor"))
        .state(
            StateBuilder::atomic("actor.dead")
                .parent("actor")
                .entry(move_idle),
        )
        .state(StateBuilder::compound("region", "idle").parent("actor.alive"))
        .state(
            StateBuilder::atomic("idle")
                .parent("region")
                .entry(move_idle),
        )
        .state(
            StateBuilder::atomic("run")
                .parent("region")
                .requires(["walk"])
                .fallback("idle")
                .entry(move_run),
        )
        .state(
            StateBuilder::atomic("fly")
                .parent("region")
                .requires(["flight"])
                .fallback("idle")
                .entry(move_fly),
        )
        .state(StateBuilder::atomic("waiting").parent("region"))
        .state(StateBuilder::compound("action", "action.none").parent("actor.alive"))
        .state(StateBuilder::atomic("action.none").parent("action"))
        .state(
            StateBuilder::atomic("action.executing")
                .parent("action")
                .executes_ability(true)
                .fallback("action.none"),
        )
        .transition(
            TransitionBuilder::event("choose.low", "idle", "choose")
                .target("run")
                .priority(0),
        )
        .transition(
            TransitionBuilder::event("choose.high", "idle", "choose")
                .target("fly")
                .priority(5),
        )
        .transition(TransitionBuilder::event("move.start", "idle", "move").target("run"))
        .transition(TransitionBuilder::event("move.stop", "run", "stop").target("idle"))
        .transition(TransitionBuilder::event("fly.start", "idle", "move").target("fly"))
        .transition(TransitionBuilder::event("fly.stop", "fly", "stop").target("idle"))
        .transition(
            TransitionBuilder::event("die", "actor.alive", "actor.die").target("actor.dead"),
        )
        .transition(
            TransitionBuilder::event("revive", "actor.dead", "actor.revive").target("actor.alive"),
        )
        .transition(
            TransitionBuilder::event("ability.start", "action.none", "ability.request")
                .target("action.executing"),
        )
        .transition(TransitionBuilder::event(
            "ability.repeat",
            "action.executing",
            "ability.request",
        ))
        .transition(TransitionBuilder::event(
            "ability.phase",
            "action.executing",
            "ability.phase",
        ))
        .transition(
            TransitionBuilder::event("ability.finish", "action.executing", "ability.finish")
                .target("action.none"),
        )
        .transition(TransitionBuilder::event("timer.enter", "idle", "stop").target("waiting"))
        .transition(
            TransitionBuilder::after("timer.expire", "waiting", Duration::from_millis(15))
                .target("idle"),
        )
        .archetype(
            ArchetypeBuilder::new("tester")
                .grant_capabilities(["walk", "flight"])
                .grant_states(["run", "fly", "waiting", "action.executing"]),
        )
        .build()
        .expect("typed parity chart")
}

fn registry() -> CallbackRegistry {
    let mut registry = CallbackRegistry::default();
    for (name, action) in [
        ("move.idle", move_idle as RegisteredAction),
        ("move.run", move_run),
        ("move.fly", move_fly),
    ] {
        registry.register_action(name, action).unwrap();
    }
    registry
}

fn json_state() -> Value {
    json!({
        "capabilities": ["walk", "flight"],
        "events": [
            "actor.die", "actor.revive", "move", "stop",
            "ability.request", "ability.phase", "ability.finish",
            "tick", "choose"
        ],
        "abilities": [
            {"id": "cast", "template": "cast",
             "preparation_ms": 10, "execution_ms": 10, "recovery_ms": 10}
        ],
        "states": [
            {"id": "actor", "kind": "compound", "initial": "actor.alive"},
            {"id": "actor.alive", "parent": "actor", "kind": "parallel"},
            {"id": "actor.dead", "parent": "actor", "kind": "atomic", "entry": ["move.idle"]},
            {"id": "region", "parent": "actor.alive", "kind": "compound", "initial": "idle"},
            {"id": "idle", "parent": "region", "kind": "atomic", "entry": ["move.idle"]},
            {"id": "run", "parent": "region", "kind": "atomic", "requires": ["walk"],
             "entry": ["move.run"], "on_revoke": {"policy": "fallback", "target": "idle"}},
            {"id": "fly", "parent": "region", "kind": "atomic", "requires": ["flight"],
             "entry": ["move.fly"], "on_revoke": {"policy": "fallback", "target": "idle"}},
            {"id": "waiting", "parent": "region", "kind": "atomic"},
            {"id": "action", "parent": "actor.alive", "kind": "compound", "initial": "action.none"},
            {"id": "action.none", "parent": "action", "kind": "atomic"},
            {"id": "action.executing", "parent": "action", "kind": "atomic",
             "executes_ability": true,
             "on_revoke": {"policy": "fallback", "target": "action.none"}}
        ],
        "transitions": [
            {"id": "choose.low", "source": "idle", "event": "choose", "target": "run", "priority": 0},
            {"id": "choose.high", "source": "idle", "event": "choose", "target": "fly", "priority": 5},
            {"id": "move.start", "source": "idle", "event": "move", "target": "run"},
            {"id": "move.stop", "source": "run", "event": "stop", "target": "idle"},
            {"id": "fly.start", "source": "idle", "event": "move", "target": "fly"},
            {"id": "fly.stop", "source": "fly", "event": "stop", "target": "idle"},
            {"id": "die", "source": "actor.alive", "event": "actor.die", "target": "actor.dead"},
            {"id": "revive", "source": "actor.dead", "event": "actor.revive", "target": "actor.alive"},
            {"id": "ability.start", "source": "action.none", "event": "ability.request",
             "target": "action.executing"},
            {"id": "ability.repeat", "source": "action.executing", "event": "ability.request"},
            {"id": "ability.phase", "source": "action.executing", "event": "ability.phase"},
            {"id": "ability.finish", "source": "action.executing", "event": "ability.finish",
             "target": "action.none"},
            {"id": "timer.enter", "source": "idle", "event": "stop", "target": "waiting"},
            {"id": "timer.expire", "source": "waiting", "type": "after",
             "delay_ms": 15, "target": "idle"}
        ]
    })
}

struct TempAssets(PathBuf);

impl TempAssets {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().canonicalize().unwrap();
        loop {
            let path = root.join(format!(
                "actor-runtime-parity-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => {
                    let assets = Self(path);
                    assets.write("state.json", json_state());
                    assets.write(
                        "tester.json",
                        json!({
                            "id": "tester",
                            "grant_capabilities": ["walk", "flight"],
                            "enable_states": ["run", "fly", "waiting", "action.executing"]
                        }),
                    );
                    assets.write(
                        "manifest.json",
                        json!({
                            "schema_version": 1,
                            "machine_id": "actor",
                            "state_files": ["state.json"],
                            "archetype_files": ["tester.json"]
                        }),
                    );
                    return assets;
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create {}: {error}", path.display()),
            }
        }
    }

    fn write(&self, name: &str, value: Value) {
        fs::write(self.0.join(name), value.to_string()).unwrap();
    }

    fn load(&self) -> ActorRuntime {
        load_actor_runtime(self.0.join("manifest.json"), &registry()).unwrap()
    }
}

impl Drop for TempAssets {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const CAPABILITIES: [&str; 2] = ["walk", "flight"];
const EVENTS: [&str; 9] = [
    "actor.die",
    "actor.revive",
    "move",
    "stop",
    "ability.request",
    "ability.phase",
    "ability.finish",
    "tick",
    "choose",
];
const STATES: [&str; 11] = [
    "actor",
    "actor.alive",
    "actor.dead",
    "region",
    "idle",
    "run",
    "fly",
    "waiting",
    "action",
    "action.none",
    "action.executing",
];

fn assert_id_mapping(left: &ActorRuntime, right: &ActorRuntime) {
    assert_eq!(left.machine_id(), right.machine_id());
    assert_eq!(left.state_count(), right.state_count());
    assert_eq!(left.ability_count(), right.ability_count());
    for name in STATES {
        assert_eq!(left.state_key(name), right.state_key(name), "state {name}");
    }
    for name in CAPABILITIES {
        assert_eq!(
            left.capability_id(name),
            right.capability_id(name),
            "capability {name}"
        );
    }
    for name in EVENTS {
        assert_eq!(left.event_id(name), right.event_id(name), "event {name}");
    }
    assert_eq!(left.ability_id("cast"), right.ability_id("cast"));
    assert_eq!(left.archetype_id("tester"), right.archetype_id("tester"));
}

#[derive(Debug, PartialEq)]
struct Snapshot {
    tick: u64,
    active: Vec<&'static str>,
    movement: MovementIntent,
    action: Option<ActionIntent>,
    pending: usize,
    effects: Vec<ActorEffect>,
}

struct Driver {
    app: App,
    entity: Entity,
    producer: ActorProducer,
}

impl Driver {
    fn new(runtime: ActorRuntime) -> Self {
        let mut app = App::new();
        app.insert_resource(runtime)
            .insert_resource(RuntimeSettings {
                fixed_timestep: TIMESTEP,
                ..Default::default()
            })
            .add_plugins(ActorRuntimePlugin);
        let producer = ActorProducer::new(
            app.world_mut()
                .resource_mut::<ExtensionIdAllocator>()
                .allocate_producer(),
        );
        let archetype = app
            .world()
            .resource::<ActorRuntime>()
            .archetype_id("tester")
            .unwrap();
        let entity = spawn_actor(app.world_mut(), archetype).unwrap();
        Self {
            app,
            entity,
            producer,
        }
    }

    fn send(&mut self, event: ActorEvent) {
        self.app
            .world_mut()
            .write_message(ActorMessage {
                target: self.entity,
                order: self.producer.next_order(),
                event,
            })
            .unwrap();
    }

    fn update(&mut self, update: CapabilityUpdate) {
        self.app
            .world_mut()
            .write_message(CapabilityMessage {
                target: self.entity,
                order: self.producer.next_order(),
                update,
            })
            .unwrap();
    }

    fn snapshot(&self) -> Snapshot {
        let world = self.app.world();
        let runtime = world.resource::<ActorRuntime>();
        let actor = world.get::<ActorInstance>(self.entity).unwrap();
        assert!(actor.fault().is_none(), "{:?}", actor.fault());
        let output = world.resource::<ActorEffects>();
        Snapshot {
            tick: output.tick(),
            active: STATES
                .iter()
                .copied()
                .filter(|name| actor.is_active(runtime, runtime.state_key(name).unwrap()))
                .collect(),
            movement: actor.movement(),
            action: actor.action(),
            pending: output.pending_timers(self.entity),
            effects: output.effects().iter().map(|&(_, effect)| effect).collect(),
        }
    }

    fn tick(&mut self) -> Snapshot {
        self.app.world_mut().run_schedule(FixedUpdate);
        self.snapshot()
    }
}

fn run_scenario(runtime: ActorRuntime) -> Vec<Snapshot> {
    let mut driver = Driver::new(runtime);
    let mut frames = vec![driver.snapshot()];
    let cast = driver
        .app
        .world()
        .resource::<ActorRuntime>()
        .request_ability("cast")
        .unwrap();
    let choose = driver
        .app
        .world()
        .resource::<ActorRuntime>()
        .custom_event("choose", 0)
        .unwrap();
    let walk = driver
        .app
        .world()
        .resource::<ActorRuntime>()
        .capability_id("walk")
        .unwrap();
    let flight = driver
        .app
        .world()
        .resource::<ActorRuntime>()
        .capability_id("flight")
        .unwrap();

    // Priority: both walk and flight are granted, so choose.high wins.
    driver.send(choose);
    frames.push(driver.tick());
    // Fallback from fly to idle when flight is blocked.
    driver.update(CapabilityUpdate::Set(
        SourceToken(100),
        PermissionSource {
            block_capabilities: vec![flight],
            ..Default::default()
        },
    ));
    frames.push(driver.tick());
    driver.update(CapabilityUpdate::Remove(SourceToken(100)));
    frames.push(driver.tick());
    // Cast ability lifecycle through preparation, execution, recovery, finish.
    driver.send(cast);
    for _ in 0..5 {
        frames.push(driver.tick());
    }
    // After transition timer: 15 ms rounds up to two 10 ms ticks.
    driver.send(ActorEvent::Stop);
    frames.push(driver.tick());
    frames.push(driver.tick());
    frames.push(driver.tick());
    // Blocking walk while in run falls back to idle.
    driver.send(ActorEvent::Move);
    frames.push(driver.tick());
    driver.update(CapabilityUpdate::Set(
        SourceToken(101),
        PermissionSource {
            block_capabilities: vec![walk],
            ..Default::default()
        },
    ));
    frames.push(driver.tick());
    frames
}

#[test]
fn builder_and_json_produce_identical_ids_and_behavior() {
    let typed = typed_runtime();
    let assets = TempAssets::new();
    let json = assets.load();
    assert_id_mapping(&typed, &json);

    let typed_frames = run_scenario(typed);
    let json_frames = run_scenario(json);
    assert_eq!(typed_frames.len(), json_frames.len());
    for (typed, json) in typed_frames.iter().zip(&json_frames) {
        assert_eq!(typed, json, "tick {} differs", typed.tick);
    }
    // The scenario really exercised priority, fallback, ability phase timers,
    // after-transition timers, and permission revocation.
    assert!(typed_frames[1].active.contains(&"fly"));
    assert!(typed_frames[2].active.contains(&"idle"));
    assert_eq!(
        typed_frames[4].action.unwrap().phase,
        AbilityPhase::Preparing
    );
    assert_eq!(
        typed_frames[5].action.unwrap().phase,
        AbilityPhase::Executing
    );
    assert!(
        typed_frames[5]
            .effects
            .iter()
            .any(|effect| matches!(effect, ActorEffect::ActionExecuted(_)))
    );
    assert_eq!(
        typed_frames[6].action.unwrap().phase,
        AbilityPhase::Recovering
    );
    assert_eq!(typed_frames[7].action, None);
    let timer_entered = &typed_frames[9];
    assert!(timer_entered.active.contains(&"waiting"));
    assert!(typed_frames[10].active.contains(&"waiting"));
    assert!(typed_frames[11].active.contains(&"idle"));
    assert!(typed_frames[12].active.contains(&"run"));
    assert!(typed_frames[13].active.contains(&"idle"));
}
