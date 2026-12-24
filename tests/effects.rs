#![cfg(all(feature = "effects", feature = "assets-json"))]

use std::path::Path;
use std::time::Duration;

use actor_runtime::effects::EffectOwnership;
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
fn parts_period_and_permission_continuation() {
    let mut a = demo_app();
    let actor = spawn_with_sets(&mut a, "player");
    let mut producer = ActorProducer::new(40);
    for name in ["poison", "freeze"] {
        let effect = a
            .world()
            .resource::<ActorRuntime>()
            .effect_id(name)
            .unwrap();
        request(
            &mut a,
            actor,
            producer.next_order(),
            EffectCommand::Apply {
                effect,
                instigator: Some(actor),
            },
        );
    }
    tick(&mut a);
    assert_eq!(
        WorldParts::capture(a.world()),
        Err(CaptureError::PendingExternalMessages)
    );
    a.world_mut().run_schedule(Last);
    let mut b = demo_app();
    let target = b.world_mut().spawn_empty().id();
    let saved = WorldParts::capture(a.world())
        .unwrap()
        .try_map_entities(|_| Ok::<_, ()>(target))
        .unwrap();
    let mut bad = saved.clone();
    bad.entities[0].effects.as_mut().unwrap().instances[0].stacks = 0;
    assert!(bad.restore(b.world_mut()).is_err());
    assert_eq!(b.world().resource::<EffectSchedule>().live(), 0);
    saved.restore(b.world_mut()).unwrap();
    assert_eq!(b.world().resource::<EffectSchedule>().live(), 3);
    for _ in 0..181 {
        assert_eq!(
            a.world().get::<AttributeSet>(actor).unwrap().to_parts(),
            b.world().get::<AttributeSet>(target).unwrap().to_parts()
        );
        assert_eq!(
            a.world().get::<ActorInstance>(actor).unwrap().to_parts(),
            b.world().get::<ActorInstance>(target).unwrap().to_parts()
        );
        tick(&mut a);
        tick(&mut b);
    }
}

#[test]
fn parts_reject_impossible_effect_history_and_contributions_atomically() {
    let mut app = demo_app();
    let actor = spawn_with_sets(&mut app, "player");
    let mut order = ActorProducer::new(40);
    let poison = effect_id(&app, "poison");
    let freeze = effect_id(&app, "freeze");
    apply(&mut app, actor, &mut order, poison, None);
    tick(&mut app);
    apply(&mut app, actor, &mut order, poison, None);
    apply(&mut app, actor, &mut order, freeze, None);
    tick(&mut app);
    app.world_mut().run_schedule(Last);
    let mut dest = demo_app();
    let target = dest.world_mut().spawn_empty().id();
    let saved = WorldParts::capture(app.world())
        .unwrap()
        .try_map_entities(|_| Ok::<_, ()>(target))
        .unwrap();
    let before = WorldParts::capture(dest.world()).unwrap();
    let mut reject = |edit: fn(&mut EntityParts)| {
        let mut bad = saved.clone();
        edit(&mut bad.entities[0]);
        assert!(bad.restore(dest.world_mut()).is_err());
        assert_eq!(WorldParts::capture(dest.world()).unwrap(), before);
        assert_eq!(dest.world().resource::<EffectSchedule>().live(), 0);
    };
    reject(|e| e.effects.as_mut().unwrap().instances[0].generation = 0);
    reject(|e| e.effects.as_mut().unwrap().instances[0].stacks = 3);
    reject(|e| e.effects.as_mut().unwrap().instances[0].expire_tick = Some(303));
    reject(|e| e.effects.as_mut().unwrap().instances[0].expire_tick = Some(300));
    reject(|e| e.effects.as_mut().unwrap().instances[0].next_period_tick = Some(62));
    reject(|e| e.effects.as_mut().unwrap().instances[1].generation = 1);
    reject(|e| e.attributes.as_mut().unwrap().modifiers[0].priority += 1);
    reject(|e| {
        let tags = &mut e.tags.as_mut().unwrap().contributions;
        tags[0].tags = tags[1].tags.clone();
    });
    saved.restore(dest.world_mut()).unwrap();
    assert_eq!(dest.world().resource::<EffectSchedule>().live(), 3);
}

