#![cfg(all(feature = "effects", feature = "assets-json"))]

use std::path::Path;
use std::time::Duration;

use actor_runtime::prelude::*;
use actor_runtime::{CallbackRegistry, load_actor_runtime, prototype};
use bevy::prelude::*;

fn demo_app() -> App {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/demo/manifest.json");
    let runtime = load_actor_runtime(&manifest, &CallbackRegistry::demo()).unwrap();
    let mut app = App::new();
    app.insert_resource(runtime)
        .insert_resource(RuntimeSettings {
            fixed_timestep: Duration::from_millis(10),
            ..Default::default()
        })
        .add_plugins((ActorRuntimePlugin, EffectPlugin));
    app
}

fn spawn_with_sets(app: &mut App, archetype: &str) -> Entity {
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

fn tick(app: &mut App) {
    app.world_mut().run_schedule(FixedUpdate);
}

fn request(app: &mut App, target: Entity, order: ActorOrder, command: EffectCommand) {
    app.world_mut().write_message(EffectRequest {
        target,
        order,
        command,
    });
}

#[test]
fn demo_json_loads_and_has_all_definitions() {
    let app = demo_app();
    let runtime = app.world().resource::<ActorRuntime>();
    assert_eq!(runtime.effect_registry().len(), 3);
    let freeze = runtime.effect_id("freeze").unwrap();
    assert_eq!(runtime.effect_registry().name(freeze), Some("freeze"));
}

#[test]
fn json_acceptance_scenario_with_stacking_and_dispel() {
    let mut app = demo_app();
    let producer = ActorProducer::new(1);
    let mut order = producer;
    let player = spawn_with_sets(&mut app, "player");
    let enemy_a = spawn_with_sets(&mut app, "player");
    let enemy_b = spawn_with_sets(&mut app, "player");
    let (freeze, poison, sword, attack, move_speed, health) = {
        let runtime = app.world().resource::<ActorRuntime>();
        (
            runtime.effect_id("freeze").unwrap(),
            runtime.effect_id("poison").unwrap(),
            runtime.effect_id("flame_sword").unwrap(),
            runtime.attribute_id("Attack").unwrap(),
            runtime.attribute_id("MoveSpeed").unwrap(),
            runtime.attribute_id("Health").unwrap(),
        )
    };
    let (frozen_tag, poisoned_tag, dispel_poison, attack_cap, walk_cap) = {
        let runtime = app.world().resource::<ActorRuntime>();
        (
            runtime.tag_id("State.Frozen").unwrap(),
            runtime.tag_id("State.Poisoned").unwrap(),
            runtime.tag_id("Effect.Debuff.Poison").unwrap(),
            runtime.capability_id("attack").unwrap(),
            runtime.capability_id("walk").unwrap(),
        )
    };

    request(
        &mut app,
        player,
        order.next_order(),
        EffectCommand::Apply {
            effect: sword,
            instigator: None,
        },
    );
    tick(&mut app);
    {
        let attributes = app.world().get::<AttributeSet>(player).unwrap();
        assert_eq!(attributes.get(attack), 34.5);
        assert_eq!(attributes.get(move_speed), 5.0);
        assert_eq!(attributes.get(health), 100.0);
    }

    request(
        &mut app,
        player,
        order.next_order(),
        EffectCommand::Apply {
            effect: freeze,
            instigator: Some(enemy_a),
        },
    );
    request(
        &mut app,
        player,
        order.next_order(),
        EffectCommand::Apply {
            effect: freeze,
            instigator: Some(enemy_b),
        },
    );
    tick(&mut app);
    {
        let tags = app.world().get::<TagSet>(player).unwrap();
        assert!(tags.has(frozen_tag));
        let attributes = app.world().get::<AttributeSet>(player).unwrap();
        assert_eq!(attributes.get(move_speed), 0.0);
        let active = app.world().get::<ActiveEffects>(player).unwrap();
        assert_eq!(active.len(), 3);
    }
    tick(&mut app);
    {
        let actor = app.world().get::<ActorInstance>(player).unwrap();
        assert!(!actor.has_capability(walk_cap));
        assert!(!actor.has_capability(attack_cap));
    }

    // Poison from the same instigator stacks up to five; execute_on_apply
    // fires once per application.
    for _ in 0..6 {
        request(
            &mut app,
            player,
            order.next_order(),
            EffectCommand::Apply {
                effect: poison,
                instigator: Some(enemy_a),
            },
        );
    }
    tick(&mut app);
    {
        let active = app.world().get::<ActiveEffects>(player).unwrap();
        let poison_instance = active
            .iter()
            .find(|effect| effect.definition == poison)
            .unwrap();
        assert_eq!(poison_instance.stacks, 5);
        let tags = app.world().get::<TagSet>(player).unwrap();
        assert!(tags.has(poisoned_tag));
    }
    // Health: 6 initial execute_on_apply hits of 10 => 40 remaining.
    tick(&mut app);
    {
        let attributes = app.world().get::<AttributeSet>(player).unwrap();
        assert_eq!(attributes.get(health), 40.0);
    }

    // Dispel only poison; freeze instances remain and still block capabilities.
    let dispel = TagQuery::from_tags(
        app.world().resource::<ActorRuntime>().tag_registry(),
        ["Effect.Debuff.Poison"],
    )
    .unwrap();
    request(
        &mut app,
        player,
        order.next_order(),
        EffectCommand::Dispel { query: dispel },
    );
    tick(&mut app);
    {
        let tags = app.world().get::<TagSet>(player).unwrap();
        assert!(!tags.has(poisoned_tag));
        assert!(tags.has(frozen_tag));
        let active = app.world().get::<ActiveEffects>(player).unwrap();
        assert_eq!(active.len(), 3);
    }
    let events = app
        .world()
        .resource::<Messages<EffectEvent>>()
        .iter_current_update_messages()
        .cloned()
        .collect::<Vec<_>>();
    assert!(
        events
            .iter()
            .any(|event| matches!(event.kind, EffectEventKind::Removed(RemovalReason::Dispel)))
    );
    let _ = dispel_poison;

    // Let both freezes expire (applied at tick 3, expire at tick 183).
    let mut expired = false;
    for _ in 0..200 {
        tick(&mut app);
        if app
            .world()
            .get::<TagSet>(player)
            .is_some_and(|tags| !tags.has(frozen_tag))
        {
            expired = true;
            break;
        }
    }
    assert!(expired);
    // Permission removal is collected in UpdateCapabilities of the expiry tick.
    tick(&mut app);
    {
        let actor = app.world().get::<ActorInstance>(player).unwrap();
        assert!(actor.has_capability(walk_cap));
        assert!(actor.has_capability(attack_cap));
        let attributes = app.world().get::<AttributeSet>(player).unwrap();
        assert_eq!(attributes.get(move_speed), 5.0);
        // Damage already dealt is never restored.
        assert_eq!(attributes.get(health), 40.0);
    }

    // Remove the permanent sword; all reversible contributions are gone.
    let sword_instance = {
        let active = app.world().get::<ActiveEffects>(player).unwrap();
        active
            .iter()
            .find(|effect| effect.definition == sword)
            .unwrap()
            .instance
    };
    request(
        &mut app,
        player,
        order.next_order(),
        EffectCommand::Remove {
            instance: sword_instance,
        },
    );
    tick(&mut app);
    {
        let attributes = app.world().get::<AttributeSet>(player).unwrap();
        assert_eq!(attributes.get(attack), 10.0);
        assert_eq!(attributes.get(move_speed), 5.0);
        assert_eq!(attributes.get(health), 40.0);
    }
}

// --- Programmatic effect helpers -------------------------------------------------

fn app_with_effects(runtime: ActorRuntime, effects: EffectRegistry) -> App {
    let mut app = App::new();
    app.insert_resource(runtime)
        .insert_resource(effects)
        .insert_resource(RuntimeSettings {
            fixed_timestep: Duration::from_millis(10),
            ..Default::default()
        })
        .add_plugins((ActorRuntimePlugin, EffectPlugin));
    app
}

fn custom_app(build: impl FnOnce(&AttributeRegistry, &TagRegistry) -> EffectRegistry) -> App {
    let runtime = prototype().unwrap();
    let effects = build(runtime.attribute_registry(), runtime.tag_registry());
    app_with_effects(runtime, effects)
}

fn custom_app_runtime(build: impl FnOnce(&ActorRuntime) -> EffectRegistry) -> App {
    let runtime = prototype().unwrap();
    let effects = build(&runtime);
    app_with_effects(runtime, effects)
}

fn spawn_bare(app: &mut App) -> Entity {
    let archetype = app
        .world()
        .resource::<ActorRuntime>()
        .archetype_id("player")
        .unwrap();
    spawn_actor(app.world_mut(), archetype).unwrap()
}

fn spawn_sets(app: &mut App) -> Entity {
    let runtime = app.world().resource::<ActorRuntime>();
    let archetype = runtime.archetype_id("player").unwrap();
    let attributes = AttributeSet::new(runtime.attribute_registry());
    let tags = TagSet::new(runtime.tag_registry());
    let entity = spawn_actor(app.world_mut(), archetype).unwrap();
    app.world_mut()
        .entity_mut(entity)
        .insert((attributes, tags));
    entity
}

fn current_events(app: &mut App) -> Vec<EffectEvent> {
    app.world_mut()
        .resource_mut::<Messages<EffectEvent>>()
        .drain()
        .collect()
}

fn attr_id(app: &App, name: &str) -> AttributeId {
    app.world()
        .resource::<ActorRuntime>()
        .attribute_id(name)
        .unwrap()
}

fn effect_id(app: &App, name: &str) -> EffectId {
    app.world().resource::<EffectRegistry>().id(name).unwrap()
}

fn apply(
    app: &mut App,
    target: Entity,
    order: &mut ActorProducer,
    effect: EffectId,
    instigator: Option<Entity>,
) {
    request(
        app,
        target,
        order.next_order(),
        EffectCommand::Apply { effect, instigator },
    );
}

fn remove(app: &mut App, target: Entity, order: &mut ActorProducer, instance: EffectInstanceId) {
    request(
        app,
        target,
        order.next_order(),
        EffectCommand::Remove { instance },
    );
}

fn instance_for(app: &App, target: Entity, effect: EffectId) -> Option<EffectInstanceId> {
    app.world().get::<ActiveEffects>(target).and_then(|active| {
        active
            .iter()
            .find(|active| active.definition == effect)
            .map(|active| active.instance)
    })
}

fn active_for(app: &App, target: Entity, effect: EffectId) -> Option<ActiveEffect> {
    app.world().get::<ActiveEffects>(target).and_then(|active| {
        active
            .iter()
            .find(|active| active.definition == effect)
            .cloned()
    })
}

// --- Acceptance and lifecycle scenarios ----------------------------------------

#[test]
fn independent_freezes_remove_one_leaves_movement_blocked_until_last_expires() {
    let mut app = demo_app();
    let producer = ActorProducer::new(1);
    let mut order = producer;
    let player = spawn_with_sets(&mut app, "player");
    let enemy_a = spawn_with_sets(&mut app, "player");
    let enemy_b = spawn_with_sets(&mut app, "player");
    let freeze = {
        let runtime = app.world().resource::<ActorRuntime>();
        runtime.effect_id("freeze").unwrap()
    };
    let walk = app
        .world()
        .resource::<ActorRuntime>()
        .capability_id("walk")
        .unwrap();
    let frozen = app
        .world()
        .resource::<ActorRuntime>()
        .tag_id("State.Frozen")
        .unwrap();

    apply(&mut app, player, &mut order, freeze, Some(enemy_a));
    apply(&mut app, player, &mut order, freeze, Some(enemy_b));
    tick(&mut app);
    assert_eq!(app.world().get::<ActiveEffects>(player).unwrap().len(), 2);
    assert!(app.world().get::<TagSet>(player).unwrap().has(frozen));
    tick(&mut app);
    assert!(
        !app.world()
            .get::<ActorInstance>(player)
            .unwrap()
            .has_capability(walk)
    );

    let first = app
        .world()
        .get::<ActiveEffects>(player)
        .unwrap()
        .iter()
        .next()
        .unwrap()
        .instance;
    remove(&mut app, player, &mut order, first);
    tick(&mut app);
    assert_eq!(app.world().get::<ActiveEffects>(player).unwrap().len(), 1);
    assert!(app.world().get::<TagSet>(player).unwrap().has(frozen));
    tick(&mut app);
    // The remaining freeze still blocks movement.
    assert!(
        !app.world()
            .get::<ActorInstance>(player)
            .unwrap()
            .has_capability(walk)
    );

    // Advance until the remaining freeze naturally expires (applied on tick 1).
    let mut restored = false;
    for _ in 0..190 {
        tick(&mut app);
        if app
            .world()
            .get::<ActiveEffects>(player)
            .is_none_or(ActiveEffects::is_empty)
        {
            tick(&mut app);
            restored = app
                .world()
                .get::<ActorInstance>(player)
                .unwrap()
                .has_capability(walk);
            break;
        }
    }
    assert!(restored);
    assert!(!app.world().get::<TagSet>(player).unwrap().has(frozen));
}

#[test]
fn one_item_can_carry_multiple_modifiers_for_the_same_attribute_and_unequip_restores() {
    let mut app = demo_app();
    let mut order = ActorProducer::new(2);
    let player = spawn_with_sets(&mut app, "player");
    let sword = effect_id(&app, "flame_sword");
    let attack = attr_id(&app, "Attack");
    assert_eq!(
        app.world().get::<AttributeSet>(player).unwrap().get(attack),
        10.0
    );

    apply(&mut app, player, &mut order, sword, None);
    tick(&mut app);
    let attributes = app.world().get::<AttributeSet>(player).unwrap();
    assert_eq!(attributes.get(attack), 34.5);
    let active = active_for(&app, player, sword).unwrap();
    assert_eq!(active.modifier_sources.len(), 2);
    assert_ne!(active.modifier_sources[0], active.modifier_sources[1]);
    assert_ne!(active.source, active.modifier_sources[0]);
    assert_ne!(active.source, active.modifier_sources[1]);

    // Stacking is independent for this definition, so a second copy stacks
    // another pair of modifiers using distinct child source tokens.
    apply(&mut app, player, &mut order, sword, None);
    tick(&mut app);
    assert_eq!(
        app.world().get::<AttributeSet>(player).unwrap().get(attack),
        65.0
    );
    assert_eq!(app.world().get::<ActiveEffects>(player).unwrap().len(), 2);

    let instance = active_for(&app, player, sword).unwrap().instance;
    remove(&mut app, player, &mut order, instance);
    tick(&mut app);
    assert_eq!(
        app.world().get::<AttributeSet>(player).unwrap().get(attack),
        34.5
    );
    let remaining = active_for(&app, player, sword).unwrap();
    remove(&mut app, player, &mut order, remaining.instance);
    tick(&mut app);
    assert_eq!(
        app.world().get::<AttributeSet>(player).unwrap().get(attack),
        10.0
    );
    assert!(app.world().get::<ActiveEffects>(player).unwrap().is_empty());
}

#[test]
fn periodic_execution_observes_half_open_duration_boundaries() {
    let mut app = custom_app(|attrs, tags| {
        let health = attrs.id("Health").unwrap();
        EffectRegistry::builder(attrs, tags)
            .effect(
                EffectDefinitionBuilder::new("poison")
                    .ticks(7)
                    .period(PeriodPolicy {
                        ticks: 2,
                        execute_on_apply: false,
                    })
                    .execution(EffectExecution::Consume {
                        attribute: health,
                        amount: 10.0,
                    }),
            )
            .build()
            .unwrap()
    });
    let mut order = ActorProducer::new(3);
    let player = spawn_sets(&mut app);
    let poison = effect_id(&app, "poison");
    let health = attr_id(&app, "Health");
    // Applied on tick 1; expires on tick 8. Periods execute at 3, 5, 7 only.
    apply(&mut app, player, &mut order, poison, None);
    tick(&mut app);
    assert_eq!(
        app.world().get::<AttributeSet>(player).unwrap().get(health),
        100.0
    );
    let events = current_events(&mut app);
    assert!(
        events
            .iter()
            .any(|event| event.kind == EffectEventKind::Applied)
    );
    assert!(
        !events
            .iter()
            .any(|event| event.kind == EffectEventKind::PeriodExecuted)
    );

    for expected_tick in 2..=8u32 {
        tick(&mut app);
        let expected_health = match expected_tick {
            2 => 100.0,
            3 => 90.0,
            4 => 90.0,
            5 => 80.0,
            6 => 80.0,
            7 => 70.0,
            8 => 70.0,
            _ => unreachable!(),
        };
        assert_eq!(
            app.world().get::<AttributeSet>(player).unwrap().get(health),
            expected_health,
            "tick {expected_tick}"
        );
        let events = current_events(&mut app);
        let periods = events
            .iter()
            .filter(|event| event.kind == EffectEventKind::PeriodExecuted)
            .count();
        let expiries = events
            .iter()
            .filter(|event| event.kind == EffectEventKind::Removed(RemovalReason::Expired))
            .count();
        if expected_tick == 8 {
            assert_eq!(periods, 0);
            assert_eq!(expiries, 1);
            assert!(
                app.world()
                    .get::<ActiveEffects>(player)
                    .is_none_or(ActiveEffects::is_empty)
            );
        } else if matches!(expected_tick, 3 | 5 | 7) {
            assert_eq!(periods, 1);
            assert_eq!(expiries, 0);
        } else {
            assert_eq!(periods, 0);
            assert_eq!(expiries, 0);
        }
    }
}

#[test]
fn refresh_extends_expiry_but_keeps_period_timing_and_ignores_stale_deadlines() {
    let mut app = custom_app(|attrs, tags| {
        let speed = attrs.id("MoveSpeed").unwrap();
        let health = attrs.id("Health").unwrap();
        EffectRegistry::builder(attrs, tags)
            .effect(
                EffectDefinitionBuilder::new("chill")
                    .ticks(3)
                    .period(PeriodPolicy {
                        ticks: 2,
                        execute_on_apply: false,
                    })
                    .stacking(StackingPolicy::Refresh)
                    .modifier(EffectModifier {
                        attribute: speed,
                        operation: ModifierOp::Add(1.0),
                        priority: 0,
                    })
                    .execution(EffectExecution::Consume {
                        attribute: health,
                        amount: 5.0,
                    }),
            )
            .build()
            .unwrap()
    });
    let mut order = ActorProducer::new(4);
    let player = spawn_sets(&mut app);
    let chill = effect_id(&app, "chill");
    let health = attr_id(&app, "Health");
    let speed = attr_id(&app, "MoveSpeed");

    // Applied on tick 1: expire 4, next period 3.
    apply(&mut app, player, &mut order, chill, None);
    tick(&mut app); // tick 1
    tick(&mut app); // tick 2
    let before = active_for(&app, player, chill).unwrap();
    assert_eq!(before.expire_tick, Some(4));
    assert_eq!(before.next_period_tick, Some(3));
    let old_generation = before.generation;
    // Refresh request is applied on tick 3 after the due period at tick 3.
    apply(&mut app, player, &mut order, chill, None);
    tick(&mut app); // tick 3: period consumes 5; refresh extends expiry to 6.
    let refreshed = active_for(&app, player, chill).unwrap();
    assert_eq!(refreshed.expire_tick, Some(6));
    assert_eq!(refreshed.next_period_tick, Some(5));
    assert!(refreshed.generation > old_generation);
    assert_eq!(
        app.world().get::<AttributeSet>(player).unwrap().get(health),
        95.0
    );
    assert_eq!(
        app.world().get::<AttributeSet>(player).unwrap().get(speed),
        6.0
    );
    let events = current_events(&mut app);
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EffectEventKind::PeriodExecuted)
            .count(),
        1
    );
    assert!(
        events
            .iter()
            .any(|event| event.kind == EffectEventKind::Refreshed)
    );

    // Tick 4: the old expire deadline at 4 is stale and must be ignored.
    tick(&mut app);
    let alive = active_for(&app, player, chill).unwrap();
    assert_eq!(alive.expire_tick, Some(6));
    assert_eq!(
        app.world().get::<AttributeSet>(player).unwrap().get(speed),
        6.0
    );
    let events = current_events(&mut app);
    assert!(
        !events
            .iter()
            .any(|event| event.kind == EffectEventKind::Removed(RemovalReason::Expired))
    );

    // Tick 5: the original period cadence still fires at 3 and 5; it was not
    // reset by the tick-3 refresh. The next period would be 7, beyond expiry.
    tick(&mut app);
    let period_tick = active_for(&app, player, chill).unwrap();
    assert_eq!(period_tick.expire_tick, Some(6));
    assert_eq!(period_tick.next_period_tick, Some(7));
    assert_eq!(
        app.world().get::<AttributeSet>(player).unwrap().get(health),
        90.0
    );
    let events = current_events(&mut app);
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EffectEventKind::PeriodExecuted)
            .count(),
        1
    );

    // Tick 6: expire; no period execution at the expiry tick.
    tick(&mut app);
    assert!(active_for(&app, player, chill).is_none());
    assert_eq!(
        app.world().get::<AttributeSet>(player).unwrap().get(health),
        90.0
    );
    assert_eq!(
        app.world().get::<AttributeSet>(player).unwrap().get(speed),
        5.0
    );
    let events = current_events(&mut app);
    assert!(
        events
            .iter()
            .any(|event| event.kind == EffectEventKind::Removed(RemovalReason::Expired))
    );
    assert!(
        !events
            .iter()
            .any(|event| event.kind == EffectEventKind::PeriodExecuted)
    );
}

