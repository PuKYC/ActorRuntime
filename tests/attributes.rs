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
fn restored_dirty_values_respect_settled_bounds_and_keep_pending_inputs() {
    let registry = demo_registry();
    let (cap, health, _, _) = demo_ids(&registry);
    let mut set = AttributeSet::new(&registry);
    set.set_base(cap, 40.0).unwrap();
    set.restore(health, 50.0).unwrap();
    let mut parts = set.to_parts();
    for (id, invalid) in [(cap, 0.0), (health, 101.0), (health, -1.0)] {
        let mut bad = parts.clone();
        bad.values[id.index()].current = Some(invalid);
        assert!(AttributeSet::from_parts(&registry, bad).is_err());
    }
    let mut incomplete = parts.clone();
    incomplete.dirty = vec![cap];
    assert!(AttributeSet::from_parts(&registry, incomplete).is_err());

    parts.values.reverse();
    let mut restored = AttributeSet::from_parts(&registry, parts).unwrap();
    assert_eq!(restored.to_parts(), set.to_parts());
    assert_eq!(restored.recalculate(), set.recalculate());
}

#[test]
fn restore_derives_omitted_values_and_rejects_duplicate_modifier_keys() {
    let registry = demo_registry();
    let (cap, _, attack, _) = demo_ids(&registry);
    let mut parts = AttributeSet::new(&registry).into_parts();
    for value in &mut parts.values {
        value.current = None;
    }
    let modifier = AttributeModifierParts::new(SourceToken(7), attack, ModifierOp::Add(4.0));
    parts.modifiers.push(modifier);
    parts.modifiers.push(AttributeModifierParts::new(
        SourceToken(7),
        cap,
        ModifierOp::Add(1.0),
    ));
    let set = AttributeSet::from_parts(&registry, parts.clone()).unwrap();
    assert_eq!(set.get(attack), 14.0);
    assert_eq!(set.get(cap), 101.0);
    assert!(!set.is_dirty());
    parts.modifiers.push(modifier.priority(2));
    assert!(AttributeSet::from_parts(&registry, parts).is_err());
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
#[cfg(feature = "assets-json")]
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
        .add_plugins((ActorRuntimePlugin, AttributePlugin));
    #[cfg(feature = "tags")]
    app.add_plugins(TagPlugin);
    assert!(app.world().contains_resource::<AttributeRegistry>());
    #[cfg(feature = "tags")]
    assert!(app.world().contains_resource::<TagRegistry>());
    assert_eq!(
        app.world().resource::<AttributeRegistry>().id("Attack"),
        Some(attack)
    );
}

#[test]
fn resource_modifiers_are_rejected_and_pool_clamping_is_idempotent() {
    let registry = demo_registry();
    let (max_health, health, _, _) = demo_ids(&registry);
    let mut set = AttributeSet::new(&registry);

    // Resources are pools: modifiers target Stats instead (for example
    // MaxHealth) and must not silently corrupt the pool's base.
    for operation in [
        ModifierOp::Multiply(2.0),
        ModifierOp::AddPercent(0.5),
        ModifierOp::Override(100.0),
        ModifierOp::Add(10.0),
    ] {
        assert_eq!(
            set.apply_modifier(AttributeModifier::new(SourceToken(1), health, operation)),
            Err(AttributeError::NotStat(health))
        );
    }
    assert!(set.modifiers_for(health).next().is_none());
    assert!(set.recalculate().is_empty());

    // Lower MaxHealth, settle once, then force repeated settlements. Health
    // and its stored base must not drift.
    set.apply_modifier(AttributeModifier::new(
        SourceToken(2),
        max_health,
        ModifierOp::Add(-40.0),
    ))
    .unwrap();
    let first = set.recalculate();
    assert_eq!(set.get(health), 60.0);
    assert_eq!(set.base(health), 60.0);
    assert!(first.iter().any(|change| change.attribute == health));
    assert!(set.recalculate().is_empty());
    assert_eq!(set.get(health), 60.0);

    // Re-marking the same value is a no-op for notifications and values.
    set.set_base(health, 60.0).unwrap();
    assert!(set.recalculate().is_empty());
    assert_eq!(set.get(health), 60.0);
    assert_eq!(set.base(health), 60.0);

    // Setting the pool above its current cap clamps both base and current.
    set.set_base(health, 999.0).unwrap();
    let changes = set.recalculate();
    assert_eq!(set.get(health), 60.0);
    assert_eq!(set.base(health), 60.0);
    assert!(changes.is_empty());

    // Raising the cap again does not heal the already-clamped pool.
    set.remove_source(SourceToken(2));
    set.recalculate();
    assert_eq!(set.get(max_health), 100.0);
    assert_eq!(set.get(health), 60.0);
    assert_eq!(set.base(health), 60.0);
    assert!(set.recalculate().is_empty());
}