#[test]
fn parts_validate_permission_updates_even_when_the_effect_was_cleared() {
    let mut app = demo_app();
    let actor = spawn_with_sets(&mut app, "player");
    let mut order = ActorProducer::new(40);
    let freeze = effect_id(&app, "freeze");
    apply(&mut app, actor, &mut order, freeze, None);
    request(&mut app, actor, order.next_order(), EffectCommand::Clear);
    tick(&mut app);
    app.world_mut().run_schedule(Last);
    let mut dest = demo_app();
    let target = dest.world_mut().spawn_empty().id();
    let saved = WorldParts::capture(app.world())
        .unwrap()
        .try_map_entities(|_| Ok::<_, ()>(target))
        .unwrap();
    let [
        InboxParts::Capability(_, set, CapabilityUpdate::Set(token, _)),
        InboxParts::Capability(_, remove, CapabilityUpdate::Remove(_)),
    ] = saved.runtime.inbox.as_slice()
    else {
        panic!("expected same-tick Set and Remove")
    };
    let mut reject = |message: InboxParts| {
        let mut bad = saved.clone();
        bad.runtime.inbox.push(message);
        assert!(bad.restore(dest.world_mut()).is_err());
    };
    reject(saved.runtime.inbox[0].clone());
    reject(InboxParts::Actor(target, *set, ActorEvent::Die));
    reject(InboxParts::Capability(
        target,
        order.next_order(),
        CapabilityUpdate::Remove(*token),
    ));
    let mut bad = saved.clone();
    bad.runtime.inbox[1] = InboxParts::Capability(target, *set, CapabilityUpdate::Remove(*token));
    assert!(bad.restore(dest.world_mut()).is_err());
    for token in [
        SourceToken(token.0 + 1), // allocated to the removed freeze's modifier
        SourceToken(saved.effects.unwrap().tokens.next),
        SourceToken(u64::MAX),
    ] {
        let mut bad = saved.clone();
        let InboxParts::Capability(_, _, CapabilityUpdate::Set(s, _)) = &mut bad.runtime.inbox[0]
        else {
            unreachable!()
        };
        *s = token;
        bad.runtime.inbox[1] =
            InboxParts::Capability(target, *remove, CapabilityUpdate::Remove(token));
        assert!(bad.restore(dest.world_mut()).is_err());
    }
    let mut bad = saved.clone();
    let InboxParts::Capability(_, _, CapabilityUpdate::Set(_, source)) = &mut bad.runtime.inbox[0]
    else {
        unreachable!()
    };
    source.block_capabilities.clear();
    assert!(bad.restore(dest.world_mut()).is_err());
    saved.restore(dest.world_mut()).unwrap();
    tick(&mut dest);
    assert!(
        dest.world()
            .get::<ActorInstance>(target)
            .unwrap()
            .to_parts()
            .unwrap()
            .permissions
            .sources
            .is_empty()
    );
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
                        failure_policy: PeriodFailurePolicy::Remove,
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
                        failure_policy: PeriodFailurePolicy::Remove,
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
                        failure_policy: PeriodFailurePolicy::Remove,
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
                    execute_on_apply: false,
                    failure_policy: PeriodFailurePolicy::Remove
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
                    execute_on_apply: false,
                    failure_policy: PeriodFailurePolicy::Remove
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
    assert!(
        build(
            EffectDefinitionBuilder::new("a")
                .infinite()
                .stacking(StackingPolicy::Stack {
                    max_stacks: 2,
                    refresh_duration: false
                })
                .execution(EffectExecution::Consume {
                    attribute: health,
                    amount: f32::MAX
                })
                .execution_scaling(ExecutionScaling::PerStack)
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
                        failure_policy: PeriodFailurePolicy::Remove,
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
                            failure_policy: PeriodFailurePolicy::Remove,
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

// --- v2.4.6 stability regressions ----------------------------------------------

#[test]
fn removing_active_effects_revokes_all_contributions() {
    let mut app = custom_app_runtime(|runtime| {
        let attrs = runtime.attribute_registry();
        let tags = runtime.tag_registry();
        let attack = attrs.id("Attack").unwrap();
        let speed = attrs.id("MoveSpeed").unwrap();
        let frozen = tags.id("State.Frozen").unwrap();
        let attack_cap = runtime.capability_id("attack").unwrap();
        EffectRegistry::builder(attrs, tags)
            .effect(
                EffectDefinitionBuilder::new("control")
                    .ticks(100)
                    .modifier(EffectModifier {
                        attribute: attack,
                        operation: ModifierOp::Add(5.0),
                        priority: 0,
                    })
                    .modifier(EffectModifier {
                        attribute: speed,
                        operation: ModifierOp::Override(0.0),
                        priority: 100,
                    })
                    .granted_tag(frozen)
                    .permissions(EffectPermissions {
                        block_capabilities: vec![attack_cap],
                        ..Default::default()
                    }),
            )
            .build()
            .unwrap()
    });
    let mut order = ActorProducer::new(20);
    let player = spawn_sets(&mut app);
    let control = effect_id(&app, "control");
    let attack = attr_id(&app, "Attack");
    let speed = attr_id(&app, "MoveSpeed");
    let frozen = app
        .world()
        .resource::<ActorRuntime>()
        .tag_id("State.Frozen")
        .unwrap();
    let attack_cap = app
        .world()
        .resource::<ActorRuntime>()
        .capability_id("attack")
        .unwrap();

    apply(&mut app, player, &mut order, control, None);
    tick(&mut app);
    assert_eq!(
        app.world().get::<AttributeSet>(player).unwrap().get(attack),
        15.0
    );
    assert_eq!(
        app.world().get::<AttributeSet>(player).unwrap().get(speed),
        0.0
    );
    assert!(app.world().get::<TagSet>(player).unwrap().has(frozen));
    assert_eq!(app.world().get::<ActiveEffects>(player).unwrap().len(), 1);
    assert!(app.world().resource::<EffectSchedule>().pending() > 0);
    tick(&mut app);
    assert!(
        !app.world()
            .get::<ActorInstance>(player)
            .unwrap()
            .has_capability(attack_cap)
    );

    app.world_mut().entity_mut(player).remove::<ActiveEffects>();
    assert!(app.world().get::<ActiveEffects>(player).is_none());
    assert_eq!(app.world().resource::<EffectSchedule>().pending(), 0);
    tick(&mut app);
    let attributes = app.world().get::<AttributeSet>(player).unwrap();
    assert_eq!(attributes.get(attack), 10.0);
    assert_eq!(attributes.get(speed), 5.0);
    assert!(!app.world().get::<TagSet>(player).unwrap().has(frozen));
    assert!(
        app.world()
            .get::<ActorInstance>(player)
            .unwrap()
            .has_capability(attack_cap)
    );
}

#[test]
fn duplicate_actor_order_groups_are_rejected_deterministically() {
    fn run(swapped: bool) -> (Vec<EffectEvent>, f32, usize, usize) {
        let mut app =
            custom_app(|attrs, tags| {
                let attack = attrs.id("Attack").unwrap();
                EffectRegistry::builder(attrs, tags)
                    .effect(EffectDefinitionBuilder::new("alpha").infinite().modifier(
                        EffectModifier {
                            attribute: attack,
                            operation: ModifierOp::Add(1.0),
                            priority: 0,
                        },
                    ))
                    .effect(EffectDefinitionBuilder::new("beta").infinite().modifier(
                        EffectModifier {
                            attribute: attack,
                            operation: ModifierOp::Add(2.0),
                            priority: 0,
                        },
                    ))
                    .build()
                    .unwrap()
            });
        let player = spawn_sets(&mut app);
        let alpha = effect_id(&app, "alpha");
        let beta = effect_id(&app, "beta");
        let order = ActorOrder {
            producer: 7,
            sequence: 3,
        };
        let effects = if swapped {
            [beta, alpha]
        } else {
            [alpha, beta]
        };
        for effect in effects {
            request(
                &mut app,
                player,
                order,
                EffectCommand::Apply {
                    effect,
                    instigator: None,
                },
            );
        }
        tick(&mut app);
        let events = current_events(&mut app);
        let attack = attr_id(&app, "Attack");
        let attack_value = app.world().get::<AttributeSet>(player).unwrap().get(attack);
        let active_len = app
            .world()
            .get::<ActiveEffects>(player)
            .map_or(0, ActiveEffects::len);
        let pending = app.world().resource::<EffectSchedule>().pending();
        (events, attack_value, active_len, pending)
    }

    let normal = run(false);
    let swapped = run(true);
    assert_eq!(normal, swapped);
    assert_eq!(normal.1, 10.0);
    assert_eq!(normal.2, 0);
    assert_eq!(normal.3, 0);
    let rejected: Vec<_> = normal
        .0
        .iter()
        .filter(|event| event.kind == EffectEventKind::Rejected(EffectError::DuplicateOrder))
        .collect();
    assert_eq!(rejected.len(), 2);
    assert!(rejected[0].effect < rejected[1].effect);

    // Non-Apply commands in a duplicate group are skipped as well.
    let mut app =
        custom_app(|attrs, tags| {
            let attack = attrs.id("Attack").unwrap();
            EffectRegistry::builder(attrs, tags)
                .effect(
                    EffectDefinitionBuilder::new("keep")
                        .infinite()
                        .modifier(EffectModifier {
                            attribute: attack,
                            operation: ModifierOp::Add(1.0),
                            priority: 0,
                        }),
                )
                .effect(EffectDefinitionBuilder::new("ignored").infinite().modifier(
                    EffectModifier {
                        attribute: attack,
                        operation: ModifierOp::Add(2.0),
                        priority: 0,
                    },
                ))
                .build()
                .unwrap()
        });
    let mut order = ActorProducer::new(21);
    let player = spawn_sets(&mut app);
    let keep = effect_id(&app, "keep");
    let ignored = effect_id(&app, "ignored");
    let attack = attr_id(&app, "Attack");
    apply(&mut app, player, &mut order, keep, None);
    tick(&mut app);
    let duplicate = ActorOrder {
        producer: 8,
        sequence: 1,
    };
    request(&mut app, player, duplicate, EffectCommand::Clear);
    request(
        &mut app,
        player,
        duplicate,
        EffectCommand::Apply {
            effect: ignored,
            instigator: None,
        },
    );
    tick(&mut app);
    assert_eq!(
        app.world().get::<AttributeSet>(player).unwrap().get(attack),
        11.0
    );
    assert!(active_for(&app, player, keep).is_some());
    assert!(active_for(&app, player, ignored).is_none());
    let events = current_events(&mut app);
    assert!(events.iter().any(|event| {
        event.effect == ignored
            && event.kind == EffectEventKind::Rejected(EffectError::DuplicateOrder)
    }));
}

#[test]
fn effect_requests_emit_exactly_one_correlated_receipt() {
    let mut app = custom_app(|attrs, tags| {
        let attack = attrs.id("Attack").unwrap();
        EffectRegistry::builder(attrs, tags)
            .effect(
                EffectDefinitionBuilder::new("buff")
                    .infinite()
                    .modifier(EffectModifier {
                        attribute: attack,
                        operation: ModifierOp::Add(1.0),
                        priority: 0,
                    }),
            )
            .build()
            .unwrap()
    });
    let player = spawn_sets(&mut app);
    let buff = effect_id(&app, "buff");
    let mut producer = ActorProducer::new(31);
    let first = producer.next_order();
    let second = producer.next_order();
    let remove_order = producer.next_order();
    let duplicate = producer.next_order();

    request(
        &mut app,
        player,
        first,
        EffectCommand::Apply {
            effect: buff,
            instigator: None,
        },
    );
    request(
        &mut app,
        player,
        second,
        EffectCommand::Apply {
            effect: buff,
            instigator: None,
        },
    );
    tick(&mut app);
    let receipts: Vec<EffectReceipt> = app
        .world_mut()
        .resource_mut::<Messages<EffectReceipt>>()
        .drain()
        .collect();
    assert_eq!(receipts.len(), 2);
    for (receipt, order) in receipts.iter().zip([first, second]) {
        assert_eq!(receipt.target, player);
        assert_eq!(receipt.order, order);
        assert_eq!(receipt.effect, Some(buff));
        assert!(
            matches!(
                receipt.outcome,
                EffectReceiptOutcome::Applied {
                    change: EffectApplyChange::Created
                }
            ),
            "{receipt:?}"
        );
    }
    assert_ne!(receipts[0].instance, receipts[1].instance);
    assert_eq!(
        app.world()
            .get::<AttributeSet>(player)
            .unwrap()
            .get(attr_id(&app, "Attack")),
        12.0
    );

    let first_instance = receipts[0].instance.unwrap();
    request(
        &mut app,
        player,
        remove_order,
        EffectCommand::Remove {
            instance: first_instance,
        },
    );
    tick(&mut app);
    let receipts: Vec<EffectReceipt> = app
        .world_mut()
        .resource_mut::<Messages<EffectReceipt>>()
        .drain()
        .collect();
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0].order, remove_order);
    assert_eq!(receipts[0].instance, Some(first_instance));
    assert_eq!(
        receipts[0].outcome,
        EffectReceiptOutcome::Removed { removed: true }
    );
    assert_eq!(
        app.world()
            .get::<AttributeSet>(player)
            .unwrap()
            .get(attr_id(&app, "Attack")),
        11.0
    );

    request(
        &mut app,
        player,
        remove_order,
        EffectCommand::Remove {
            instance: first_instance,
        },
    );
    tick(&mut app);
    let receipts: Vec<EffectReceipt> = app
        .world_mut()
        .resource_mut::<Messages<EffectReceipt>>()
        .drain()
        .collect();
    assert_eq!(receipts.len(), 1);
    assert_eq!(
        receipts[0].outcome,
        EffectReceiptOutcome::Removed { removed: false }
    );

    request(
        &mut app,
        player,
        duplicate,
        EffectCommand::Apply {
            effect: buff,
            instigator: None,
        },
    );
    request(&mut app, player, duplicate, EffectCommand::Clear);
    tick(&mut app);
    let receipts: Vec<EffectReceipt> = app
        .world_mut()
        .resource_mut::<Messages<EffectReceipt>>()
        .drain()
        .collect();
    assert_eq!(receipts.len(), 2);
    assert!(receipts.iter().all(|receipt| {
        receipt.order == duplicate
            && receipt.outcome == EffectReceiptOutcome::Rejected(EffectError::DuplicateOrder)
    }));
    assert_eq!(
        app.world()
            .get::<AttributeSet>(player)
            .unwrap()
            .get(attr_id(&app, "Attack")),
        11.0
    );

    // A rejected apply still produces exactly one correlated receipt.
    let bare = spawn_bare(&mut app);
    let rejected_order = producer.next_order();
    request(
        &mut app,
        bare,
        rejected_order,
        EffectCommand::Apply {
            effect: buff,
            instigator: None,
        },
    );
    tick(&mut app);
    let receipts: Vec<EffectReceipt> = app
        .world_mut()
        .resource_mut::<Messages<EffectReceipt>>()
        .drain()
        .collect();
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0].target, bare);
    assert_eq!(receipts[0].order, rejected_order);
    assert_eq!(receipts[0].effect, Some(buff));
    assert_eq!(
        receipts[0].outcome,
        EffectReceiptOutcome::Rejected(EffectError::MissingAttributeSet)
    );
}