#[test]
fn stacking_respects_cap_scope_refresh_and_unified_expiry() {
    let mut app = custom_app(|attrs, tags| {
        let attack = attrs.id("Attack").unwrap();
        EffectRegistry::builder(attrs, tags)
            .effect(
                EffectDefinitionBuilder::new("rage")
                    .ticks(5)
                    .stacking(StackingPolicy::Stack {
                        max_stacks: 3,
                        refresh_duration: true,
                    })
                    .scope(StackScope::ByInstigator)
                    .modifier(EffectModifier {
                        attribute: attack,
                        operation: ModifierOp::Add(5.0),
                        priority: 0,
                    }),
            )
            .effect(
                EffectDefinitionBuilder::new("shared_rage")
                    .ticks(5)
                    .stacking(StackingPolicy::Stack {
                        max_stacks: 2,
                        refresh_duration: true,
                    })
                    .scope(StackScope::ByTarget)
                    .modifier(EffectModifier {
                        attribute: attack,
                        operation: ModifierOp::Add(5.0),
                        priority: 0,
                    }),
            )
            .build()
            .unwrap()
    });
    let mut order = ActorProducer::new(5);
    let player = spawn_sets(&mut app);
    let enemy_a = spawn_sets(&mut app);
    let enemy_b = spawn_sets(&mut app);
    let rage = effect_id(&app, "rage");
    let shared = effect_id(&app, "shared_rage");
    let attack = attr_id(&app, "Attack");
    let get_attack = |app: &App| app.world().get::<AttributeSet>(player).unwrap().get(attack);

    // A reaches 3 stacks at tick 1 (refresh_duration expiry 6).
    for _ in 0..4 {
        apply(&mut app, player, &mut order, rage, Some(enemy_a));
    }
    tick(&mut app);
    let a = active_for(&app, player, rage).unwrap();
    assert_eq!(a.stacks, 3);
    assert_eq!(a.expire_tick, Some(6));
    assert_eq!(get_attack(&app), 25.0);
    tick(&mut app); // tick 2
    // A fourth application at cap still refreshes expiry to 7 (tick 2 + 5).
    apply(&mut app, player, &mut order, rage, Some(enemy_a));
    tick(&mut app); // tick 3
    let a = active_for(&app, player, rage).unwrap();
    assert_eq!(a.stacks, 3);
    assert_eq!(a.expire_tick, Some(8));
    assert_eq!(get_attack(&app), 25.0);
    // B with the same definition is a separate instance under ByInstigator.
    apply(&mut app, player, &mut order, rage, Some(enemy_b));
    apply(&mut app, player, &mut order, rage, Some(enemy_b));
    tick(&mut app); // tick 4: B has 2 stacks.
    assert_eq!(get_attack(&app), 35.0);
    let instances: Vec<_> = app
        .world()
        .get::<ActiveEffects>(player)
        .unwrap()
        .iter()
        .filter(|effect| effect.definition == rage)
        .cloned()
        .collect();
    assert_eq!(instances.len(), 2);
    assert!(
        instances
            .iter()
            .any(|effect| effect.instigator == Some(enemy_a) && effect.stacks == 3)
    );
    assert!(
        instances
            .iter()
            .any(|effect| effect.instigator == Some(enemy_b) && effect.stacks == 2)
    );

    // ByTarget combines applications regardless of instigator.
    apply(&mut app, player, &mut order, shared, Some(enemy_a));
    apply(&mut app, player, &mut order, shared, Some(enemy_b));
    tick(&mut app); // tick 5: shared has 2 stacks -> +10.
    assert_eq!(get_attack(&app), 45.0);

    // Advance to A expiry (tick 8): A was refreshed on tick 3 to expire at 8.
    // At tick 8 A expires, B expires at 9, shared expires at 10.
    tick(&mut app); // tick 6
    tick(&mut app); // tick 7
    tick(&mut app); // tick 8
    let remaining: Vec<_> = app
        .world()
        .get::<ActiveEffects>(player)
        .unwrap()
        .iter()
        .filter(|effect| effect.definition == rage)
        .cloned()
        .collect();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].instigator, Some(enemy_b));
    assert_eq!(get_attack(&app), 30.0); // base 10 + B(10) + shared(10) + A removed.
    tick(&mut app); // tick 9: B expires -> base + shared.
    assert_eq!(get_attack(&app), 20.0);
    tick(&mut app); // tick 10: shared expires.
    assert_eq!(get_attack(&app), 10.0);
}