#[test]
fn stat_settlement_is_idempotent_and_repeated_source_operations_are_clean() {
    let registry = demo_registry();
    let (_, _, attack, _) = demo_ids(&registry);
    let mut set = AttributeSet::new(&registry);
    let source = SourceToken(7);
    for _ in 0..8 {
        set.apply_modifier(AttributeModifier::new(
            source,
            attack,
            ModifierOp::AddPercent(0.5),
        ))
        .unwrap();
        set.recalculate();
        assert_eq!(set.get(attack), 15.0);
        assert_eq!(set.modifiers_for(attack).count(), 1);
        assert!(set.remove_source(source));
        assert!(!set.remove_source(source));
        set.recalculate();
        assert_eq!(set.get(attack), 10.0);
    }
}

#[test]
fn randomized_attribute_operations_match_reference_model() {
    let registry = demo_registry();
    let (max_health, health, attack, move_speed) = demo_ids(&registry);
    let mut set = AttributeSet::new(&registry);
    let mut model = Model::new(&registry);
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let attrs = [max_health, health, attack, move_speed];
    let stats = [max_health, attack, move_speed];
    for _ in 0..400 {
        let source = SourceToken(next() % 6 + 1);
        match next() % 7 {
            0 => {
                let attr = attrs[(next() % attrs.len() as u64) as usize];
                let value = ((next() % 200) as f32) - 20.0;
                model.set_base(attr, value);
                set.set_base(attr, value).unwrap();
            }
            1 => {
                let attr = stats[(next() % stats.len() as u64) as usize];
                let op = match next() % 4 {
                    0 => ModifierOp::Add(((next() % 40) as f32) - 10.0),
                    1 => ModifierOp::AddPercent(((next() % 100) as f32 - 30.0) / 100.0),
                    2 => ModifierOp::Multiply(((next() % 20) as f32) / 10.0),
                    _ => ModifierOp::Override(((next() % 150) as f32) - 10.0),
                };
                let priority = ((next() % 5) as i16) - 2;
                let modifier = AttributeModifier::new(source, attr, op).priority(priority);
                model.apply_modifier(modifier);
                set.apply_modifier(modifier).unwrap();
            }
            2 if model.remove_source(source) != set.remove_source(source) => {
                panic!("remove_source disagreed");
            }
            2 => {}
            3 => {
                let amount = (next() % 30) as f32;
                model.consume(health, amount);
                set.consume(health, amount).unwrap();
            }
            4 => {
                let amount = (next() % 30) as f32;
                model.restore(health, amount);
                set.restore(health, amount).unwrap();
            }
            5 => {
                let attr = stats[(next() % stats.len() as u64) as usize];
                let _ = model.remove_modifier(source, attr);
                set.remove_modifier(source, attr);
            }
            _ => {}
        }
        model.settle();
        set.recalculate();
        for attr in attrs {
            let got = set.get(attr);
            let want = model.current(attr);
            assert!(
                (got - want).abs() <= 1e-3_f32.max(want.abs() * 1e-5),
                "attribute {attr:?}: got {got}, want {want}"
            );
        }
    }
}

struct ModelAttribute {
    base: f32,
    current: f32,
}