#[test]
fn period_failure_policy_removes_or_skips_and_continues() {
    let mut app = custom_app(|attrs, tags| {
        let health = attrs.id("Health").unwrap();
        EffectRegistry::builder(attrs, tags)
            .effect(
                EffectDefinitionBuilder::new("remove_on_fail")
                    .infinite()
                    .period(PeriodPolicy {
                        ticks: 2,
                        execute_on_apply: false,
                        failure_policy: PeriodFailurePolicy::Remove,
                    })
                    .execution(EffectExecution::Consume {
                        attribute: health,
                        amount: 10.0,
                    }),
            )
            .effect(
                EffectDefinitionBuilder::new("skip_on_fail")
                    .infinite()
                    .period(PeriodPolicy {
                        ticks: 2,
                        execute_on_apply: false,
                        failure_policy: PeriodFailurePolicy::SkipAndContinue,
                    })
                    .execution(EffectExecution::Consume {
                        attribute: health,
                        amount: 10.0,
                    }),
            )
            .build()
            .unwrap()
    });
    let mut order = ActorProducer::new(22);
    let remove_target = spawn_sets(&mut app);
    let skip_target = spawn_sets(&mut app);
    let remove_effect = effect_id(&app, "remove_on_fail");
    let skip_effect = effect_id(&app, "skip_on_fail");
    let health = attr_id(&app, "Health");

    apply(&mut app, remove_target, &mut order, remove_effect, None);
    apply(&mut app, skip_target, &mut order, skip_effect, None);
    tick(&mut app); // tick 1: applied, first period at tick 3
    assert!(active_for(&app, remove_target, remove_effect).is_some());
    assert!(active_for(&app, skip_target, skip_effect).is_some());
    tick(&mut app); // tick 2: no period yet
    let _ = current_events(&mut app);

    app.world_mut()
        .entity_mut(remove_target)
        .remove::<AttributeSet>();
    app.world_mut()
        .entity_mut(skip_target)
        .remove::<AttributeSet>();
    tick(&mut app); // tick 3: periodic execution fails for both
    assert!(active_for(&app, remove_target, remove_effect).is_none());
    let skipped = active_for(&app, skip_target, skip_effect).unwrap();
    assert_eq!(skipped.next_period_tick, Some(5));
    let events = current_events(&mut app);
    assert!(events.iter().any(|event| {
        event.target == remove_target
            && event.kind == EffectEventKind::Rejected(EffectError::MissingAttributeSet)
    }));
    assert!(events.iter().any(|event| {
        event.target == skip_target
            && event.kind == EffectEventKind::Rejected(EffectError::MissingAttributeSet)
    }));
    assert!(events.iter().any(|event| {
        event.target == remove_target
            && event.kind == EffectEventKind::Removed(RemovalReason::Cleanup)
    }));
    assert!(!events.iter().any(|event| {
        event.target == remove_target
            && event.kind == EffectEventKind::Removed(RemovalReason::Expired)
    }));
    assert!(
        !events
            .iter()
            .any(|event| event.kind == EffectEventKind::PeriodExecuted)
    );

    let runtime = app.world().resource::<ActorRuntime>();
    let remove_attrs = AttributeSet::new(runtime.attribute_registry());
    let skip_attrs = AttributeSet::new(runtime.attribute_registry());
    app.world_mut()
        .entity_mut(remove_target)
        .insert(remove_attrs);
    app.world_mut().entity_mut(skip_target).insert(skip_attrs);
    tick(&mut app); // tick 4
    let _ = current_events(&mut app);
    tick(&mut app); // tick 5: skipped period succeeds after AttributeSet remount
    let events = current_events(&mut app);
    assert!(events.iter().any(|event| {
        event.target == skip_target && event.kind == EffectEventKind::PeriodExecuted
    }));
    assert!(!events.iter().any(|event| {
        event.target == remove_target && event.kind == EffectEventKind::PeriodExecuted
    }));
    assert_eq!(
        app.world()
            .get::<AttributeSet>(skip_target)
            .unwrap()
            .get(health),
        90.0
    );
    assert_eq!(
        app.world()
            .get::<AttributeSet>(remove_target)
            .unwrap()
            .get(health),
        100.0
    );
    assert!(active_for(&app, skip_target, skip_effect).is_some());
    assert!(active_for(&app, remove_target, remove_effect).is_none());
}

#[test]
fn execution_scaling_scales_periodic_and_execute_on_apply_damage_by_stacks() {
    let mut app = custom_app(|attrs, tags| {
        let health = attrs.id("Health").unwrap();
        let execution = EffectExecution::Consume {
            attribute: health,
            amount: 10.0,
        };
        EffectRegistry::builder(attrs, tags)
            .effect(
                EffectDefinitionBuilder::new("fixed_period")
                    .infinite()
                    .period(PeriodPolicy {
                        ticks: 2,
                        execute_on_apply: false,
                        failure_policy: PeriodFailurePolicy::Remove,
                    })
                    .stacking(StackingPolicy::Stack {
                        max_stacks: 5,
                        refresh_duration: false,
                    })
                    .execution(execution),
            )
            .effect(
                EffectDefinitionBuilder::new("per_stack_period")
                    .infinite()
                    .period(PeriodPolicy {
                        ticks: 2,
                        execute_on_apply: false,
                        failure_policy: PeriodFailurePolicy::Remove,
                    })
                    .stacking(StackingPolicy::Stack {
                        max_stacks: 5,
                        refresh_duration: false,
                    })
                    .execution(execution)
                    .execution_scaling(ExecutionScaling::PerStack),
            )
            .effect(
                EffectDefinitionBuilder::new("fixed_apply")
                    .infinite()
                    .period(PeriodPolicy {
                        ticks: 5,
                        execute_on_apply: true,
                        failure_policy: PeriodFailurePolicy::Remove,
                    })
                    .stacking(StackingPolicy::Stack {
                        max_stacks: 3,
                        refresh_duration: false,
                    })
                    .execution(execution),
            )
            .effect(
                EffectDefinitionBuilder::new("per_stack_apply")
                    .infinite()
                    .period(PeriodPolicy {
                        ticks: 5,
                        execute_on_apply: true,
                        failure_policy: PeriodFailurePolicy::Remove,
                    })
                    .stacking(StackingPolicy::Stack {
                        max_stacks: 3,
                        refresh_duration: false,
                    })
                    .execution(execution)
                    .execution_scaling(ExecutionScaling::PerStack),
            )
            .build()
            .unwrap()
    });
    let mut order = ActorProducer::new(23);
    let fixed_period_target = spawn_sets(&mut app);
    let per_stack_period_target = spawn_sets(&mut app);
    let fixed_apply_target = spawn_sets(&mut app);
    let per_stack_apply_target = spawn_sets(&mut app);
    let fixed_period = effect_id(&app, "fixed_period");
    let per_stack_period = effect_id(&app, "per_stack_period");
    let fixed_apply = effect_id(&app, "fixed_apply");
    let per_stack_apply = effect_id(&app, "per_stack_apply");
    let health = attr_id(&app, "Health");

    for _ in 0..3 {
        apply(
            &mut app,
            fixed_period_target,
            &mut order,
            fixed_period,
            None,
        );
        apply(
            &mut app,
            per_stack_period_target,
            &mut order,
            per_stack_period,
            None,
        );
        apply(&mut app, fixed_apply_target, &mut order, fixed_apply, None);
        apply(
            &mut app,
            per_stack_apply_target,
            &mut order,
            per_stack_apply,
            None,
        );
    }
    tick(&mut app); // tick 1: apply, execute_on_apply for apply variants
    assert_eq!(
        active_for(&app, fixed_period_target, fixed_period)
            .unwrap()
            .stacks,
        3
    );
    assert_eq!(
        active_for(&app, per_stack_period_target, per_stack_period)
            .unwrap()
            .stacks,
        3
    );
    assert_eq!(
        app.world()
            .get::<AttributeSet>(fixed_apply_target)
            .unwrap()
            .get(health),
        70.0
    );
    assert_eq!(
        app.world()
            .get::<AttributeSet>(per_stack_apply_target)
            .unwrap()
            .get(health),
        40.0
    );
    assert_eq!(
        app.world()
            .get::<AttributeSet>(fixed_period_target)
            .unwrap()
            .get(health),
        100.0
    );
    assert_eq!(
        app.world()
            .get::<AttributeSet>(per_stack_period_target)
            .unwrap()
            .get(health),
        100.0
    );

    tick(&mut app); // tick 2: no period
    tick(&mut app); // tick 3: period at 3 stacks
    assert_eq!(
        app.world()
            .get::<AttributeSet>(fixed_period_target)
            .unwrap()
            .get(health),
        90.0
    );
    assert_eq!(
        app.world()
            .get::<AttributeSet>(per_stack_period_target)
            .unwrap()
            .get(health),
        70.0
    );

    for _ in 0..2 {
        apply(
            &mut app,
            fixed_period_target,
            &mut order,
            fixed_period,
            None,
        );
        apply(
            &mut app,
            per_stack_period_target,
            &mut order,
            per_stack_period,
            None,
        );
    }
    tick(&mut app); // tick 4: stack to 5
    assert_eq!(
        active_for(&app, fixed_period_target, fixed_period)
            .unwrap()
            .stacks,
        5
    );
    assert_eq!(
        active_for(&app, per_stack_period_target, per_stack_period)
            .unwrap()
            .stacks,
        5
    );
    tick(&mut app); // tick 5: period at 5 stacks
    assert_eq!(
        app.world()
            .get::<AttributeSet>(fixed_period_target)
            .unwrap()
            .get(health),
        80.0
    );
    assert_eq!(
        app.world()
            .get::<AttributeSet>(per_stack_period_target)
            .unwrap()
            .get(health),
        20.0
    );
}