#[test]
fn dispel_filters_by_effect_tags_hierarchically_and_clear_removes_all() {
    let mut app = demo_app();
    let mut order = ActorProducer::new(6);
    let player = spawn_with_sets(&mut app, "player");
    let enemy = spawn_with_sets(&mut app, "player");
    let sword = effect_id(&app, "flame_sword");
    let freeze = effect_id(&app, "freeze");
    let poison = effect_id(&app, "poison");
    let registry = |app: &App| {
        app.world()
            .resource::<ActorRuntime>()
            .effect_registry()
            .clone()
    };
    apply(&mut app, player, &mut order, sword, None);
    apply(&mut app, player, &mut order, freeze, Some(enemy));
    apply(&mut app, player, &mut order, poison, Some(enemy));
    tick(&mut app);
    assert_eq!(app.world().get::<ActiveEffects>(player).unwrap().len(), 3);

    // Parent query Effect.Debuff matches children Freeze and Poison, not gear.
    let debuffs = TagQuery::from_tags(
        app.world().resource::<ActorRuntime>().tag_registry(),
        ["Effect.Debuff"],
    )
    .unwrap();
    request(
        &mut app,
        player,
        order.next_order(),
        EffectCommand::Dispel { query: debuffs },
    );
    tick(&mut app);
    let active = app.world().get::<ActiveEffects>(player).unwrap();
    assert_eq!(active.len(), 1);
    assert_eq!(active.iter().next().unwrap().definition, sword);
    let _ = registry;

    apply(&mut app, player, &mut order, poison, Some(enemy));
    tick(&mut app);
    let poison_only = TagQuery::from_tags(
        app.world().resource::<ActorRuntime>().tag_registry(),
        ["Effect.Debuff.Poison"],
    )
    .unwrap();
    request(
        &mut app,
        player,
        order.next_order(),
        EffectCommand::Dispel { query: poison_only },
    );
    tick(&mut app);
    assert_eq!(app.world().get::<ActiveEffects>(player).unwrap().len(), 1);

    request(&mut app, player, order.next_order(), EffectCommand::Clear);
    tick(&mut app);
    assert!(
        app.world()
            .get::<ActiveEffects>(player)
            .is_none_or(ActiveEffects::is_empty)
    );
    assert_eq!(
        app.world()
            .get::<AttributeSet>(player)
            .unwrap()
            .get(attr_id(&app, "Attack")),
        10.0
    );
}

