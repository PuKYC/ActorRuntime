#![cfg(feature = "assets-json")]

use std::{
    fs, io,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

use actor_runtime::{
    AbilityPhase, AbilityTemplate, ActorEffect, ActorEffects, ActorEvent, ActorInstance,
    ActorMessage, ActorOrder, ActorRuntime, ActorRuntimePlugin, CallbackRegistry, LoadError,
    RuntimeSettings, load_actor_runtime, spawn_actor,
};
use bevy::{
    app::FixedUpdate,
    prelude::{App, Entity},
};
use serde_json::{Value, json};

const BASE: &str = r#"{
  "events": ["actor.die", "actor.revive", "pulse"],
  "capabilities": ["walk"],
  "states": [
    {"id":"actor", "kind":"compound", "initial":"actor.alive"},
    {"id":"actor.alive", "parent":"actor", "kind":"parallel"},
    {"id":"actor.dead", "parent":"actor", "kind":"atomic"},
    {"id":"region", "parent":"actor.alive", "kind":"compound", "initial":"idle"},
    {"id":"idle", "parent":"region", "kind":"atomic"}
  ],
  "transitions": [
    {"id":"die", "source":"actor.alive", "event":"actor.die", "target":"actor.dead"},
    {"id":"revive", "source":"actor.dead", "event":"actor.revive", "target":"actor.alive"}
  ]
}"#;

struct Assets(PathBuf);

impl Assets {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let parent = std::env::temp_dir().canonicalize().unwrap();
        loop {
            let suffix = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = parent.join(format!(
                "actor-runtime-assets-{}-{suffix}",
                std::process::id()
            ));
            match fs::create_dir(&path) {
                Ok(()) => {
                    let assets = Self(path);
                    fs::write(assets.0.join("base.json"), BASE).unwrap();
                    return assets;
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create {}: {error}", path.display()),
            }
        }
    }

    fn write(&self, file: &str, value: Value) {
        fs::write(self.0.join(file), value.to_string()).unwrap();
    }

    fn manifest(&self, states: &[&str], archetypes: &[&str]) {
        self.write(
            "manifest.json",
            json!({
                "schema_version": 1,
                "machine_id": "actor",
                "state_files": states,
                "archetype_files": archetypes,
            }),
        );
    }

    fn load(&self, registry: &CallbackRegistry) -> Result<ActorRuntime, LoadError> {
        load_actor_runtime(self.0.join("manifest.json"), registry)
    }

    fn expect_error(&self, registry: &CallbackRegistry, file: &str, path: &str, reason: &str) {
        let Err(error) = self.load(registry) else {
            panic!("expected a load error at {file}:{path}: {reason}");
        };
        assert_eq!(error.file(), self.0.join(file), "{error}");
        assert_eq!(error.json_path(), path, "{error}");
        assert!(
            error.to_string().contains(reason),
            "expected {reason:?}: {error}"
        );
    }
}