#[test]
fn high_frequency_refresh_compacts_deadlines_without_changing_effects() {
    let mut app = custom_app(|attrs, tags| {
        let speed = attrs.id("MoveSpeed").unwrap();
        EffectRegistry::builder(attrs, tags)
            .effect(
                EffectDefinitionBuilder::new("haste")
                    .ticks(100)
                    .stacking(StackingPolicy::Refresh)
                    .modifier(EffectModifier {
                        attribute: speed,
                        operation: ModifierOp::Add(1.0),
                        priority: 0,
                    }),
            )
            .build()
            .unwrap()
    });
    let actors = 512usize;
    let targets: Vec<_> = (0..actors).map(|_| spawn_sets(&mut app)).collect();
    let haste = effect_id(&app, "haste");
    let speed = attr_id(&app, "MoveSpeed");
    let mut order = ActorProducer::new(24);

    for &target in &targets {
        apply(&mut app, target, &mut order, haste, None);
    }
    tick(&mut app);
    let mut max_pending = app.world().resource::<EffectSchedule>().pending();
    for _ in 0..40 {
        for &target in &targets {
            apply(&mut app, target, &mut order, haste, None);
        }
        tick(&mut app);
        max_pending = max_pending.max(app.world().resource::<EffectSchedule>().pending());
    }
    assert!(
        max_pending <= 4096,
        "pending deadlines grew to {max_pending}"
    );
    assert!(max_pending < actors * 10);
    for &target in &targets {
        let active = app.world().get::<ActiveEffects>(target).unwrap();
        assert_eq!(active.len(), 1);
        let effect = active.iter().next().unwrap();
        assert_eq!(effect.stacks, 1);
        assert_eq!(effect.definition, haste);
        assert_eq!(
            app.world().get::<AttributeSet>(target).unwrap().get(speed),
            6.0
        );
    }
}

#[test]
fn long_refresh_keeps_deadline_index_stable_for_ten_thousand_ticks() {
    let mut app = custom_app(|attrs, tags| {
        let speed = attrs.id("MoveSpeed").unwrap();
        EffectRegistry::builder(attrs, tags)
            .effect(
                EffectDefinitionBuilder::new("long_buff")
                    .ticks(100_000)
                    .stacking(StackingPolicy::Refresh)
                    .modifier(EffectModifier {
                        attribute: speed,
                        operation: ModifierOp::Add(2.0),
                        priority: 0,
                    }),
            )
            .build()
            .unwrap()
    });
    let actors = 8usize;
    let targets: Vec<_> = (0..actors).map(|_| spawn_sets(&mut app)).collect();
    let long_buff = effect_id(&app, "long_buff");
    let speed = attr_id(&app, "MoveSpeed");
    let mut order = ActorProducer::new(31);
    for &target in &targets {
        apply(&mut app, target, &mut order, long_buff, None);
    }
    tick(&mut app);
    let mut max_pending = 0usize;
    for _ in 0..10_000 {
        for &target in &targets {
            apply(&mut app, target, &mut order, long_buff, None);
        }
        tick(&mut app);
        let schedule = app.world().resource::<EffectSchedule>();
        assert_eq!(schedule.pending(), actors);
        assert_eq!(schedule.live(), actors);
        assert_eq!(schedule.stale(), 0);
        max_pending = max_pending.max(schedule.pending());
    }
    assert_eq!(max_pending, actors);
    for &target in &targets {
        let active = app.world().get::<ActiveEffects>(target).unwrap();
        assert_eq!(active.len(), 1);
        assert_eq!(
            app.world().get::<AttributeSet>(target).unwrap().get(speed),
            7.0
        );
    }
    assert_incremental_schedule_accounting(&app);
}

#[test]
fn same_tick_apply_replace_dispel_requests_are_permutation_invariant() {
    fn run(permutation: &[usize]) -> (Vec<EffectEvent>, f32, bool, bool, usize) {
        let mut app = custom_app(|attrs, tags| {
            let attack = attrs.id("Attack").unwrap();
            let poisoned = tags.id("Damage.Magic.Fire").unwrap();
            let frozen = tags.id("State.Frozen").unwrap();
            EffectRegistry::builder(attrs, tags)
                .effect(
                    EffectDefinitionBuilder::new("poison")
                        .infinite()
                        .effect_tag(tags.id("State.Stunned").unwrap())
                        .granted_tag(poisoned)
                        .modifier(EffectModifier {
                            attribute: attack,
                            operation: ModifierOp::Add(1.0),
                            priority: 0,
                        }),
                )
                .effect(
                    EffectDefinitionBuilder::new("replace_buff")
                        .infinite()
                        .stacking(StackingPolicy::Replace)
                        .granted_tag(frozen)
                        .modifier(EffectModifier {
                            attribute: attack,
                            operation: ModifierOp::Add(8.0),
                            priority: 0,
                        }),
                )
                .build()
                .unwrap()
        });
        let player = spawn_sets(&mut app);
        let poison = effect_id(&app, "poison");
        let replace_buff = effect_id(&app, "replace_buff");
        let query = TagQuery::from_tags(
            app.world().resource::<ActorRuntime>().tag_registry(),
            ["State.Stunned"],
        )
        .unwrap();
        let commands = [
            (
                ActorOrder {
                    producer: 3,
                    sequence: 1,
                },
                EffectCommand::Apply {
                    effect: poison,
                    instigator: None,
                },
            ),
            (
                ActorOrder {
                    producer: 3,
                    sequence: 2,
                },
                EffectCommand::Dispel { query },
            ),
            (
                ActorOrder {
                    producer: 3,
                    sequence: 3,
                },
                EffectCommand::Apply {
                    effect: replace_buff,
                    instigator: None,
                },
            ),
            (
                ActorOrder {
                    producer: 3,
                    sequence: 4,
                },
                EffectCommand::Apply {
                    effect: replace_buff,
                    instigator: None,
                },
            ),
        ];
        for &index in permutation {
            let (order, command) = commands[index].clone();
            request(&mut app, player, order, command);
        }
        tick(&mut app);
        let events = current_events(&mut app);
        let attack = attr_id(&app, "Attack");
        let attack_value = app.world().get::<AttributeSet>(player).unwrap().get(attack);
        let poisoned = app
            .world()
            .resource::<ActorRuntime>()
            .tag_id("Damage.Magic.Fire")
            .unwrap();
        let frozen = app
            .world()
            .resource::<ActorRuntime>()
            .tag_id("State.Frozen")
            .unwrap();
        let tags = app.world().get::<TagSet>(player).unwrap();
        let has_poisoned = tags.has(poisoned);
        let has_frozen = tags.has(frozen);
        let active_len = app
            .world()
            .get::<ActiveEffects>(player)
            .map_or(0, ActiveEffects::len);
        (events, attack_value, has_poisoned, has_frozen, active_len)
    }

    let base = run(&[0, 1, 2, 3]);
    assert_eq!(base.1, 18.0);
    assert!(!base.2);
    assert!(base.3);
    assert_eq!(base.4, 1);
    let mut permutation = [0usize, 1, 2, 3];
    fn permutations(items: &mut [usize], k: usize, out: &mut Vec<Vec<usize>>) {
        if k == 1 {
            out.push(items.to_vec());
            return;
        }
        permutations(items, k - 1, out);
        for i in 0..k - 1 {
            if k.is_multiple_of(2) {
                items.swap(i, k - 1);
            } else {
                items.swap(0, k - 1);
            }
            permutations(items, k - 1, out);
        }
    }
    let mut all = Vec::new();
    permutations(&mut permutation, 4, &mut all);
    assert_eq!(all.len(), 24);
    for permutation in all {
        assert_eq!(run(&permutation), base, "permutation {permutation:?}");
    }
}