#[test]
fn expiry_and_remove_in_the_same_tick_remove_once_without_duplicate_events() {
    let mut app = custom_app(|attrs, tags| {
        let attack = attrs.id("Attack").unwrap();
        EffectRegistry::builder(attrs, tags)
            .effect(
                EffectDefinitionBuilder::new("short_buff")
                    .ticks(2)
                    .modifier(EffectModifier {
                        attribute: attack,
                        operation: ModifierOp::Add(3.0),
                        priority: 0,
                    }),
            )
            .build()
            .unwrap()
    });
    let mut order = ActorProducer::new(7);
    let player = spawn_sets(&mut app);
    let buff = effect_id(&app, "short_buff");
    let attack = attr_id(&app, "Attack");
    apply(&mut app, player, &mut order, buff, None);
    tick(&mut app); // tick 1, expires tick 3.
    let instance = instance_for(&app, player, buff).unwrap();
    let _ = current_events(&mut app);
    tick(&mut app); // tick 2
    // Both expiry (PreCollect) and Remove request (ApplyEffects) occur tick 3.
    remove(&mut app, player, &mut order, instance);
    tick(&mut app); // tick 3
    assert!(active_for(&app, player, buff).is_none());
    assert_eq!(
        app.world().get::<AttributeSet>(player).unwrap().get(attack),
        10.0
    );
    let removed: Vec<_> = current_events(&mut app)
        .into_iter()
        .filter(|event| {
            event.instance == Some(instance) && matches!(event.kind, EffectEventKind::Removed(_))
        })
        .collect();
    assert_eq!(removed.len(), 1);
    assert_eq!(
        removed[0].kind,
        EffectEventKind::Removed(RemovalReason::Expired)
    );
}