impl Drop for Assets {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn manifest_path_errors_follow_list_order() {
    let assets = Assets::new();
    let registry = CallbackRegistry::default();
    assets.manifest(&["base.json", "z-missing.json", "../escape.json"], &[]);
    assets.expect_error(
        &registry,
        "manifest.json",
        "$.state_files[1]",
        "z-missing.json",
    );
    assets.manifest(&["base.json", "../escape.json", "z-missing.json"], &[]);
    assets.expect_error(
        &registry,
        "manifest.json",
        "$.state_files[1]",
        "expected a relative asset path without '..'",
    );
}

#[test]
fn schema_errors_point_to_the_manifest_version_or_nested_field() {
    let assets = Assets::new();
    let registry = CallbackRegistry::default();
    assets.write(
        "manifest.json",
        json!({
            "schema_version": 2, "machine_id": "actor", "state_files": ["missing.json"],
        }),
    );
    assets.expect_error(
        &registry,
        "manifest.json",
        "$.schema_version",
        "expected schema version 1, got 2",
    );

    assets.manifest(&["base.json", "extra.json"], &[]);
    assets.write(
        "extra.json",
        json!({
            "states": [{"id":"extra", "parent":"region", "kind":"atomic", "requires":[false]}],
        }),
    );
    assets.expect_error(
        &registry,
        "extra.json",
        "$.states[0].requires[0]",
        "expected a string",
    );
}

#[test]
fn unresolved_references_are_reported_at_their_use() {
    let assets = Assets::new();
    let registry = CallbackRegistry::default();
    assets.manifest(&["base.json", "extra.json"], &[]);
    for (fragment, path, reason) in [
        (
            json!({"states":[{"id":"extra", "parent":"missing", "kind":"atomic"}]}),
            "$.states[0].parent",
            "unknown state \"missing\"",
        ),
        (
            json!({"states":[{"id":"extra", "parent":"region", "kind":"atomic", "requires":["walk", "warp"]}]}),
            "$.states[0].requires[1]",
            "unknown capability \"warp\"",
        ),
        (
            json!({"transitions":[{"id":"extra", "source":"idle", "event":"missing"}]}),
            "$.transitions[0].event",
            "unknown event \"missing\"",
        ),
    ] {
        assets.write("extra.json", fragment);
        assets.expect_error(&registry, "extra.json", path, reason);
    }
}

fn callbacks() -> CallbackRegistry {
    let mut registry = CallbackRegistry::default();
    registry.register_guard_checked(
        "matches_payload",
        |args, expected| matches!(args.event, Some(ActorEvent::Custom { payload, .. }) if payload == expected),
        |args| if args <= 9 { Ok(()) } else { Err("expected a one-digit payload") },
    ).unwrap();
    registry
}

#[test]
fn callback_errors_distinguish_unknown_names_from_invalid_arguments() {
    let assets = Assets::new();
    let registry = callbacks();
    assets.manifest(&["base.json", "extra.json"], &[]);
    for (field, value, path, reason) in [
        (
            "actions",
            json!(["missing"]),
            "$.transitions[0].actions[0]",
            "unknown action \"missing\"",
        ),
        (
            "guard",
            json!({"name":"missing"}),
            "$.transitions[0].guard.name",
            "unknown guard \"missing\"",
        ),
        (
            "guard",
            json!({"name":"matches_payload", "args":10}),
            "$.transitions[0].guard.args",
            "expected a one-digit payload",
        ),
    ] {
        let mut transition = json!({"id":"extra", "source":"idle", "event":"pulse"});
        transition[field] = value;
        assets.write("extra.json", json!({"transitions":[transition]}));
        assets.expect_error(&registry, "extra.json", path, reason);
    }
}

#[test]
fn duplicate_ids_report_both_sites_in_manifest_order() {
    let assets = Assets::new();
    let registry = CallbackRegistry::default();
    let files = ["z-first.json", "a-second.json"];
    for (definition, path, archetype) in [
        (
            json!({"states":[{"id":"duplicate", "parent":"region", "kind":"atomic"}]}),
            "$.states[0].id",
            false,
        ),
        (
            json!({"transitions":[{"id":"duplicate", "source":"idle", "event":"pulse"}]}),
            "$.transitions[0].id",
            false,
        ),
        (json!({"id":"duplicate"}), "$.id", true),
    ] {
        assets.write(files[0], definition.clone());
        assets.write(files[1], definition);
        if archetype {
            assets.manifest(&["base.json"], &files);
        } else {
            assets.manifest(&["base.json", files[0], files[1]], &[]);
        }
        let first = assets.0.join(files[0]);
        assets.expect_error(
            &registry,
            files[1],
            path,
            &format!(
                "duplicate ID \"duplicate\"; first declared at {}:{path}",
                first.display(),
            ),
        );
    }
}

#[test]
fn fallback_cannot_enter_a_default_child_of_an_optional_compound() {
    let assets = Assets::new();
    assets.manifest(&["base.json", "extra.json"], &[]);
    assets.write(
        "extra.json",
        json!({"states":[
            {"id":"optional", "parent":"region", "kind":"compound", "initial":"default_child"},
            {"id":"default_child", "parent":"optional", "kind":"atomic"},
            {"id":"alternate", "parent":"region", "kind":"atomic",
              "on_revoke":{"policy":"fallback", "target":"default_child"}},
        ]}),
    );
    assets.expect_error(
        &CallbackRegistry::default(),
        "extra.json",
        "$.states[2].id",
        "fallback must target a distinct, unconditional state in the same region",
    );
}

#[test]
fn ordinary_transitions_cannot_target_another_parallel_region() {
    let assets = Assets::new();
    assets.manifest(&["base.json", "extra.json"], &[]);
    assets.write("extra.json", json!({
        "states":[{"id":"other_region", "parent":"actor.alive", "kind":"atomic"}],
        "transitions":[{"id":"cross", "source":"idle", "target":"other_region", "event":"pulse"}],
    }));
    assets.expect_error(
        &CallbackRegistry::default(),
        "extra.json",
        "$.transitions[0].id",
        "ordinary transitions cannot cross parallel regions",
    );
}

#[test]
fn ordered_candidates_can_enter_an_always_then_after_chain() {
    let assets = Assets::new();
    assets.manifest(
        &["base.json", "z-first.json", "a-second.json"],
        &["granted.json", "ungranted.json"],
    );
    assets.write("z-first.json", json!({"transitions":[
        {"id":"z-first", "source":"idle", "event":"choose", "target":"default_child"},
        {"id":"a-later-in-file", "source":"idle", "event":"choose", "target":"other"},
        {"id":"high-priority", "source":"idle", "event":"choose", "target":"other", "priority":1,
          "guard":{"name":"matches_payload", "args":7}},
    ]}));
    assets.write(
        "a-second.json",
        json!({
            "events":["choose"],
            "states":[
                {"id":"optional", "parent":"region", "kind":"compound", "initial":"default_child"},
                {"id":"default_child", "parent":"optional", "kind":"atomic"},
                {"id":"waiting", "parent":"region", "kind":"atomic"},
                {"id":"other", "parent":"region", "kind":"atomic"},
            ],
            "transitions":[
                {"id":"a-later-file", "source":"idle", "event":"choose", "target":"other"},
                {"id":"settle", "source":"default_child", "type":"always", "target":"waiting"},
                {"id":"expire", "source":"waiting", "type":"after", "delay_ms":15, "target":"idle"},
            ],
        }),
    );
    assets.write(
        "granted.json",
        json!({"id":"granted", "enable_states":["optional", "waiting", "other"]}),
    );
    assets.write(
        "ungranted.json",
        json!({"id":"ungranted", "enable_states":["waiting", "other"]}),
    );

    let runtime = assets.load(&callbacks()).unwrap();
    let granted = runtime.archetype_id("granted").unwrap();
    let ungranted = runtime.archetype_id("ungranted").unwrap();
    let ordinary = runtime.custom_event("choose", 0).unwrap();
    let priority = runtime.custom_event("choose", 7).unwrap();
    let mut app = App::new();
    app.insert_resource(runtime)
        .insert_resource(RuntimeSettings {
            fixed_timestep: Duration::from_millis(10),
            ..Default::default()
        })
        .add_plugins(ActorRuntimePlugin);
    let allowed = spawn_actor(app.world_mut(), granted).unwrap();
    let denied = spawn_actor(app.world_mut(), ungranted).unwrap();
    let send = |app: &mut App, target, sequence, event| {
        app.world_mut()
            .write_message(ActorMessage {
                target,
                order: ActorOrder {
                    producer: 0,
                    sequence,
                },
                event,
            })
            .unwrap();
    };
    let active = |app: &App, entity: Entity, state: &str| {
        let runtime = app.world().resource::<ActorRuntime>();
        let actor = app.world().get::<ActorInstance>(entity).unwrap();
        assert!(actor.fault().is_none(), "actor fault: {:?}", actor.fault());
        assert!(
            actor.is_active(runtime, runtime.state_key(state).unwrap()),
            "{state} not active"
        );
    };
    let tick = |app: &mut App| app.world_mut().run_schedule(FixedUpdate);

    send(&mut app, allowed, 1, ordinary);
    send(&mut app, denied, 1, ordinary);
    tick(&mut app);
    active(&app, allowed, "waiting"); // First equal-priority candidate, then always in the same tick.
    active(&app, denied, "other"); // The default child does not bypass permission for its optional parent.
    tick(&mut app);
    active(&app, allowed, "waiting");
    tick(&mut app);
    active(&app, allowed, "idle"); // 15 ms rounds up to two 10 ms ticks.

    send(&mut app, allowed, 2, priority);
    tick(&mut app);
    active(&app, allowed, "other");
}

#[test]
fn due_after_transitions_apply_and_remove_state_contributions() {
    let assets = Assets::new();
    assets.manifest(&["base.json", "slow.json"], &["walker.json"]);
    assets.write("slow.json", json!({
        "states":[
            {"id":"slowed", "parent":"region", "kind":"atomic", "blocks":["walk"],
              "modifiers":{"movement.speed_multiplier":0.25}, "entry":["mark"], "exit":["mark"]},
            {"id":"steady", "parent":"actor.alive", "kind":"atomic",
              "modifiers":{"movement.speed_multiplier":2.0}},
        ],
        "transitions":[
            {"id":"slow", "source":"idle", "type":"after", "delay_ms":15, "target":"slowed"},
            {"id":"recover", "source":"slowed", "type":"after", "delay_ms":10, "target":"idle"},
        ],
    }));
    assets.write(
        "walker.json",
        json!({"id":"walker", "grant_capabilities":["walk"], "enable_states":["slowed"]}),
    );
    let mut registry = CallbackRegistry::default();
    registry
        .register_action("mark", |_, writer| {
            writer.signal(1);
            Ok(())
        })
        .unwrap();

    let runtime = assets.load(&registry).unwrap();
    let walker = runtime.archetype_id("walker").unwrap();
    let walk = runtime.capability_id("walk").unwrap();
    let idle = runtime.state_key("idle").unwrap();
    let slowed = runtime.state_key("slowed").unwrap();
    let steady = runtime.state_key("steady").unwrap();
    let mut app = App::new();
    app.insert_resource(runtime)
        .insert_resource(RuntimeSettings {
            fixed_timestep: Duration::from_millis(10),
            ..Default::default()
        })
        .add_plugins(ActorRuntimePlugin);
    let entity = spawn_actor(app.world_mut(), walker).unwrap();

    let assert_phase = |app: &App, is_slowed: bool, effects: &[(Entity, ActorEffect)]| {
        let world = app.world();
        let runtime = world.resource::<ActorRuntime>();
        let actor = world.get::<ActorInstance>(entity).unwrap();
        assert_eq!(actor.fault(), None);
        assert_eq!(actor.is_active(runtime, idle), !is_slowed);
        assert_eq!(actor.is_active(runtime, slowed), is_slowed);
        assert!(actor.is_active(runtime, steady));
        assert_eq!(actor.has_capability(walk), !is_slowed);
        assert_eq!(
            actor.modifiers().speed_multiplier,
            if is_slowed { 0.5 } else { 2.0 },
        );
        assert_eq!(world.resource::<ActorEffects>().effects(), effects);
    };
    let tick = |app: &mut App| app.world_mut().run_schedule(FixedUpdate);
    let changed = [(entity, ActorEffect::Signal(1))];

    tick(&mut app);
    assert_phase(&app, false, &[]); // Not yet due.
    tick(&mut app);
    assert_phase(&app, true, &changed);
    tick(&mut app);
    assert_phase(&app, false, &changed);
}

#[test]
fn ability_definitions_validate_and_parse() {
    let assets = Assets::new();
    let registry = CallbackRegistry::default();
    assets.manifest(&["base.json", "abilities.json"], &[]);
    assets.write(
        "abilities.json",
        json!({
            "events": ["ability.request", "ability.phase", "ability.finish"],
            "capabilities": ["attack"],
            "abilities": [
                {"id": "instant", "template": "instant"},
                {"id": "cast", "template": "cast", "preparation_ms": 10,
                 "execution_ms": 20, "recovery_ms": 30, "requires": ["walk"],
                 "blocks": ["attack"],
                 "modifiers": {"movement.speed_multiplier": 0.5, "movement.locked": true}},
                {"id": "charge", "template": "charge"},
                {"id": "channel", "template": "channel"},
                {"id": "toggle", "template": "toggle"},
            ],
        }),
    );
    let runtime = assets.load(&registry).unwrap();
    assert_eq!(runtime.ability_count(), 5);
    let cast = runtime.ability_id("cast").unwrap();
    let spec = runtime.ability_spec(cast).unwrap();
    assert_eq!(spec.template, AbilityTemplate::Cast);
    assert_eq!(spec.preparation, Duration::from_millis(10));
    assert_eq!(spec.execution, Duration::from_millis(20));
    assert_eq!(spec.recovery, Duration::from_millis(30));
    for (name, template) in [
        ("instant", AbilityTemplate::Instant),
        ("charge", AbilityTemplate::Charge),
        ("channel", AbilityTemplate::Channel),
        ("toggle", AbilityTemplate::Toggle),
    ] {
        let id = runtime.ability_id(name).unwrap();
        assert_eq!(runtime.ability_spec(id).unwrap().template, template);
    }

    for (ability, path, reason) in [
        (
            json!({"id": "bad", "requires": ["warp"]}),
            "$.abilities[0].requires[0]",
            "unknown capability \"warp\"",
        ),
        (
            json!({"id": "bad", "requires": ["walk"], "blocks": ["walk"]}),
            "$.abilities[0].id",
            "ability blocks one of its own required capabilities",
        ),
        (
            json!({"id": "bad", "modifiers": {"movement.speed_multiplier": 9.0}}),
            "$.abilities[0].modifiers[\"movement.speed_multiplier\"]",
            "expected a finite multiplier in 0..=8",
        ),
    ] {
        assets.write("abilities.json", json!({"abilities": [ability]}));
        assets.expect_error(&registry, "abilities.json", path, reason);
    }
}

#[test]
fn internal_ability_events_are_not_public_custom_events() {
    let assets = Assets::new();
    assets.manifest(&["base.json", "extra.json"], &[]);
    assets.write(
        "extra.json",
        json!({
            "events": ["ability.request", "ability.phase", "ability.finish"],
        }),
    );
    let runtime = assets.load(&CallbackRegistry::default()).unwrap();
    for name in ["ability.request", "ability.phase", "ability.finish"] {
        assert!(runtime.event_id(name).is_some(), "{name} is declared");
        assert!(
            runtime.custom_event(name, 0).is_none(),
            "{name} must not be constructible as a custom event"
        );
    }
    assert!(runtime.custom_event("pulse", 0).is_some());

    // Legacy reserved names are rejected in the shared compile validation at
    // their declaration site, whether or not a transition references them.
    for name in [
        "attack",
        "attack.heavy",
        "action.finished",
        "capabilities.changed",
    ] {
        assets.write(
            "extra.json",
            json!({
                "events": [name],
                "transitions": [{"id": "legacy", "source": "idle", "event": name}],
            }),
        );
        assets.expect_error(
            &CallbackRegistry::default(),
            "extra.json",
            "$.events[0]",
            &format!("event {name:?} is reserved for the dispatcher"),
        );
    }
}

#[test]
fn json_duplicate_declarations_are_idempotent_for_sets_but_not_definitions() {
    let assets = Assets::new();
    assets.manifest(&["base.json", "extra.json"], &[]);
    // Capabilities and events are set-like declarations in JSON: repeating
    // them in another fragment (or in the same list) keeps the first ID.
    assets.write(
        "extra.json",
        json!({
            "capabilities": ["walk", "flight", "flight"],
            "events": ["pulse", "pulse", "freeze"],
            "states": [{"id": "extra", "parent": "region", "kind": "atomic"}],
            "transitions": [{"id": "extra.noop", "source": "idle", "event": "freeze"}],
        }),
    );
    let runtime = assets.load(&CallbackRegistry::default()).unwrap();
    assert_eq!(runtime.capability_id("walk").unwrap().index(), 0);
    assert_eq!(runtime.capability_id("flight").unwrap().index(), 1);
    assert_eq!(runtime.event_id("pulse").unwrap().index(), 2);
    assert_eq!(runtime.event_id("freeze").unwrap().index(), 3);
    assert!(runtime.custom_event("freeze", 0).is_some());

    // Definitions still have unique IDs with the first declaration reported.
    assets.write(
        "extra.json",
        json!({
            "states": [{"id": "idle", "parent": "region", "kind": "atomic"}],
        }),
    );
    let first = assets.0.join("base.json");
    assets.expect_error(
        &CallbackRegistry::default(),
        "extra.json",
        "$.states[0].id",
        &format!(
            "duplicate ID \"idle\"; first declared at {}:$.states[4].id",
            first.display()
        ),
    );
}

#[test]
fn abilities_share_one_state_graph() {
    fn build(count: usize) -> (usize, usize) {
        let assets = Assets::new();
        assets.manifest(&["base.json", "action.json"], &[]);
        let abilities: Vec<Value> = (0..count)
            .map(|i| {
                json!({
                    "id": format!("ability{i}"),
                    "template": if i % 2 == 0 { "channel" } else { "cast" },
                    "preparation_ms": 10,
                    "execution_ms": 20,
                    "recovery_ms": 30,
                })
            })
            .collect();
        assets.write(
            "action.json",
            json!({
                "events": ["ability.request", "ability.phase", "ability.finish"],
                "states": [
                    {"id": "action", "parent": "actor.alive", "kind": "compound",
                     "initial": "action.none"},
                    {"id": "action.none", "parent": "action", "kind": "atomic"},
                    {"id": "action.executing", "parent": "action", "kind": "atomic",
                     "executes_ability": true,
                     "on_revoke": {"policy": "fallback", "target": "action.none"}},
                ],
                "transitions": [
                    {"id": "ability.start", "source": "action.none",
                     "event": "ability.request", "target": "action.executing"},
                    {"id": "ability.repeat", "source": "action.executing",
                     "event": "ability.request"},
                    {"id": "ability.phase", "source": "action.executing",
                     "event": "ability.phase"},
                    {"id": "ability.finish", "source": "action.executing",
                     "event": "ability.finish", "target": "action.none"},
                ],
                "abilities": abilities,
            }),
        );
        let runtime = assets.load(&CallbackRegistry::default()).unwrap();
        (runtime.state_count(), runtime.ability_count())
    }

    let (small_states, small_abilities) = build(1);
    let (large_states, large_abilities) = build(64);
    assert_eq!(small_states, large_states);
    assert_eq!(small_states, 8);
    assert_eq!(small_abilities, 1);
    assert_eq!(large_abilities, 64);
}

#[test]
fn json_cast_ability_drives_shared_execution_phases() {
    let assets = Assets::new();
    assets.manifest(&["base.json", "action.json"], &["tester.json"]);
    assets.write(
        "action.json",
        json!({
            "events": ["ability.request", "ability.phase", "ability.finish"],
            "states": [
                {"id": "action", "parent": "actor.alive", "kind": "compound",
                 "initial": "action.none"},
                {"id": "action.none", "parent": "action", "kind": "atomic"},
                {"id": "action.executing", "parent": "action", "kind": "atomic",
                 "executes_ability": true,
                 "on_revoke": {"policy": "fallback", "target": "action.none"}},
            ],
            "transitions": [
                {"id": "ability.start", "source": "action.none",
                 "event": "ability.request", "target": "action.executing"},
                {"id": "ability.repeat", "source": "action.executing",
                 "event": "ability.request"},
                {"id": "ability.phase", "source": "action.executing",
                 "event": "ability.phase"},
                {"id": "ability.finish", "source": "action.executing",
                 "event": "ability.finish", "target": "action.none"},
            ],
            "abilities": [
                {"id": "cast", "template": "cast", "preparation_ms": 10,
                 "execution_ms": 20, "recovery_ms": 10},
            ],
        }),
    );
    assets.write(
        "tester.json",
        json!({"id": "tester", "enable_states": ["action.executing"]}),
    );
    let runtime = assets.load(&CallbackRegistry::default()).unwrap();
    let tester = runtime.archetype_id("tester").unwrap();
    let request = runtime.request_ability("cast").unwrap();
    let mut app = App::new();
    app.insert_resource(runtime)
        .insert_resource(RuntimeSettings {
            fixed_timestep: Duration::from_millis(10),
            ..Default::default()
        })
        .add_plugins(ActorRuntimePlugin);
    let entity = spawn_actor(app.world_mut(), tester).unwrap();
    app.world_mut()
        .write_message(ActorMessage {
            target: entity,
            order: ActorOrder {
                producer: 0,
                sequence: 1,
            },
            event: request,
        })
        .unwrap();
    let tick = |app: &mut App| app.world_mut().run_schedule(FixedUpdate);
    let phase = |app: &App| {
        let actor = app.world().get::<ActorInstance>(entity).unwrap();
        assert_eq!(actor.fault(), None);
        actor.action().map(|action| action.phase)
    };

    tick(&mut app);
    assert_eq!(phase(&app), Some(AbilityPhase::Preparing));
    tick(&mut app);
    assert_eq!(phase(&app), Some(AbilityPhase::Executing));
    tick(&mut app);
    assert_eq!(phase(&app), Some(AbilityPhase::Executing));
    tick(&mut app);
    assert_eq!(phase(&app), Some(AbilityPhase::Recovering));
    tick(&mut app);
    assert_eq!(phase(&app), None);
    assert!(
        app.world()
            .resource::<ActorEffects>()
            .diagnostics()
            .is_empty()
    );
}