fn copy_dir_all(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        if ty.is_dir() {
            copy_dir_all(&entry.path(), &dst.join(entry.file_name()))?;
        } else if ty.is_file() {
            std::fs::copy(entry.path(), dst.join(entry.file_name()))?;
        }
    }
    Ok(())
}

#[test]
fn json_effect_fields_configure_execution_scaling_and_period_failure_policy() {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "actor_runtime_effect_json_{}_{}",
        std::process::id(),
        unique
    ));
    let demo_src = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/demo");
    let demo_dst = root.join("demo");
    copy_dir_all(&demo_src, &demo_dst).unwrap();
    std::fs::write(
        demo_dst.join("effects.json"),
        r#"{
            "effects": [
                {
                    "id": "json_poison",
                    "duration": "infinite",
                    "period": {
                        "ticks": 2,
                        "execute_on_apply": false,
                        "failure_policy": "skip_and_continue"
                    },
                    "stacking": {
                        "type": "Stack",
                        "max_stacks": 3,
                        "refresh_duration": false,
                        "scope": "ByTarget"
                    },
                    "execution_scaling": "per_stack",
                    "executions": [
                        {
                            "operation": "Consume",
                            "attribute": "Health",
                            "amount": 10.0
                        }
                    ]
                }
            ]
        }"#,
    )
    .unwrap();
    let runtime =
        load_actor_runtime(demo_dst.join("manifest.json"), &CallbackRegistry::demo()).unwrap();
    let mut app = App::new();
    app.insert_resource(runtime)
        .insert_resource(RuntimeSettings {
            fixed_timestep: Duration::from_millis(10),
            ..Default::default()
        })
        .add_plugins((ActorRuntimePlugin, EffectPlugin));

    let mut order = ActorProducer::new(25);
    let player = spawn_sets(&mut app);
    let json_poison = effect_id(&app, "json_poison");
    let health = attr_id(&app, "Health");
    apply(&mut app, player, &mut order, json_poison, None);
    apply(&mut app, player, &mut order, json_poison, None);
    tick(&mut app); // tick 1: two stacks, next period tick 3
    assert_eq!(active_for(&app, player, json_poison).unwrap().stacks, 2);
    assert_eq!(
        app.world().get::<AttributeSet>(player).unwrap().get(health),
        100.0
    );
    tick(&mut app); // tick 2
    let _ = current_events(&mut app);
    app.world_mut().entity_mut(player).remove::<AttributeSet>();
    tick(&mut app); // tick 3: execution fails, SkipAndContinue advances to tick 5
    let effect = active_for(&app, player, json_poison).unwrap();
    assert_eq!(effect.next_period_tick, Some(5));
    let events = current_events(&mut app);
    assert!(events.iter().any(|event| {
        event.kind == EffectEventKind::Rejected(EffectError::MissingAttributeSet)
    }));
    assert!(
        !events
            .iter()
            .any(|event| { event.kind == EffectEventKind::PeriodExecuted })
    );
    let runtime = app.world().resource::<ActorRuntime>();
    let attributes = AttributeSet::new(runtime.attribute_registry());
    app.world_mut().entity_mut(player).insert(attributes);
    tick(&mut app); // tick 4
    let _ = current_events(&mut app);
    tick(&mut app); // tick 5: two stacks * 10 damage
    assert_eq!(
        app.world().get::<AttributeSet>(player).unwrap().get(health),
        80.0
    );
    let events = current_events(&mut app);
    assert!(
        events
            .iter()
            .any(|event| { event.kind == EffectEventKind::PeriodExecuted })
    );
    let _ = std::fs::remove_dir_all(&root);
}

// --- v2.4.7 differential and stress coverage -----------------------------------

fn expected_live_deadlines(app: &App) -> usize {
    let now = app
        .world()
        .get_resource::<ActorEffects>()
        .map_or(0, ActorEffects::tick);
    let world = app.world();
    let mut expected = 0usize;
    let mut query = world.try_query::<&ActiveEffects>().unwrap();
    for active in query.iter(world) {
        for effect in active.iter() {
            if effect.expire_tick.is_some_and(|tick| tick > now) {
                expected += 1;
            }
            if effect.next_period_tick.is_some_and(|tick| {
                tick > now && effect.expire_tick.is_none_or(|expire| tick < expire)
            }) {
                expected += 1;
            }
        }
    }
    expected
}

fn assert_incremental_schedule_accounting(app: &App) {
    let expected_live = expected_live_deadlines(app);
    let schedule = app.world().resource::<EffectSchedule>();
    assert_eq!(
        schedule.pending(),
        schedule.live() + schedule.stale(),
        "pending must equal live plus stale"
    );
    assert_eq!(
        schedule.stale(),
        0,
        "physical replacement should leave no stale deadline records"
    );
    assert_eq!(
        schedule.live(),
        expected_live,
        "incremental live deadline count must match full scan"
    );
}

#[test]
fn incremental_deadline_counts_match_full_scan() {
    let mut app = custom_app(|attrs, tags| {
        let attack = attrs.id("Attack").unwrap();
        let move_speed = attrs.id("MoveSpeed").unwrap();
        let health = attrs.id("Health").unwrap();
        let stunned = tags.id("State.Stunned").unwrap();
        EffectRegistry::builder(attrs, tags)
            .effect(
                EffectDefinitionBuilder::new("refresh_buff")
                    .ticks(6)
                    .stacking(StackingPolicy::Refresh)
                    .modifier(EffectModifier {
                        attribute: attack,
                        operation: ModifierOp::Add(1.0),
                        priority: 0,
                    }),
            )
            .effect(
                EffectDefinitionBuilder::new("refresh_periodic")
                    .ticks(6)
                    .period(PeriodPolicy {
                        ticks: 2,
                        execute_on_apply: false,
                        failure_policy: PeriodFailurePolicy::Remove,
                    })
                    .stacking(StackingPolicy::Refresh)
                    .execution(EffectExecution::Consume {
                        attribute: health,
                        amount: 1.0,
                    }),
            )
            .effect(
                EffectDefinitionBuilder::new("independent")
                    .ticks(4)
                    .stacking(StackingPolicy::Independent)
                    .modifier(EffectModifier {
                        attribute: move_speed,
                        operation: ModifierOp::Add(1.0),
                        priority: 0,
                    }),
            )
            .effect(
                EffectDefinitionBuilder::new("stacked")
                    .infinite()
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
                EffectDefinitionBuilder::new("tagged")
                    .ticks(4)
                    .stacking(StackingPolicy::Independent)
                    .effect_tag(stunned)
                    .modifier(EffectModifier {
                        attribute: attack,
                        operation: ModifierOp::Add(3.0),
                        priority: 0,
                    }),
            )
            .build()
            .unwrap()
    });
    let mut order = ActorProducer::new(30);
    let actors = (0..8).map(|_| spawn_sets(&mut app)).collect::<Vec<_>>();
    let effects = [
        effect_id(&app, "refresh_buff"),
        effect_id(&app, "refresh_periodic"),
        effect_id(&app, "independent"),
        effect_id(&app, "stacked"),
        effect_id(&app, "tagged"),
    ];
    let query = TagQuery::from_tags(
        app.world().resource::<ActorRuntime>().tag_registry(),
        ["State.Stunned"],
    )
    .unwrap();
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        seed
    };

    for step in 0..160usize {
        for _ in 0..4 {
            let target = actors[(next() as usize) % actors.len()];
            let effect = effects[(next() as usize) % effects.len()];
            let command = match next() % 100 {
                0..=59 => EffectCommand::Apply {
                    effect,
                    instigator: None,
                },
                60..=74 => {
                    let instance = app
                        .world()
                        .get::<ActiveEffects>(target)
                        .and_then(|active| active.iter().next().map(|effect| effect.instance));
                    match instance {
                        Some(instance) => EffectCommand::Remove { instance },
                        None => EffectCommand::Clear,
                    }
                }
                75..=84 => EffectCommand::Dispel {
                    query: query.clone(),
                },
                85..=94 => EffectCommand::Clear,
                _ => EffectCommand::Apply {
                    effect,
                    instigator: None,
                },
            };
            request(&mut app, target, order.next_order(), command);
        }
        tick(&mut app);
        let _ = current_events(&mut app);
        assert_incremental_schedule_accounting(&app);

        if step % 9 == 8 {
            let target = actors[(next() as usize) % actors.len()];
            if app.world().get::<ActiveEffects>(target).is_some() {
                app.world_mut().entity_mut(target).remove::<ActiveEffects>();
                assert_incremental_schedule_accounting(&app);
            }
        }
    }

    let mut schedule = app.world_mut().resource_mut::<EffectSchedule>();
    let pending = schedule.pending();
    let mut due = schedule.take_due(u64::MAX);
    assert_eq!(due.len(), pending);
    assert_eq!(schedule.pending(), 0);
    assert_eq!(schedule.live(), 0);
    assert_eq!(schedule.stale(), 0);
    let before = due.clone();
    due.sort_by_key(|deadline| {
        (
            deadline.tick,
            deadline.kind,
            deadline.target,
            deadline.instance,
        )
    });
    assert_eq!(due, before);
}