#[test]
fn single_tick_control_effect_gets_one_restricted_dispatch_before_permission_removal() {
    let mut app = custom_app_runtime(|runtime| {
        let attack = runtime.capability_id("attack").unwrap();
        EffectRegistry::builder(runtime.attribute_registry(), runtime.tag_registry())
            .effect(
                EffectDefinitionBuilder::new("one_tick_stun")
                    .ticks(1)
                    .permissions(EffectPermissions {
                        block_capabilities: vec![attack],
                        ..Default::default()
                    }),
            )
            .build()
            .unwrap()
    });
    let mut order = ActorProducer::new(8);
    let player = spawn_sets(&mut app);
    let stun = effect_id(&app, "one_tick_stun");
    let attack = app
        .world()
        .resource::<ActorRuntime>()
        .capability_id("attack")
        .unwrap();
    apply(&mut app, player, &mut order, stun, None);
    tick(&mut app); // tick 1: applied; permissions are queued for next tick.
    assert!(app.world().get::<ActiveEffects>(player).unwrap().len() == 1);
    tick(&mut app); // tick 2: Set is consumed before Dispatch; expiry defers Remove.
    assert!(active_for(&app, player, stun).is_none());
    assert!(
        !app.world()
            .get::<ActorInstance>(player)
            .unwrap()
            .has_capability(attack)
    );
    tick(&mut app); // tick 3: deferred Remove is consumed; capability returns.
    assert!(
        app.world()
            .get::<ActorInstance>(player)
            .unwrap()
            .has_capability(attack)
    );
}

#[test]
fn death_and_instigator_cleanup_are_configurable_and_despawn_cleans_schedule() {
    let mut app = custom_app(|attrs, tags| {
        let attack = attrs.id("Attack").unwrap();
        let health = attrs.id("Health").unwrap();
        EffectRegistry::builder(attrs, tags)
            .effect(
                EffectDefinitionBuilder::new("remove_on_death")
                    .ticks(20)
                    .period(PeriodPolicy {
                        ticks: 2,
                        execute_on_apply: false,
                    })
                    .modifier(EffectModifier {
                        attribute: attack,
                        operation: ModifierOp::Add(2.0),
                        priority: 0,
                    })
                    .execution(EffectExecution::Restore {
                        attribute: health,
                        amount: 1.0,
                    })
                    .cleanup(EffectCleanup {
                        on_death: RemovalPolicy::Remove,
                        on_instigator_lost: RemovalPolicy::Remove,
                    }),
            )
            .effect(
                EffectDefinitionBuilder::new("keep_on_death")
                    .ticks(20)
                    .modifier(EffectModifier {
                        attribute: attack,
                        operation: ModifierOp::Add(4.0),
                        priority: 0,
                    })
                    .cleanup(EffectCleanup {
                        on_death: RemovalPolicy::Keep,
                        on_instigator_lost: RemovalPolicy::Keep,
                    }),
            )
            .build()
            .unwrap()
    });
    let mut order = ActorProducer::new(9);
    let player = spawn_sets(&mut app);
    let instigator = spawn_sets(&mut app);
    let enemy = spawn_sets(&mut app);
    let remove_on_death = effect_id(&app, "remove_on_death");
    let keep_on_death = effect_id(&app, "keep_on_death");
    let attack = attr_id(&app, "Attack");

    apply(
        &mut app,
        player,
        &mut order,
        remove_on_death,
        Some(instigator),
    );
    apply(&mut app, player, &mut order, remove_on_death, Some(enemy));
    apply(
        &mut app,
        player,
        &mut order,
        keep_on_death,
        Some(instigator),
    );
    tick(&mut app);
    assert_eq!(
        app.world().get::<AttributeSet>(player).unwrap().get(attack),
        18.0
    );

    // Despawning one instigator removes only effects configured to track it.
    app.world_mut().despawn(instigator);
    assert!(app.world().get_entity(instigator).is_err());
    tick(&mut app);
    let active = app.world().get::<ActiveEffects>(player).unwrap();
    assert_eq!(active.len(), 2);
    assert!(!active.iter().any(|effect| {
        effect.definition == remove_on_death && effect.instigator == Some(instigator)
    }));
    assert!(active.iter().any(|effect| effect.instigator == Some(enemy)));
    assert!(active.iter().any(|effect| {
        effect.definition == keep_on_death && effect.instigator == Some(instigator)
    }));
    assert_eq!(
        app.world().get::<AttributeSet>(player).unwrap().get(attack),
        16.0
    );

    // Killing the target removes Remove-policy effects but keeps Keep-policy.
    app.world_mut().write_message(ActorMessage {
        target: player,
        order: order.next_order(),
        event: ActorEvent::Die,
    });
    tick(&mut app);
    tick(&mut app);
    let active = app.world().get::<ActiveEffects>(player).unwrap();
    assert_eq!(active.len(), 1);
    assert_eq!(active.iter().next().unwrap().definition, keep_on_death);
    assert_eq!(
        app.world().get::<AttributeSet>(player).unwrap().get(attack),
        14.0
    );

    // Reviving does not restore removed effects; kept effects remain.
    app.world_mut().write_message(ActorMessage {
        target: player,
        order: order.next_order(),
        event: ActorEvent::Revive,
    });
    tick(&mut app);
    tick(&mut app);
    assert_eq!(app.world().get::<ActiveEffects>(player).unwrap().len(), 1);

    // Despawning a target drops its scheduled deadlines immediately.
    assert!(app.world().resource::<EffectSchedule>().pending() > 0);
    app.world_mut().despawn(player);
    assert_eq!(app.world().resource::<EffectSchedule>().pending(), 0);

    // A lost expiring instigator is cleaned up on the next tick.
    let other_player = spawn_sets(&mut app);
    let dying_enemy = spawn_sets(&mut app);
    apply(
        &mut app,
        other_player,
        &mut order,
        remove_on_death,
        Some(dying_enemy),
    );
    tick(&mut app);
    assert!(active_for(&app, other_player, remove_on_death).is_some());
    app.world_mut().despawn(dying_enemy);
    tick(&mut app);
    assert!(active_for(&app, other_player, remove_on_death).is_none());
}