struct Model {
    defs: std::collections::BTreeMap<AttributeId, AttributeDefinition>,
    values: std::collections::BTreeMap<AttributeId, ModelAttribute>,
    modifiers: Vec<AttributeModifier>,
}

impl Model {
    fn new(registry: &AttributeRegistry) -> Self {
        Self {
            defs: registry
                .definitions()
                .iter()
                .map(|definition| (definition.id, *definition))
                .collect(),
            values: registry
                .definitions()
                .iter()
                .map(|definition| {
                    (
                        definition.id,
                        ModelAttribute {
                            base: definition.default_value,
                            current: definition.default_value,
                        },
                    )
                })
                .collect(),
            modifiers: Vec::new(),
        }
    }

    fn current(&self, attr: AttributeId) -> f32 {
        self.values[&attr].current
    }

    fn set_base(&mut self, attr: AttributeId, value: f32) {
        self.values.get_mut(&attr).unwrap().base = value;
    }

    fn apply_modifier(&mut self, modifier: AttributeModifier) {
        self.modifiers.retain(|candidate| {
            !(candidate.source == modifier.source && candidate.attribute == modifier.attribute)
        });
        self.modifiers.push(modifier);
    }

    fn remove_source(&mut self, source: SourceToken) -> bool {
        let before = self.modifiers.len();
        self.modifiers.retain(|modifier| modifier.source != source);
        self.modifiers.len() != before
    }

    fn remove_modifier(&mut self, source: SourceToken, attr: AttributeId) -> bool {
        let before = self.modifiers.len();
        self.modifiers
            .retain(|modifier| !(modifier.source == source && modifier.attribute == attr));
        self.modifiers.len() != before
    }

    fn consume(&mut self, attr: AttributeId, amount: f32) {
        self.values.get_mut(&attr).unwrap().base -= amount;
    }

    fn restore(&mut self, attr: AttributeId, amount: f32) {
        self.values.get_mut(&attr).unwrap().base += amount;
    }

    fn settle(&mut self) {
        // Settle stats first, then resources (their dynamic cap may change).
        for (attr, definition) in &self.defs {
            if definition.kind == AttributeKind::Stat {
                let base = self.values[attr].base;
                let mut applicable: Vec<&AttributeModifier> = self
                    .modifiers
                    .iter()
                    .filter(|modifier| modifier.attribute == *attr)
                    .collect();
                applicable.sort_by_key(|modifier| (modifier.priority, modifier.source));
                let mut add = 0.0_f64;
                let mut pct = 0.0_f64;
                let mut mul = 1.0_f64;
                let mut over = None;
                for modifier in applicable {
                    match modifier.operation {
                        ModifierOp::Add(v) => add += f64::from(v),
                        ModifierOp::AddPercent(v) => pct += f64::from(v),
                        ModifierOp::Multiply(v) => mul *= f64::from(v),
                        ModifierOp::Override(v) => over = Some(f64::from(v)),
                    }
                }
                let value =
                    over.unwrap_or_else(|| (f64::from(base) + add) * (1.0 + pct) * mul) as f32;
                let value = definition.min.map_or(value, |min| value.max(min));
                let value = definition.max.map_or(value, |max| value.min(max));
                self.values.get_mut(attr).unwrap().current = value;
            }
        }
        for (attr, definition) in &self.defs {
            if definition.kind == AttributeKind::Resource {
                let max = definition
                    .max_attribute
                    .map(|max_attr| self.values[&max_attr].current);
                let mut value = self.values[attr].base;
                if let Some(min) = definition.min {
                    value = value.max(min);
                }
                if let Some(max) = definition.max {
                    value = value.min(max);
                }
                if let Some(max) = max {
                    value = value.min(max);
                }
                let entry = self.values.get_mut(attr).unwrap();
                entry.base = value;
                entry.current = value;
            }
        }
    }
}