#[derive(Clone, Copy)]
struct LifecycleRef {
    target: Entity,
    effect: EffectId,
    instigator: Option<Entity>,
}

fn lifecycle_multiset(app: &App) -> Vec<(Entity, EffectId, Option<Entity>)> {
    let world = app.world();
    let mut query = world.try_query::<(Entity, &ActiveEffects)>().unwrap();
    let mut actual = Vec::new();
    for (target, active) in query.iter(world) {
        for effect in active.iter() {
            actual.push((target, effect.definition, effect.instigator));
        }
    }
    actual.sort();
    actual
}

fn assert_lifecycle_reference(app: &App, model: &[LifecycleRef]) {
    let mut expected = model
        .iter()
        .map(|entry| (entry.target, entry.effect, entry.instigator))
        .collect::<Vec<_>>();
    expected.sort();
    assert_eq!(lifecycle_multiset(app), expected);
    assert_incremental_schedule_accounting(app);
}

#[test]
fn lifecycle_index_matches_reference_model() {
    let mut app = custom_app(|attrs, tags| {
        let attack = attrs.id("Attack").unwrap();
        let add = |builder: EffectDefinitionBuilder| {
            builder.modifier(EffectModifier {
                attribute: attack,
                operation: ModifierOp::Add(1.0),
                priority: 0,
            })
        };
        EffectRegistry::builder(attrs, tags)
            .effect(add(EffectDefinitionBuilder::new("death_remove")
                .infinite()
                .cleanup(EffectCleanup {
                    on_death: RemovalPolicy::Remove,
                    on_instigator_lost: RemovalPolicy::Keep,
                })))
            .effect(add(EffectDefinitionBuilder::new("instigator_remove")
                .infinite()
                .cleanup(EffectCleanup {
                    on_death: RemovalPolicy::Keep,
                    on_instigator_lost: RemovalPolicy::Remove,
                })))
            .effect(add(EffectDefinitionBuilder::new("both_remove")
                .infinite()
                .cleanup(EffectCleanup {
                    on_death: RemovalPolicy::Remove,
                    on_instigator_lost: RemovalPolicy::Remove,
                })))
            .effect(add(EffectDefinitionBuilder::new("keep_all")
                .infinite()
                .cleanup(EffectCleanup {
                    on_death: RemovalPolicy::Keep,
                    on_instigator_lost: RemovalPolicy::Keep,
                })))
            .effect(add(EffectDefinitionBuilder::new("timed")
                .ticks(10)
                .stacking(StackingPolicy::Independent)))
            .build()
            .unwrap()
    });
    let mut order = ActorProducer::new(31);
    let targets = (0..4).map(|_| spawn_sets(&mut app)).collect::<Vec<_>>();
    let instigators = [spawn_sets(&mut app), spawn_sets(&mut app)];
    let definitions = [
        (
            effect_id(&app, "death_remove"),
            RemovalPolicy::Remove,
            RemovalPolicy::Keep,
        ),
        (
            effect_id(&app, "instigator_remove"),
            RemovalPolicy::Keep,
            RemovalPolicy::Remove,
        ),
        (
            effect_id(&app, "both_remove"),
            RemovalPolicy::Remove,
            RemovalPolicy::Remove,
        ),
        (
            effect_id(&app, "keep_all"),
            RemovalPolicy::Keep,
            RemovalPolicy::Keep,
        ),
        (
            effect_id(&app, "timed"),
            RemovalPolicy::Remove,
            RemovalPolicy::Remove,
        ),
    ];
    let mut model = Vec::new();

    for (target_index, &target) in targets.iter().enumerate() {
        for (definition_index, &(effect, _, _)) in definitions.iter().enumerate() {
            let instigator = if definition_index % 2 == 0 {
                Some(instigators[(target_index + definition_index) % instigators.len()])
            } else {
                None
            };
            apply(&mut app, target, &mut order, effect, instigator);
            model.push(LifecycleRef {
                target,
                effect,
                instigator,
            });
        }
    }
    tick(&mut app);
    let _ = current_events(&mut app);
    assert_lifecycle_reference(&app, &model);

    // Explicit removal updates the reverse index and schedule.
    let remove_target = targets[1];
    let remove_instance = app
        .world()
        .get::<ActiveEffects>(remove_target)
        .unwrap()
        .iter()
        .next()
        .unwrap();
    let removed_ref = LifecycleRef {
        target: remove_target,
        effect: remove_instance.definition,
        instigator: remove_instance.instigator,
    };
    let removed_instance = remove_instance.instance;
    remove(&mut app, remove_target, &mut order, removed_instance);
    if let Some(position) = model.iter().position(|entry| {
        entry.target == removed_ref.target
            && entry.effect == removed_ref.effect
            && entry.instigator == removed_ref.instigator
    }) {
        model.swap_remove(position);
    }
    tick(&mut app);
    let _ = current_events(&mut app);
    assert_lifecycle_reference(&app, &model);

    // Death removes only Remove-policy effects and keeps Keep-policy effects.
    let victim = targets[0];
    app.world_mut().write_message(ActorMessage {
        target: victim,
        order: order.next_order(),
        event: ActorEvent::Die,
    });
    model.retain(|entry| {
        if entry.target != victim {
            return true;
        }
        let (_, on_death, _) = definitions
            .iter()
            .find(|(effect, _, _)| *effect == entry.effect)
            .unwrap();
        *on_death == RemovalPolicy::Keep
    });
    tick(&mut app);
    let _ = current_events(&mut app);
    assert_lifecycle_reference(&app, &model);

    // Revive then apply again; previously removed effects are not restored.
    app.world_mut().write_message(ActorMessage {
        target: victim,
        order: order.next_order(),
        event: ActorEvent::Revive,
    });
    tick(&mut app);
    apply(
        &mut app,
        victim,
        &mut order,
        definitions[4].0,
        Some(instigators[0]),
    );
    model.push(LifecycleRef {
        target: victim,
        effect: definitions[4].0,
        instigator: Some(instigators[0]),
    });
    tick(&mut app);
    let _ = current_events(&mut app);
    assert_lifecycle_reference(&app, &model);

    // Losing one instigator cleans tracked effects deterministically.
    let lost = instigators[0];
    app.world_mut().despawn(lost);
    model.retain(|entry| {
        if entry.instigator != Some(lost) {
            return true;
        }
        let (_, _, on_lost) = definitions
            .iter()
            .find(|(effect, _, _)| *effect == entry.effect)
            .unwrap();
        *on_lost == RemovalPolicy::Keep
    });
    tick(&mut app);
    let _ = current_events(&mut app);
    assert_lifecycle_reference(&app, &model);

    // New instigator with the same role does not disturb existing entries.
    let replacement = spawn_sets(&mut app);
    for &target in &targets[..3] {
        apply(
            &mut app,
            target,
            &mut order,
            definitions[2].0,
            Some(replacement),
        );
        model.push(LifecycleRef {
            target,
            effect: definitions[2].0,
            instigator: Some(replacement),
        });
    }
    tick(&mut app);
    let _ = current_events(&mut app);
    assert_lifecycle_reference(&app, &model);

    // Direct component discard immediately updates schedule and reverse index.
    let reinserted = targets[2];
    app.world_mut()
        .entity_mut(reinserted)
        .remove::<ActiveEffects>();
    model.retain(|entry| entry.target != reinserted);
    assert_lifecycle_reference(&app, &model);
    apply(
        &mut app,
        reinserted,
        &mut order,
        definitions[2].0,
        Some(replacement),
    );
    model.push(LifecycleRef {
        target: reinserted,
        effect: definitions[2].0,
        instigator: Some(replacement),
    });
    tick(&mut app);
    let _ = current_events(&mut app);
    assert_lifecycle_reference(&app, &model);

    // Despawning the remaining old instigator also drops stale index entries.
    let other_lost = instigators[1];
    app.world_mut().despawn(other_lost);
    model.retain(|entry| {
        if entry.instigator != Some(other_lost) {
            return true;
        }
        let (_, _, on_lost) = definitions
            .iter()
            .find(|(effect, _, _)| *effect == entry.effect)
            .unwrap();
        *on_lost == RemovalPolicy::Keep
    });
    tick(&mut app);
    let _ = current_events(&mut app);
    assert_lifecycle_reference(&app, &model);
}