#[test]
fn rejected_requests_are_atomic_and_leave_no_partial_state() {
    let mut app = custom_app_runtime(|runtime| {
        let attrs = runtime.attribute_registry();
        let tags = runtime.tag_registry();
        let attack = attrs.id("Attack").unwrap();
        let frozen = tags.id("State.Frozen").unwrap();
        let stunned = tags.id("State.Stunned").unwrap();
        let grant = tags.id("Damage.Magic.Fire").unwrap();
        let attack_cap = runtime.capability_id("attack").unwrap();
        EffectRegistry::builder(attrs, tags)
            .effect(
                EffectDefinitionBuilder::new("needs_sets")
                    .infinite()
                    .modifier(EffectModifier {
                        attribute: attack,
                        operation: ModifierOp::Add(5.0),
                        priority: 0,
                    })
                    .granted_tag(grant),
            )
            .effect(
                EffectDefinitionBuilder::new("needs_actor")
                    .infinite()
                    .permissions(EffectPermissions {
                        block_capabilities: vec![attack_cap],
                        ..Default::default()
                    }),
            )
            .effect(
                EffectDefinitionBuilder::new("conditional")
                    .infinite()
                    .requirements(EffectRequirements {
                        required_tags: TagQuery::from_ids([stunned]),
                        blocked_tags: TagQuery::from_ids([frozen]),
                    })
                    .granted_tag(grant),
            )
            .effect(
                EffectDefinitionBuilder::new("replace_req")
                    .infinite()
                    .stacking(StackingPolicy::Replace)
                    .requirements(EffectRequirements {
                        blocked_tags: TagQuery::from_ids([frozen]),
                        ..Default::default()
                    })
                    .modifier(EffectModifier {
                        attribute: attack,
                        operation: ModifierOp::Add(7.0),
                        priority: 0,
                    }),
            )
            .build()
            .unwrap()
    });
    let mut order = ActorProducer::new(10);
    let needs_sets = effect_id(&app, "needs_sets");
    let needs_actor = effect_id(&app, "needs_actor");
    let conditional = effect_id(&app, "conditional");
    let replace_req = effect_id(&app, "replace_req");
    let attack = attr_id(&app, "Attack");

    // Missing AttributeSet/TagSet rejects all pieces of the definition.
    let bare = spawn_bare(&mut app);
    apply(&mut app, bare, &mut order, needs_sets, None);
    tick(&mut app);
    assert!(app.world().get::<ActiveEffects>(bare).is_none());
    assert!(app.world().get::<AttributeSet>(bare).is_none());
    let events = current_events(&mut app);
    assert!(
        events
            .iter()
            .any(|event| event.kind == EffectEventKind::Rejected(EffectError::MissingAttributeSet))
    );
    assert_eq!(app.world().resource::<EffectSchedule>().pending(), 0);

    // AttributeSet present but TagSet missing: modifier must not be applied.
    let no_tags = spawn_bare(&mut app);
    let runtime = app.world().resource::<ActorRuntime>();
    let attr_set = AttributeSet::new(runtime.attribute_registry());
    app.world_mut().entity_mut(no_tags).insert(attr_set);
    apply(&mut app, no_tags, &mut order, needs_sets, None);
    tick(&mut app);
    assert!(app.world().get::<ActiveEffects>(no_tags).is_none());
    assert_eq!(
        app.world()
            .get::<AttributeSet>(no_tags)
            .unwrap()
            .get(attack),
        10.0
    );
    let events = current_events(&mut app);
    assert!(
        events
            .iter()
            .any(|event| event.kind == EffectEventKind::Rejected(EffectError::MissingTagSet))
    );

    // Permission effect on an entity without ActorInstance.
    let no_actor = spawn_bare(&mut app);
    let runtime = app.world().resource::<ActorRuntime>();
    let attr_set = AttributeSet::new(runtime.attribute_registry());
    let tag_set = TagSet::new(runtime.tag_registry());
    app.world_mut()
        .entity_mut(no_actor)
        .remove::<ActorInstance>();
    app.world_mut()
        .entity_mut(no_actor)
        .insert((attr_set, tag_set));
    apply(&mut app, no_actor, &mut order, needs_actor, None);
    tick(&mut app);
    let events = current_events(&mut app);
    assert!(
        events
            .iter()
            .any(|event| event.kind == EffectEventKind::Rejected(EffectError::MissingActor))
    );

    // Requirements not met.
    let player = spawn_sets(&mut app);
    apply(&mut app, player, &mut order, conditional, None);
    tick(&mut app);
    assert!(app.world().get::<ActiveEffects>(player).is_none());
    let events = current_events(&mut app);
    assert!(
        events
            .iter()
            .any(|event| event.kind == EffectEventKind::Rejected(EffectError::RequirementsNotMet))
    );

    // Replace failure preserves the old instance and its contribution.
    apply(&mut app, player, &mut order, replace_req, None);
    tick(&mut app);
    assert_eq!(
        app.world().get::<AttributeSet>(player).unwrap().get(attack),
        17.0
    );
    let old_instance = instance_for(&app, player, replace_req).unwrap();
    let frozen = app
        .world()
        .resource::<ActorRuntime>()
        .tag_id("State.Frozen")
        .unwrap();
    app.world_mut()
        .get_mut::<TagSet>(player)
        .unwrap()
        .grant(SourceToken(999), frozen);
    apply(&mut app, player, &mut order, replace_req, None);
    tick(&mut app);
    assert_eq!(instance_for(&app, player, replace_req), Some(old_instance));
    assert_eq!(
        app.world().get::<AttributeSet>(player).unwrap().get(attack),
        17.0
    );
    let events = current_events(&mut app);
    assert!(
        events
            .iter()
            .any(|event| event.kind == EffectEventKind::Rejected(EffectError::RequirementsNotMet))
    );

    // Unknown EffectId: use an index from a larger registry.
    let attrs = app
        .world()
        .resource::<ActorRuntime>()
        .attribute_registry()
        .clone();
    let tags = app
        .world()
        .resource::<ActorRuntime>()
        .tag_registry()
        .clone();
    let unknown = EffectRegistry::builder(&attrs, &tags)
        .effect(EffectDefinitionBuilder::new("known"))
        .effect(EffectDefinitionBuilder::new("unknown"))
        .effect(EffectDefinitionBuilder::new("unknown2"))
        .effect(EffectDefinitionBuilder::new("unknown3"))
        .effect(EffectDefinitionBuilder::new("unknown4"))
        .build()
        .unwrap()
        .id("unknown4")
        .unwrap();
    apply(&mut app, player, &mut order, unknown, None);
    tick(&mut app);
    let events = current_events(&mut app);
    assert!(
        events
            .iter()
            .any(|event| event.kind
                == EffectEventKind::Rejected(EffectError::UnknownEffect(unknown)))
    );
}

