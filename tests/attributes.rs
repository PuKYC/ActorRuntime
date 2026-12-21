#![cfg(feature = "attributes")]

use std::time::Duration;

use actor_runtime::prelude::*;
use actor_runtime::prototype;
use bevy::prelude::*;

fn demo_registry() -> AttributeRegistry {
    AttributeRegistry::builder()
        .attribute(AttributeBuilder::stat("MaxHealth", 100.0).min(1.0))
        .attribute(
            AttributeBuilder::resource("Health", 100.0)
                .min(0.0)
                .max_attribute("MaxHealth"),
        )
        .attribute(AttributeBuilder::stat("Attack", 10.0).min(0.0))
        .attribute(AttributeBuilder::stat("MoveSpeed", 5.0).min(0.0))
        .build()
        .unwrap()
}

fn demo_ids(registry: &AttributeRegistry) -> (AttributeId, AttributeId, AttributeId, AttributeId) {
    (
        registry.id("MaxHealth").unwrap(),
        registry.id("Health").unwrap(),
        registry.id("Attack").unwrap(),
        registry.id("MoveSpeed").unwrap(),
    )
}

#[test]
fn registry_resolves_names_and_validates_references() {
    let registry = demo_registry();
    assert_eq!(registry.len(), 4);
    assert_eq!(
        registry.name(registry.id("Attack").unwrap()),
        Some("Attack")
    );
    assert!(registry.get_by_name("Attack").is_some());

    for built in [
        AttributeRegistry::builder()
            .stat("A", 1.0)
            .stat("A", 2.0)
            .build(),
        AttributeRegistry::builder()
            .attribute(AttributeBuilder::stat("A", 1.0).min(2.0))
            .build(),
        AttributeRegistry::builder()
            .attribute(AttributeBuilder::stat("A", 1.0).max(0.5))
            .build(),
        AttributeRegistry::builder().stat("A", f32::NAN).build(),
        AttributeRegistry::builder()
            .attribute(AttributeBuilder::resource("A", 1.0).max_attribute("Missing"))
            .build(),
        AttributeRegistry::builder()
            .attribute(AttributeBuilder::stat("A", 1.0).max_attribute("B"))
            .stat("B", 2.0)
            .build(),
        AttributeRegistry::builder()
            .stat("A", 1.0)
            .attribute(AttributeBuilder::resource("B", 1.0).max_attribute("A"))
            .attribute(AttributeBuilder::resource("C", 1.0).max_attribute("B"))
            .build(),
    ] {
        assert!(built.is_err());
    }
}

#[test]
fn modifiers_follow_fixed_pipeline_and_stable_override_order() {
    let registry = demo_registry();
    let (_, _, attack, _) = demo_ids(&registry);
    let defense = registry.id("Defense");
    assert!(defense.is_none());

    // Base 100, +20, +10%, x1.5 = (100 + 20) * 1.1 * 1.5 = 198.
    let mut set = AttributeSet::new(&registry);
    set.set_base(attack, 100.0).unwrap();
    set.apply_modifier(AttributeModifier::new(
        SourceToken(1),
        attack,
        ModifierOp::Add(20.0),
    ))
    .unwrap();
    set.apply_modifier(AttributeModifier::new(
        SourceToken(2),
        attack,
        ModifierOp::AddPercent(0.1),
    ))
    .unwrap();
    set.apply_modifier(AttributeModifier::new(
        SourceToken(3),
        attack,
        ModifierOp::Multiply(1.5),
    ))
    .unwrap();
    let changes = set.recalculate();
    assert_eq!(set.get(attack), 198.0);
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].previous, 10.0);
    assert_eq!(changes[0].current, 198.0);

    // Same-priority overrides resolve by higher source token, deterministically.
    set.apply_modifier(
        AttributeModifier::new(SourceToken(10), attack, ModifierOp::Override(50.0)).priority(5),
    )
    .unwrap();
    set.apply_modifier(
        AttributeModifier::new(SourceToken(11), attack, ModifierOp::Override(70.0)).priority(5),
    )
    .unwrap();
    set.apply_modifier(
        AttributeModifier::new(SourceToken(12), attack, ModifierOp::Override(90.0)).priority(4),
    )
    .unwrap();
    set.recalculate();
    assert_eq!(set.get(attack), 70.0);

    // Replacing the same source+attribute does not stack.
    set.apply_modifier(
        AttributeModifier::new(SourceToken(11), attack, ModifierOp::Override(80.0)).priority(5),
    )
    .unwrap();
    assert_eq!(set.modifiers_for(attack).count(), 6);
    set.recalculate();
    assert_eq!(set.get(attack), 80.0);

    // Removal is idempotent and restores the remaining contribution.
    assert!(set.remove_source(SourceToken(11)));
    assert!(!set.remove_source(SourceToken(11)));
    set.recalculate();
    assert_eq!(set.get(attack), 50.0);
}