#[test]
fn settlement_visits_only_dirty_attributes_and_supports_clean_fast_path() {
    let registry = demo_registry();
    let (max_health, health, _, move_speed) = demo_ids(&registry);
    let mut set = AttributeSet::new(&registry);
    assert!(!set.is_dirty());
    assert!(set.recalculate().is_empty());

    set.set_base(move_speed, 7.0).unwrap();
    assert_eq!(
        set.dirty().ones().collect::<Vec<_>>(),
        vec![move_speed.index()]
    );
    let changes = set.recalculate();
    assert_eq!(
        changes,
        vec![AttributeChange {
            attribute: move_speed,
            previous: 5.0,
            current: 7.0,
        }]
    );
    assert!(!set.is_dirty());
    assert!(set.recalculate().is_empty());

    // A dirty cap settles first and its resource dependency is handled in the
    // same call without leaving the dependent dirty.
    set.apply_modifier(AttributeModifier::new(
        SourceToken(9),
        max_health,
        ModifierOp::Add(-50.0),
    ))
    .unwrap();
    assert_eq!(
        set.dirty().ones().collect::<Vec<_>>(),
        vec![max_health.index(), health.index()]
    );
    let changes = set.recalculate();
    assert_eq!(
        changes,
        vec![
            AttributeChange {
                attribute: max_health,
                previous: 100.0,
                current: 50.0,
            },
            AttributeChange {
                attribute: health,
                previous: 100.0,
                current: 50.0,
            },
        ]
    );
    assert!(!set.is_dirty());
}

#[test]
fn same_tick_resource_operations_are_batched_and_clamped_once() {
    let registry = demo_registry();
    let (_, health, _, _) = demo_ids(&registry);
    let mut set = AttributeSet::new(&registry);

    // Heal over the cap, then take damage before settlement: pending base is
    // 100 + 50 - 30 = 120 and settles to 100. Overflow healing is not
    // converted into a shield until clamping runs at settlement.
    set.restore(health, 50.0).unwrap();
    set.consume(health, 30.0).unwrap();
    assert_eq!(set.base(health), 120.0);
    assert_eq!(set.get(health), 100.0);
    set.recalculate();
    assert_eq!(set.get(health), 100.0);
    assert_eq!(set.base(health), 100.0);

    // Net-negative pending pools clamp once at settlement rather than after
    // each individual mutation.
    set.set_base(health, 10.0).unwrap();
    set.recalculate();
    set.consume(health, 100.0).unwrap();
    set.restore(health, 50.0).unwrap();
    assert_eq!(set.base(health), -40.0);
    set.recalculate();
    assert_eq!(set.get(health), 0.0);
    assert_eq!(set.base(health), 0.0);
}

#[test]
fn try_consume_is_atomic_and_checks_pending_clamped_pool() {
    let registry = demo_registry();
    let (_, health, attack, _) = demo_ids(&registry);
    let mut set = AttributeSet::new(&registry);

    set.try_consume(health, 30.0).unwrap();
    assert_eq!(set.base(health), 70.0);
    assert_eq!(set.get(health), 100.0);
    set.recalculate();
    assert_eq!(set.get(health), 70.0);

    // Insufficient amounts leave the pending base and dirty state untouched.
    assert_eq!(
        set.try_consume(health, 80.0),
        Err(AttributeError::InsufficientResource(health))
    );
    assert_eq!(set.base(health), 70.0);
    assert!(!set.is_dirty());

    assert_eq!(
        set.try_consume(attack, 1.0),
        Err(AttributeError::NotResource(attack))
    );
    assert_eq!(
        set.try_consume(health, -1.0),
        Err(AttributeError::InvalidAmount)
    );
    assert_eq!(
        set.try_consume(health, f32::NAN),
        Err(AttributeError::InvalidAmount)
    );

    set.try_consume(health, 70.0).unwrap();
    set.recalculate();
    assert_eq!(set.get(health), 0.0);
    assert_eq!(
        set.try_consume(health, 1.0),
        Err(AttributeError::InsufficientResource(health))
    );

    // Pending overflow is clamped before affordability is judged, so 100
    // available can pay 100 but not 120.
    set.restore(health, 150.0).unwrap();
    assert_eq!(set.base(health), 150.0);
    assert_eq!(
        set.try_consume(health, 120.0),
        Err(AttributeError::InsufficientResource(health))
    );
    assert_eq!(set.base(health), 150.0);
    set.try_consume(health, 100.0).unwrap();
    set.recalculate();
    assert_eq!(set.get(health), 0.0);

    // The lower bound is reserved: a resource with min 5 can only spend its
    // headroom above 5.
    let registry = AttributeRegistry::builder()
        .stat("MaxEnergy", 10.0)
        .attribute(
            AttributeBuilder::resource("Energy", 10.0)
                .min(5.0)
                .max_attribute("MaxEnergy"),
        )
        .build()
        .unwrap();
    let energy = registry.id("Energy").unwrap();
    let mut set = AttributeSet::new(&registry);
    assert_eq!(
        set.try_consume(energy, 6.0),
        Err(AttributeError::InsufficientResource(energy))
    );
    set.try_consume(energy, 5.0).unwrap();
    set.recalculate();
    assert_eq!(set.get(energy), 5.0);
    assert_eq!(
        set.try_consume(energy, 0.5),
        Err(AttributeError::InsufficientResource(energy))
    );
}