#[test]
fn builder_validation_rejects_invalid_effect_definitions() {
    let runtime = prototype().unwrap();
    let attrs = runtime.attribute_registry();
    let tags = runtime.tag_registry();
    let attack = attrs.id("Attack").unwrap();
    let health = attrs.id("Health").unwrap();
    let frozen = tags.id("State.Frozen").unwrap();

    let build = |effect: EffectDefinitionBuilder| {
        EffectRegistry::builder(attrs, tags).effect(effect).build()
    };
    assert!(build(EffectDefinitionBuilder::new("")).is_err());
    assert!(build(EffectDefinitionBuilder::new(" zero").ticks(1)).is_err());
    assert!(build(EffectDefinitionBuilder::new("a").ticks(1).ticks(0)).is_err());
    assert!(
        build(
            EffectDefinitionBuilder::new("a")
                .infinite()
                .period(PeriodPolicy {
                    ticks: 0,
                    execute_on_apply: false
                })
        )
        .is_err()
    );
    assert!(
        build(
            EffectDefinitionBuilder::new("a")
                .instant()
                .period(PeriodPolicy {
                    ticks: 1,
                    execute_on_apply: false
                })
        )
        .is_err()
    );
    assert!(
        build(
            EffectDefinitionBuilder::new("a")
                .instant()
                .modifier(EffectModifier {
                    attribute: attack,
                    operation: ModifierOp::Add(1.0),
                    priority: 0
                })
        )
        .is_err()
    );
    assert!(
        build(
            EffectDefinitionBuilder::new("a")
                .instant()
                .granted_tag(frozen)
        )
        .is_err()
    );
    assert!(
        build(
            EffectDefinitionBuilder::new("a")
                .instant()
                .permissions(EffectPermissions {
                    block_capabilities: vec![runtime.capability_id("attack").unwrap()],
                    ..Default::default()
                })
        )
        .is_err()
    );
    assert!(
        build(
            EffectDefinitionBuilder::new("a")
                .infinite()
                .modifier(EffectModifier {
                    attribute: health,
                    operation: ModifierOp::Add(1.0),
                    priority: 0
                })
        )
        .is_err()
    );
    assert!(
        build(
            EffectDefinitionBuilder::new("a")
                .instant()
                .execution(EffectExecution::Consume {
                    attribute: attack,
                    amount: 1.0
                })
        )
        .is_err()
    );
    assert!(
        build(
            EffectDefinitionBuilder::new("a")
                .infinite()
                .stacking(StackingPolicy::Stack {
                    max_stacks: 0,
                    refresh_duration: false
                })
        )
        .is_err()
    );
    assert!(
        build(
            EffectDefinitionBuilder::new("a")
                .infinite()
                .permissions(EffectPermissions {
                    modifiers: MovementModifiers {
                        speed_multiplier: 9.0,
                        movement_locked: false
                    },
                    ..Default::default()
                })
        )
        .is_err()
    );
    assert!(
        build(
            EffectDefinitionBuilder::new("a")
                .infinite()
                .modifier(EffectModifier {
                    attribute: attack,
                    operation: ModifierOp::Add(f32::NAN),
                    priority: 0
                })
        )
        .is_err()
    );
    assert!(
        build(
            EffectDefinitionBuilder::new("a")
                .instant()
                .execution(EffectExecution::Restore {
                    attribute: health,
                    amount: -1.0
                })
        )
        .is_err()
    );

    // Unknown attribute and tag IDs (indexes from larger registries).
    let mut attr_builder = AttributeRegistry::builder();
    for index in 0..attrs.len() + 1 {
        attr_builder = attr_builder.attribute(AttributeBuilder::stat(format!("Extra{index}"), 1.0));
    }
    let wide_attrs = attr_builder.build().unwrap();
    let unknown_attribute = wide_attrs.id(&format!("Extra{}", attrs.len())).unwrap();
    assert!(
        build(
            EffectDefinitionBuilder::new("a")
                .infinite()
                .modifier(EffectModifier {
                    attribute: unknown_attribute,
                    operation: ModifierOp::Add(1.0),
                    priority: 0
                })
        )
        .is_err()
    );
    let mut tag_builder = TagRegistry::builder();
    for index in 0..tags.len() + 1 {
        tag_builder = tag_builder.tag(format!("Extra{index}"));
    }
    let wide_tags = tag_builder.build().unwrap();
    let unknown_tag = wide_tags.id(&format!("Extra{}", tags.len())).unwrap();
    assert!(
        build(
            EffectDefinitionBuilder::new("a")
                .infinite()
                .effect_tag(unknown_tag)
        )
        .is_err()
    );

    // Duplicate effect names are rejected.
    assert!(
        EffectRegistry::builder(attrs, tags)
            .effect(EffectDefinitionBuilder::new("same").infinite())
            .effect(EffectDefinitionBuilder::new("same").infinite())
            .build()
            .is_err()
    );
}

// --- Randomized reference model and serial/parallel parity ---------------------

#[derive(Default)]
struct Model {
    buff: Option<(u16, u64)>,
    poison: Option<(u64, u64)>,
    health: f32,
}

fn next_random(seed: &mut u64) -> u64 {
    *seed = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    *seed >> 33
}