#[test]
fn calculation_rejects_non_finite_inputs_and_saturates_overflow() {
    let registry = demo_registry();
    let (_, _, attack, _) = demo_ids(&registry);
    let mut set = AttributeSet::new(&registry);
    for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert!(set.set_base(attack, invalid).is_err());
        assert!(
            set.apply_modifier(AttributeModifier::new(
                SourceToken(1),
                attack,
                ModifierOp::Add(invalid)
            ))
            .is_err()
        );
    }
    set.set_base(attack, f32::MAX).unwrap();
    set.apply_modifier(AttributeModifier::new(
        SourceToken(1),
        attack,
        ModifierOp::Multiply(2.0),
    ))
    .unwrap();
    set.recalculate();
    assert!(set.get(attack).is_finite());
    assert_eq!(set.get(attack), f32::MAX);
}

#[test]
fn resources_consume_restore_and_clamp_when_max_attribute_changes() {
    let registry = demo_registry();
    let (max_health, health, attack, _) = demo_ids(&registry);
    let mut set = AttributeSet::new(&registry);
    assert_eq!(set.get(health), 100.0);

    set.consume(health, 30.0).unwrap();
    set.recalculate();
    assert_eq!(set.get(health), 70.0);

    set.restore(health, 50.0).unwrap();
    set.recalculate();
    assert_eq!(set.get(health), 100.0);

    // Lowering MaxHealth clamps Health and persists the clamped pool value.
    set.apply_modifier(AttributeModifier::new(
        SourceToken(1),
        max_health,
        ModifierOp::Add(-40.0),
    ))
    .unwrap();
    let changes = set.recalculate();
    assert_eq!(set.get(max_health), 60.0);
    assert_eq!(set.get(health), 60.0);
    assert_eq!(
        changes
            .iter()
            .find(|change| change.attribute == health)
            .map(|change| (change.previous, change.current)),
        Some((100.0, 60.0))
    );

    // Raising the cap again does not restore the lost pool.
    set.remove_source(SourceToken(1));
    set.recalculate();
    assert_eq!(set.get(max_health), 100.0);
    assert_eq!(set.get(health), 60.0);

    assert_eq!(
        set.consume(attack, 1.0),
        Err(AttributeError::NotResource(attack))
    );
    assert!(set.consume(health, -1.0).is_err());

    // Multiple mutations before one settlement merge into one change.
    set.restore(health, 5.0).unwrap();
    set.restore(health, 5.0).unwrap();
    let changes = set.recalculate();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].previous, 60.0);
    assert_eq!(changes[0].current, 70.0);
}

#[test]
fn bevy_plugin_settles_in_post_effects_and_emits_merged_change_messages() {
    let mut app = App::new();
    app.insert_resource(prototype().unwrap())
        .insert_resource(RuntimeSettings {
            fixed_timestep: Duration::from_millis(10),
            ..Default::default()
        })
        .add_plugins((ActorRuntimePlugin, AttributePlugin));
    let archetype = app
        .world()
        .resource::<ActorRuntime>()
        .archetype_id("player")
        .unwrap();
    let entity = spawn_actor(app.world_mut(), archetype).unwrap();
    let registry = app
        .world()
        .resource::<ActorRuntime>()
        .attribute_registry()
        .clone();
    let attack = registry.id("Attack").unwrap();
    let mut set = AttributeSet::new(&registry);
    let weapon = SourceToken(1);
    set.apply_modifier(AttributeModifier::new(
        weapon,
        attack,
        ModifierOp::Add(20.0),
    ))
    .unwrap();
    app.world_mut().entity_mut(entity).insert(set);

    app.world_mut().run_schedule(FixedUpdate);
    let messages = app
        .world()
        .resource::<Messages<AttributeChanged>>()
        .iter_current_update_messages()
        .copied()
        .collect::<Vec<_>>();
    assert_eq!(
        messages,
        vec![AttributeChanged {
            entity,
            attribute: attack,
            previous: 10.0,
            current: 30.0,
        }]
    );
}

#[test]
fn json_manifest_loads_attributes_and_tags_into_shared_runtime_resources() {
    let manifest =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/demo/manifest.json");
    let runtime =
        actor_runtime::load_actor_runtime(manifest, &actor_runtime::CallbackRegistry::demo())
            .unwrap();
    let attack = runtime.attribute_id("Attack").unwrap();
    assert_eq!(attack, runtime.attribute_registry().id("Attack").unwrap());
    assert_eq!(
        runtime
            .attribute_registry()
            .get_by_name("Health")
            .and_then(|def| def.max_attribute),
        runtime.attribute_id("MaxHealth")
    );
    assert_eq!(
        runtime
            .attribute_registry()
            .get_by_name("Health")
            .map(|def| def.kind),
        Some(AttributeKind::Resource)
    );

    let standalone =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/demo/attributes.json");
    let registry = load_attribute_registry(standalone).unwrap();
    assert_eq!(registry.len(), runtime.attribute_registry().len());
    assert_eq!(registry.id("MoveSpeed"), runtime.attribute_id("MoveSpeed"));

    let mut app = App::new();
    app.insert_resource(runtime)
        .add_plugins((ActorRuntimePlugin, AttributePlugin, TagPlugin));
    assert!(app.world().contains_resource::<AttributeRegistry>());
    #[cfg(feature = "tags")]
    assert!(app.world().contains_resource::<TagRegistry>());
    assert_eq!(
        app.world().resource::<AttributeRegistry>().id("Attack"),
        Some(attack)
    );
}