#[test]
fn try_consume_uses_settled_cap_before_same_tick_cap_change() {
    let registry = demo_registry();
    let (max_health, health, _, _) = demo_ids(&registry);
    let mut set = AttributeSet::new(&registry);

    // A pending cap debuff is not visible to try_consume until settlement;
    // pending overflow is clamped against the old settled cap of 100 first,
    // so 80 can be paid from the 100 available and settlement then clamps the
    // remaining 20 under the new cap of 50.
    set.restore(health, 50.0).unwrap();
    set.apply_modifier(AttributeModifier::new(
        SourceToken(1),
        max_health,
        ModifierOp::Add(-50.0),
    ))
    .unwrap();
    assert_eq!(set.base(health), 150.0);
    set.try_consume(health, 80.0).unwrap();
    assert_eq!(set.base(health), 20.0);
    let changes = set.recalculate();
    assert_eq!(
        changes,
        vec![
            AttributeChange {
                attribute: max_health,
                previous: 100.0,
                current: 50.0,
            },
            AttributeChange {
                attribute: health,
                previous: 100.0,
                current: 20.0,
            },
        ]
    );
    assert_eq!(set.get(max_health), 50.0);
    assert_eq!(set.get(health), 20.0);
    assert_eq!(set.base(health), 20.0);

    // After settling the new cap, affordability is checked atomically against
    // it and a failed attempt leaves the pool untouched.
    assert_eq!(
        set.try_consume(health, 21.0),
        Err(AttributeError::InsufficientResource(health))
    );
    assert_eq!(set.base(health), 20.0);
    assert_eq!(set.get(health), 20.0);
    assert!(!set.is_dirty());
    set.try_consume(health, 20.0).unwrap();
    set.recalculate();
    assert_eq!(set.get(health), 0.0);
}

#[test]
fn settlement_visits_stats_before_resources_even_when_resource_id_comes_first() {
    let registry = AttributeRegistry::builder()
        .attribute(
            AttributeBuilder::resource("Pool", 10.0)
                .min(0.0)
                .max_attribute("Cap"),
        )
        .stat("Cap", 10.0)
        .build()
        .unwrap();
    let pool = registry.id("Pool").unwrap();
    let cap = registry.id("Cap").unwrap();
    let mut set = AttributeSet::new(&registry);

    set.set_base(pool, 15.0).unwrap();
    set.apply_modifier(AttributeModifier::new(
        SourceToken(1),
        cap,
        ModifierOp::Add(-5.0),
    ))
    .unwrap();
    // Bit order has Pool (0) before Cap (1), but the stat settles first so the
    // resource is clamped against the new cap in one pass.
    assert_eq!(
        set.dirty().ones().collect::<Vec<_>>(),
        vec![pool.index(), cap.index()]
    );
    let changes = set.recalculate();
    assert_eq!(
        changes,
        vec![
            AttributeChange {
                attribute: cap,
                previous: 10.0,
                current: 5.0,
            },
            AttributeChange {
                attribute: pool,
                previous: 10.0,
                current: 5.0,
            },
        ]
    );
    assert_eq!(set.base(pool), 5.0);
    assert!(!set.is_dirty());
}