#[test]
fn mass_despawn_leaves_no_schedule_references() {
    let mut app = custom_app(|attrs, tags| {
        let health = attrs.id("Health").unwrap();
        EffectRegistry::builder(attrs, tags)
            .effect(
                EffectDefinitionBuilder::new("mass_effect")
                    .ticks(20)
                    .period(PeriodPolicy {
                        ticks: 2,
                        execute_on_apply: false,
                        failure_policy: PeriodFailurePolicy::Remove,
                    })
                    .stacking(StackingPolicy::Independent)
                    .execution(EffectExecution::Consume {
                        attribute: health,
                        amount: 1.0,
                    }),
            )
            .build()
            .unwrap()
    });
    let mut order = ActorProducer::new(32);
    let effect = effect_id(&app, "mass_effect");
    let actors = (0..128).map(|_| spawn_sets(&mut app)).collect::<Vec<_>>();
    write_all(&mut app, &actors, &mut order, effect);
    tick(&mut app);
    let initial_pending = app.world().resource::<EffectSchedule>().pending();
    assert!(initial_pending > 0);
    assert_eq!(
        app.world().resource::<EffectSchedule>().live(),
        initial_pending
    );

    for &actor in &actors[..64] {
        assert!(app.world_mut().despawn(actor));
    }
    {
        let schedule = app.world().resource::<EffectSchedule>();
        assert_eq!(schedule.stale(), 0);
        assert_eq!(schedule.pending(), schedule.live());
        assert!(schedule.pending() > 0);
    }
    for &actor in &actors[64..] {
        assert!(app.world_mut().despawn(actor));
    }
    {
        let schedule = app.world().resource::<EffectSchedule>();
        assert_eq!(schedule.pending(), 0);
        assert_eq!(schedule.live(), 0);
        assert_eq!(schedule.stale(), 0);
    }
    {
        let mut schedule = app.world_mut().resource_mut::<EffectSchedule>();
        assert!(schedule.take_due(u64::MAX).is_empty());
    }
    let world = app.world();
    let mut query = world.try_query::<&ActiveEffects>().unwrap();
    assert_eq!(query.iter(world).count(), 0);

    // Batch entity removal through the public schedule API stays consistent.
    let batch = (0..32).map(|_| spawn_sets(&mut app)).collect::<Vec<_>>();
    write_all(&mut app, &batch, &mut order, effect);
    tick(&mut app);
    assert!(app.world().resource::<EffectSchedule>().pending() > 0);
    app.world_mut()
        .resource_mut::<EffectSchedule>()
        .remove_entities(&batch);
    let schedule = app.world().resource::<EffectSchedule>();
    assert_eq!(schedule.pending(), 0);
    assert_eq!(schedule.live(), 0);
    assert_eq!(schedule.stale(), 0);
}

fn write_all(app: &mut App, targets: &[Entity], order: &mut ActorProducer, effect: EffectId) {
    for &target in targets {
        apply(app, target, order, effect, None);
    }
}

#[test]
fn reinsert_active_effects_preserves_new_instances() {
    let mut app = custom_app(|attrs, tags| {
        let attack = attrs.id("Attack").unwrap();
        EffectRegistry::builder(attrs, tags)
            .effect(
                EffectDefinitionBuilder::new("reinsert_buff")
                    .ticks(5)
                    .stacking(StackingPolicy::Refresh)
                    .modifier(EffectModifier {
                        attribute: attack,
                        operation: ModifierOp::Add(2.0),
                        priority: 0,
                    }),
            )
            .build()
            .unwrap()
    });
    let mut order = ActorProducer::new(33);
    let player = spawn_sets(&mut app);
    let buff = effect_id(&app, "reinsert_buff");
    let attack = attr_id(&app, "Attack");

    apply(&mut app, player, &mut order, buff, None);
    tick(&mut app);
    let old_instance = instance_for(&app, player, buff).unwrap();
    assert_eq!(
        app.world().get::<AttributeSet>(player).unwrap().get(attack),
        12.0
    );
    assert_eq!(app.world().resource::<EffectSchedule>().pending(), 1);

    // Remove and reinsert the component in the same tick, then apply a fresh
    // instance. The discard cleanup must not cancel the new instance.
    app.world_mut().entity_mut(player).remove::<ActiveEffects>();
    assert_eq!(app.world().resource::<EffectSchedule>().pending(), 0);
    app.world_mut()
        .entity_mut(player)
        .insert(ActiveEffects::new());
    apply(&mut app, player, &mut order, buff, None);

    tick(&mut app);
    let new_instance = instance_for(&app, player, buff).unwrap();
    assert_ne!(new_instance, old_instance);
    assert_eq!(app.world().get::<ActiveEffects>(player).unwrap().len(), 1);
    assert!(
        app.world()
            .get::<ActiveEffects>(player)
            .unwrap()
            .get(old_instance)
            .is_none()
    );
    assert_eq!(
        app.world().get::<AttributeSet>(player).unwrap().get(attack),
        12.0
    );
    assert_incremental_schedule_accounting(&app);

    // A discard without an immediate reinsert still clears the instance.
    app.world_mut().entity_mut(player).remove::<ActiveEffects>();
    assert_eq!(app.world().resource::<EffectSchedule>().pending(), 0);
    assert_incremental_schedule_accounting(&app);
    tick(&mut app);
    assert_eq!(
        app.world().get::<AttributeSet>(player).unwrap().get(attack),
        10.0
    );
}

#[test]
fn execution_scratch_matches_clone_reference() {
    let mut app = custom_app(|attrs, tags| {
        let health = attrs.id("Health").unwrap();
        let mana = attrs.id("Mana").unwrap();
        EffectRegistry::builder(attrs, tags)
            .effect(
                EffectDefinitionBuilder::new("multi_mix")
                    .instant()
                    .execution(EffectExecution::Consume {
                        attribute: health,
                        amount: 5.0,
                    })
                    .execution(EffectExecution::Consume {
                        attribute: mana,
                        amount: 4.0,
                    })
                    .execution(EffectExecution::Restore {
                        attribute: health,
                        amount: 3.0,
                    })
                    .execution(EffectExecution::Restore {
                        attribute: mana,
                        amount: 2.0,
                    })
                    .execution(EffectExecution::Consume {
                        attribute: health,
                        amount: 1.0,
                    }),
            )
            .effect(
                EffectDefinitionBuilder::new("overflow")
                    .instant()
                    .execution(EffectExecution::Restore {
                        attribute: health,
                        amount: f32::MAX,
                    })
                    .execution(EffectExecution::Restore {
                        attribute: health,
                        amount: f32::MAX,
                    }),
            )
            .build()
            .unwrap()
    });
    let mut order = ActorProducer::new(34);
    let player = spawn_sets(&mut app);
    let multi_mix = effect_id(&app, "multi_mix");
    let overflow = effect_id(&app, "overflow");
    let health = attr_id(&app, "Health");
    let mana = attr_id(&app, "Mana");

    let mut reference = app.world().get::<AttributeSet>(player).unwrap().clone();
    reference.consume(health, 5.0).unwrap();
    reference.consume(mana, 4.0).unwrap();
    reference.restore(health, 3.0).unwrap();
    reference.restore(mana, 2.0).unwrap();
    reference.consume(health, 1.0).unwrap();
    reference.recalculate();

    apply(&mut app, player, &mut order, multi_mix, None);
    tick(&mut app);
    {
        let actual = app.world().get::<AttributeSet>(player).unwrap();
        assert_eq!(actual.base(health), reference.base(health));
        assert_eq!(actual.base(mana), reference.base(mana));
        assert_eq!(actual.get(health), reference.get(health));
        assert_eq!(actual.get(mana), reference.get(mana));
        assert!(app.world().get::<ActiveEffects>(player).is_none());
    }

    let before_health = app
        .world()
        .get::<AttributeSet>(player)
        .unwrap()
        .base(health);
    let before_mana = app.world().get::<AttributeSet>(player).unwrap().base(mana);
    let _ = current_events(&mut app);
    apply(&mut app, player, &mut order, overflow, None);
    tick(&mut app);
    {
        let actual = app.world().get::<AttributeSet>(player).unwrap();
        assert_eq!(actual.base(health), before_health);
        assert_eq!(actual.base(mana), before_mana);
        assert!(app.world().get::<ActiveEffects>(player).is_none());
    }
    let events = current_events(&mut app);
    assert!(events.iter().any(|event| {
        event.kind == EffectEventKind::Rejected(EffectError::Attribute(AttributeError::NonFinite))
    }));
}