#[test]
fn randomized_actions_match_a_reference_model() {
    let mut app = custom_app(|attrs, tags| {
        let attack = attrs.id("Attack").unwrap();
        let health = attrs.id("Health").unwrap();
        EffectRegistry::builder(attrs, tags)
            .effect(
                EffectDefinitionBuilder::new("buff")
                    .ticks(3)
                    .stacking(StackingPolicy::Stack {
                        max_stacks: 3,
                        refresh_duration: true,
                    })
                    .modifier(EffectModifier {
                        attribute: attack,
                        operation: ModifierOp::Add(5.0),
                        priority: 0,
                    }),
            )
            .effect(
                EffectDefinitionBuilder::new("poison")
                    .ticks(5)
                    .period(PeriodPolicy {
                        ticks: 2,
                        execute_on_apply: false,
                    })
                    .stacking(StackingPolicy::Stack {
                        max_stacks: 1,
                        refresh_duration: false,
                    })
                    .execution(EffectExecution::Consume {
                        attribute: health,
                        amount: 7.0,
                    }),
            )
            .effect(EffectDefinitionBuilder::new("heal").instant().execution(
                EffectExecution::Restore {
                    attribute: health,
                    amount: 11.0,
                },
            ))
            .build()
            .unwrap()
    });
    let mut order = ActorProducer::new(11);
    let player = spawn_sets(&mut app);
    let buff = effect_id(&app, "buff");
    let poison = effect_id(&app, "poison");
    let heal = effect_id(&app, "heal");
    let attack = attr_id(&app, "Attack");
    let health = attr_id(&app, "Health");
    let mut model = Model {
        health: 100.0,
        ..Default::default()
    };
    let mut seed = 0x9e3779b97f4a7c15u64;
    let mut model_tick = 0u64;
    let mut period_events = 0u32;

    for _ in 0..180 {
        let action = next_random(&mut seed) % 7;
        model_tick += 1;
        // PreCollect deadlines: expiry then period, period only before expiry.
        if let Some((_, expire)) = model.buff
            && expire <= model_tick
        {
            model.buff = None;
        }
        if let Some((expire, next)) = model.poison {
            if expire <= model_tick {
                model.poison = None;
            } else if next <= model_tick {
                model.health = (model.health - 7.0).max(0.0);
                let next = next + 2;
                model.poison = Some((expire, next));
                period_events += 1;
            }
        }

        let mut chosen = action;
        if chosen == 2 && instance_for(&app, player, buff).is_none() {
            chosen = 0;
        }
        if chosen == 3 && instance_for(&app, player, poison).is_none() {
            chosen = 0;
        }
        match chosen {
            0 => {
                apply(&mut app, player, &mut order, buff, None);
                match &mut model.buff {
                    Some((stacks, expire)) => {
                        *stacks = (*stacks + 1).min(3);
                        *expire = model_tick + 3;
                    }
                    None => model.buff = Some((1, model_tick + 3)),
                }
            }
            1 => {
                apply(&mut app, player, &mut order, poison, None);
                if model.poison.is_none() {
                    model.poison = Some((model_tick + 5, model_tick + 2));
                }
            }
            2 => {
                let instance = instance_for(&app, player, buff).unwrap();
                remove(&mut app, player, &mut order, instance);
                model.buff = None;
            }
            3 => {
                let instance = instance_for(&app, player, poison).unwrap();
                remove(&mut app, player, &mut order, instance);
                model.poison = None;
            }
            4 => {
                apply(&mut app, player, &mut order, heal, None);
                model.health = (model.health + 11.0).min(100.0);
            }
            5 => {
                request(&mut app, player, order.next_order(), EffectCommand::Clear);
                model.buff = None;
                model.poison = None;
            }
            6 => {
                // Pure wait tick.
            }
            _ => unreachable!(),
        }

        tick(&mut app);
        let events = current_events(&mut app);
        assert!(
            !events
                .iter()
                .any(|event| matches!(event.kind, EffectEventKind::Rejected(_))),
            "unexpected rejection at model tick {model_tick}: {events:?}"
        );
        let actual_periods = events
            .iter()
            .filter(|event| event.kind == EffectEventKind::PeriodExecuted)
            .count() as u32;
        // A newly applied poison has execute_on_apply=false, so period events
        // can only come from a due pre-collect deadline (0 or 1 per tick).
        assert!(actual_periods <= 1);
        let _ = period_events;

        let active = app.world().get::<ActiveEffects>(player);
        let count = active.map_or(0, ActiveEffects::len);
        assert_eq!(
            count,
            usize::from(model.buff.is_some()) + usize::from(model.poison.is_some()),
            "active count at tick {model_tick}"
        );
        match model.buff {
            Some((stacks, expire)) => {
                let actual = active_for(&app, player, buff).unwrap();
                assert_eq!(actual.stacks, stacks, "buff stacks tick {model_tick}");
                assert_eq!(
                    actual.expire_tick,
                    Some(expire),
                    "buff expiry tick {model_tick}"
                );
                assert_eq!(actual.next_period_tick, None);
            }
            None => assert!(active_for(&app, player, buff).is_none()),
        }
        match model.poison {
            Some((expire, next)) => {
                let actual = active_for(&app, player, poison).unwrap();
                assert_eq!(actual.stacks, 1);
                assert_eq!(actual.expire_tick, Some(expire));
                assert_eq!(actual.next_period_tick, Some(next));
            }
            None => assert!(active_for(&app, player, poison).is_none()),
        }
        let attributes = app.world().get::<AttributeSet>(player).unwrap();
        let expected_attack = 10.0 + 5.0 * model.buff.map_or(0, |(stacks, _)| stacks) as f32;
        assert_eq!(
            attributes.get(attack),
            expected_attack,
            "attack tick {model_tick}"
        );
        assert_eq!(
            attributes.get(health),
            model.health,
            "health tick {model_tick}"
        );
    }
}

#[cfg(all(feature = "parallel-dispatch", not(target_arch = "wasm32")))]
#[test]
fn serial_and_parallel_dispatch_produce_identical_effect_state() {
    use bevy::tasks::{ComputeTaskPool, TaskPoolBuilder};

    let _pool = ComputeTaskPool::get_or_init(|| TaskPoolBuilder::new().num_threads(3).build());

    type EffectSnapshot = (u16, u16, Option<u64>, Option<u64>, u64, u64);

    fn run(mode: ActorDispatchMode) -> (Vec<EffectSnapshot>, usize) {
        let mut app = custom_app(|attrs, tags| {
            let attack = attrs.id("Attack").unwrap();
            let health = attrs.id("Health").unwrap();
            EffectRegistry::builder(attrs, tags)
                .effect(
                    EffectDefinitionBuilder::new("buff")
                        .ticks(4)
                        .stacking(StackingPolicy::Stack {
                            max_stacks: 3,
                            refresh_duration: true,
                        })
                        .modifier(EffectModifier {
                            attribute: attack,
                            operation: ModifierOp::Add(2.0),
                            priority: 0,
                        }),
                )
                .effect(
                    EffectDefinitionBuilder::new("poison")
                        .ticks(5)
                        .period(PeriodPolicy {
                            ticks: 2,
                            execute_on_apply: false,
                        })
                        .execution(EffectExecution::Consume {
                            attribute: health,
                            amount: 3.0,
                        }),
                )
                .build()
                .unwrap()
        });
        app.insert_resource(mode);
        let mut order = ActorProducer::new(12);
        let players: Vec<_> = (0..8).map(|_| spawn_sets(&mut app)).collect();
        let buff = effect_id(&app, "buff");
        let poison = effect_id(&app, "poison");
        let attack = attr_id(&app, "Attack");
        let health = attr_id(&app, "Health");
        for (index, &player) in players.iter().enumerate() {
            apply(&mut app, player, &mut order, buff, None);
            if index % 2 == 0 {
                apply(&mut app, player, &mut order, poison, None);
            }
            if index % 3 == 0 {
                apply(&mut app, player, &mut order, buff, None);
            }
        }
        tick(&mut app);
        for &player in &players {
            apply(&mut app, player, &mut order, buff, None);
            if let Some(instance) = instance_for(&app, player, poison) {
                remove(&mut app, player, &mut order, instance);
            }
        }
        tick(&mut app);
        for round in 0..8 {
            for (index, &player) in players.iter().enumerate() {
                if (index + round) % 2 == 0 {
                    apply(&mut app, player, &mut order, poison, None);
                }
                if (index + round) % 4 == 0 {
                    apply(&mut app, player, &mut order, buff, None);
                }
            }
            tick(&mut app);
        }
        let summary = players
            .iter()
            .map(|&player| {
                let attributes = app.world().get::<AttributeSet>(player).unwrap();
                let active = app.world().get::<ActiveEffects>(player);
                let stacks = active
                    .and_then(|active| active.iter().find(|effect| effect.definition == buff))
                    .map_or(0, |effect| effect.stacks);
                let poison = active
                    .and_then(|active| active.iter().find(|effect| effect.definition == poison));
                (
                    stacks,
                    active.map_or(0, ActiveEffects::len) as u16,
                    poison.and_then(|effect| effect.expire_tick),
                    poison.and_then(|effect| effect.next_period_tick),
                    attributes.get(attack).to_bits() as u64,
                    attributes.get(health).to_bits() as u64,
                )
            })
            .collect();
        (summary, app.world().resource::<EffectSchedule>().pending())
    }

    let serial = run(ActorDispatchMode::Serial);
    let parallel = run(ActorDispatchMode::Parallel { min_actors: 2 });
    assert_eq!(serial, parallel);
}