#[test]
fn one_source_can_modify_multiple_attributes_but_one_modifier_per_attribute() {
    let registry = demo_registry();
    let (_, _, attack, move_speed) = demo_ids(&registry);
    let mut set = AttributeSet::new(&registry);
    let source = SourceToken(5);

    set.apply_modifier(AttributeModifier::new(source, attack, ModifierOp::Add(5.0)))
        .unwrap();
    set.apply_modifier(AttributeModifier::new(
        source,
        move_speed,
        ModifierOp::Add(2.0),
    ))
    .unwrap();
    // Same (source, attribute) replaces instead of stacking.
    set.apply_modifier(AttributeModifier::new(source, attack, ModifierOp::Add(8.0)))
        .unwrap();
    assert_eq!(set.modifiers_for(attack).count(), 1);
    assert_eq!(set.modifiers_for(move_speed).count(), 1);
    set.recalculate();
    assert_eq!(set.get(attack), 18.0);
    assert_eq!(set.get(move_speed), 7.0);

    // Removing the source withdraws every attribute contribution at once.
    assert!(set.remove_source(source));
    set.recalculate();
    assert_eq!(set.get(attack), 10.0);
    assert_eq!(set.get(move_speed), 5.0);
}

#[test]
fn try_consume_batch_is_atomic_and_sums_duplicate_attributes() {
    let registry = AttributeRegistry::builder()
        .attribute(AttributeBuilder::resource("Mana", 100.0).min(0.0))
        .attribute(AttributeBuilder::resource("Health", 50.0).min(0.0))
        .attribute(AttributeBuilder::stat("Attack", 10.0).min(0.0))
        .build()
        .unwrap();
    let mana = registry.id("Mana").unwrap();
    let health = registry.id("Health").unwrap();
    let attack = registry.id("Attack").unwrap();
    let mut set = AttributeSet::new(&registry);

    set.try_consume_batch(&[(mana, 30.0), (health, 20.0)])
        .unwrap();
    assert_eq!(set.base(mana), 70.0);
    assert_eq!(set.base(health), 30.0);
    set.recalculate();
    assert_eq!(set.get(mana), 70.0);
    assert_eq!(set.get(health), 30.0);
    assert!(!set.is_dirty());

    // One insufficient entry rejects the entire batch without partial writes.
    assert_eq!(
        set.try_consume_batch(&[(mana, 10.0), (health, 40.0)]),
        Err(AttributeError::InsufficientResource(health))
    );
    assert_eq!(set.base(mana), 70.0);
    assert_eq!(set.base(health), 30.0);
    assert!(!set.is_dirty());

    // Repeated attributes are summed before affordability is checked.
    assert_eq!(
        set.try_consume_batch(&[(mana, 40.0), (mana, 40.0)]),
        Err(AttributeError::InsufficientResource(mana))
    );
    assert_eq!(set.base(mana), 70.0);
    assert!(!set.is_dirty());

    set.try_consume_batch(&[(mana, 20.0), (mana, 30.0), (health, 10.0)])
        .unwrap();
    assert_eq!(set.base(mana), 20.0);
    assert_eq!(set.base(health), 20.0);
    set.recalculate();
    assert_eq!(set.get(mana), 20.0);
    assert_eq!(set.get(health), 20.0);

    // Validation errors are atomic as well.
    assert_eq!(
        set.try_consume_batch(&[(mana, 1.0), (attack, 1.0)]),
        Err(AttributeError::NotResource(attack))
    );
    assert_eq!(
        set.try_consume_batch(&[(mana, 1.0), (health, -1.0)]),
        Err(AttributeError::InvalidAmount)
    );
    assert_eq!(set.base(mana), 20.0);
    assert_eq!(set.base(health), 20.0);
    assert!(!set.is_dirty());
}