#[test]
fn schedule_compaction_preserves_event_order() {
    let mut app = custom_app(|attrs, tags| {
        let attack = attrs.id("Attack").unwrap();
        let health = attrs.id("Health").unwrap();
        EffectRegistry::builder(attrs, tags)
            .effect(
                EffectDefinitionBuilder::new("short_expire")
                    .ticks(4)
                    .modifier(EffectModifier {
                        attribute: attack,
                        operation: ModifierOp::Add(1.0),
                        priority: 0,
                    }),
            )
            .effect(
                EffectDefinitionBuilder::new("period_a")
                    .ticks(7)
                    .period(PeriodPolicy {
                        ticks: 2,
                        execute_on_apply: false,
                        failure_policy: PeriodFailurePolicy::Remove,
                    })
                    .execution(EffectExecution::Consume {
                        attribute: health,
                        amount: 1.0,
                    }),
            )
            .effect(
                EffectDefinitionBuilder::new("period_b")
                    .ticks(9)
                    .period(PeriodPolicy {
                        ticks: 3,
                        execute_on_apply: false,
                        failure_policy: PeriodFailurePolicy::Remove,
                    })
                    .execution(EffectExecution::Consume {
                        attribute: health,
                        amount: 1.0,
                    }),
            )
            .build()
            .unwrap()
    });
    let mut order = ActorProducer::new(35);
    let actors = (0..24).map(|_| spawn_sets(&mut app)).collect::<Vec<_>>();
    let short_expire = effect_id(&app, "short_expire");
    let period_a = effect_id(&app, "period_a");
    let period_b = effect_id(&app, "period_b");
    for &actor in &actors {
        apply(&mut app, actor, &mut order, short_expire, None);
        apply(&mut app, actor, &mut order, period_a, None);
        apply(&mut app, actor, &mut order, period_b, None);
    }
    tick(&mut app);
    let _ = current_events(&mut app);
    let pending_before = app.world().resource::<EffectSchedule>().pending();
    assert!(pending_before > 0);
    let removed = app
        .world_mut()
        .resource_mut::<EffectSchedule>()
        .compact(|_| true);
    assert_eq!(removed, 0);
    {
        let schedule = app.world().resource::<EffectSchedule>();
        assert_eq!(schedule.pending(), pending_before);
        assert_eq!(schedule.live(), pending_before);
        assert_eq!(schedule.stale(), 0);
    }

    for _ in 0..10 {
        let (next_tick, due) = {
            let now = app
                .world()
                .get_resource::<ActorEffects>()
                .map_or(0, ActorEffects::tick);
            let next_tick = now + 1;
            let world = app.world();
            let mut query = world.try_query::<(Entity, &ActiveEffects)>().unwrap();
            let mut due = Vec::new();
            for (target, active) in query.iter(world) {
                for effect in active.iter() {
                    if let Some(expire) = effect.expire_tick
                        && expire <= next_tick
                    {
                        due.push((expire, DeadlineKind::Expire, target, effect.instance));
                    }
                    if let Some(period) = effect.next_period_tick
                        && period <= next_tick
                        && effect.expire_tick.is_none_or(|expire| period < expire)
                    {
                        due.push((period, DeadlineKind::Period, target, effect.instance));
                    }
                }
            }
            due.sort();
            (next_tick, due)
        };
        tick(&mut app);
        let events = current_events(&mut app);
        let mut actual = Vec::new();
        for event in events {
            match event.kind {
                EffectEventKind::Removed(RemovalReason::Expired) => actual.push((
                    DeadlineKind::Expire,
                    event.target,
                    event.instance.expect("expiry instance"),
                )),
                EffectEventKind::PeriodExecuted => actual.push((
                    DeadlineKind::Period,
                    event.target,
                    event.instance.expect("period instance"),
                )),
                _ => {}
            }
        }
        let expected = due
            .iter()
            .map(|&(_, kind, target, instance)| (kind, target, instance))
            .collect::<Vec<_>>();
        assert_eq!(
            actual, expected,
            "deadline event order after compaction at tick {next_tick}"
        );
    }
    let schedule = app.world().resource::<EffectSchedule>();
    assert_eq!(schedule.pending(), 0);
    assert_eq!(schedule.live(), 0);
    assert_eq!(schedule.stale(), 0);
}

#[test]
fn protected_effects_survive_dispel_and_clear_but_can_be_explicitly_removed() {
    let mut app = custom_app(|attrs, tags| {
        let frozen = tags.id("State.Frozen").unwrap();
        EffectRegistry::builder(attrs, tags)
            .effect(
                EffectDefinitionBuilder::new("public_freeze")
                    .infinite()
                    .effect_tag(frozen),
            )
            .effect(
                EffectDefinitionBuilder::new("protected_freeze")
                    .infinite()
                    .effect_tag(frozen)
                    .ownership(EffectOwnership::Protected),
            )
            .build()
            .unwrap()
    });
    let mut order = ActorProducer::new(7);
    let target = spawn_sets(&mut app);
    let public = effect_id(&app, "public_freeze");
    let protected = effect_id(&app, "protected_freeze");
    assert_eq!(
        app.world()
            .resource::<EffectRegistry>()
            .get(public)
            .unwrap()
            .ownership,
        EffectOwnership::Public
    );
    assert_eq!(
        app.world()
            .resource::<EffectRegistry>()
            .get(protected)
            .unwrap()
            .ownership,
        EffectOwnership::Protected
    );

    apply(&mut app, target, &mut order, public, None);
    apply(&mut app, target, &mut order, protected, None);
    tick(&mut app);
    assert_eq!(app.world().get::<ActiveEffects>(target).unwrap().len(), 2);

    let query = TagQuery::from_tags(
        app.world().resource::<ActorRuntime>().tag_registry(),
        ["State.Frozen"],
    )
    .unwrap();
    request(
        &mut app,
        target,
        order.next_order(),
        EffectCommand::Dispel { query },
    );
    tick(&mut app);
    let active = app.world().get::<ActiveEffects>(target).unwrap();
    assert_eq!(active.len(), 1);
    assert!(active_for(&app, target, public).is_none());
    assert!(active_for(&app, target, protected).is_some());

    apply(&mut app, target, &mut order, public, None);
    tick(&mut app);
    assert_eq!(app.world().get::<ActiveEffects>(target).unwrap().len(), 2);
    request(&mut app, target, order.next_order(), EffectCommand::Clear);
    tick(&mut app);
    let active = app.world().get::<ActiveEffects>(target).unwrap();
    assert_eq!(active.len(), 1);
    assert!(active_for(&app, target, public).is_none());
    assert!(active_for(&app, target, protected).is_some());

    let instance = instance_for(&app, target, protected).unwrap();
    remove(&mut app, target, &mut order, instance);
    tick(&mut app);
    assert!(active_for(&app, target, protected).is_none());
    assert_eq!(app.world().get::<ActiveEffects>(target).unwrap().len(), 0);
}

#[test]
fn registry_builder_from_registry_preserves_ids_and_resolves_appended_names() {
    let runtime = prototype().unwrap();
    let attrs = runtime.attribute_registry();
    let tags = runtime.tag_registry();
    let base = EffectRegistry::builder(attrs, tags)
        .effect(EffectDefinitionBuilder::new("alpha").infinite())
        .effect(
            EffectDefinitionBuilder::new("beta")
                .infinite()
                .ownership(EffectOwnership::Protected),
        )
        .build()
        .unwrap();
    let alpha = base.id("alpha").unwrap();
    let beta = base.id("beta").unwrap();
    assert_eq!(base.len(), 2);
    assert_eq!(alpha.index(), 0);
    assert_eq!(beta.index(), 1);

    let extended = EffectRegistryBuilder::from_registry(&base)
        .effect(EffectDefinitionBuilder::new("gamma").infinite())
        .build()
        .unwrap();
    assert_eq!(extended.len(), 3);
    assert_eq!(extended.id("alpha"), Some(alpha));
    assert_eq!(extended.id("beta"), Some(beta));
    assert_eq!(extended.name(alpha), Some("alpha"));
    assert_eq!(extended.name(beta), Some("beta"));
    assert_eq!(
        extended.get(beta).unwrap().ownership,
        EffectOwnership::Protected
    );
    assert_eq!(extended.definitions()[0].id, alpha);
    assert_eq!(extended.definitions()[1].id, beta);
    let gamma = extended.id("gamma").expect("appended name resolves");
    assert_eq!(gamma.index(), 2);
    assert_eq!(extended.name(gamma), Some("gamma"));
    assert_eq!(
        extended.get(gamma).unwrap().ownership,
        EffectOwnership::Public
    );
    assert_eq!(base.len(), 2);
    assert_eq!(base.id("gamma"), None);

    let duplicate = EffectRegistryBuilder::from_registry(&base)
        .effect(EffectDefinitionBuilder::new("alpha").infinite())
        .build();
    assert!(duplicate.is_err());
}
