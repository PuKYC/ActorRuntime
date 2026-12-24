#![cfg(feature = "tags")]

use actor_runtime::prelude::*;
use bevy::prelude::*;

fn registry() -> TagRegistry {
    TagRegistry::builder()
        .tag("State.Frozen")
        .tag("State.Stunned")
        .tag("State.Dead")
        .tag("Damage.Magic.Fire")
        .tag("Damage.Magic.Ice")
        .tag("Faction.Enemy")
        .build()
        .unwrap()
}

#[test]
fn restoring_tags_preserves_order_and_rejects_invalid_contributions() {
    let registry = registry();
    let fire = registry.id("Damage.Magic.Fire").unwrap();
    let ice = registry.id("Damage.Magic.Ice").unwrap();
    let mut parts = TagParts::new();
    parts
        .contributions
        .push(TagContributionParts::new(SourceToken(9), [ice, fire]));
    parts
        .contributions
        .push(TagContributionParts::new(SourceToken(2), [fire]));
    let set = TagSet::from_parts(&registry, parts.clone()).unwrap();
    assert_eq!(set.into_parts(), parts);
    for invalid in [
        TagContributionParts::new(SourceToken(2), [ice]),
        TagContributionParts::new(SourceToken(3), []),
        TagContributionParts::new(SourceToken(3), [ice, fire, ice]),
        TagContributionParts::new(SourceToken(3), [TagId::from_raw(u32::MAX)]),
    ] {
        let mut bad = parts.clone();
        bad.contributions.push(invalid);
        assert!(TagSet::from_parts(&registry, bad).is_err());
    }
}

#[test]
fn builder_auto_registers_parents_and_validates_hierarchy() {
    let registry = registry();
    for name in [
        "State",
        "Damage",
        "Damage.Magic",
        "Damage.Magic.Fire",
        "Faction",
    ] {
        assert!(registry.id(name).is_some(), "missing auto parent {name}");
    }
    let fire = registry.id("Damage.Magic.Fire").unwrap();
    let magic = registry.id("Damage.Magic").unwrap();
    let damage = registry.id("Damage").unwrap();
    assert_eq!(registry.parent(fire), Some(magic));
    assert_eq!(registry.parent(magic), Some(damage));
    assert_eq!(registry.parent(damage), None);
    assert!(registry.has_ancestor(fire, magic));
    assert!(registry.has_ancestor(fire, damage));
    assert_eq!(registry.ancestors(fire), &[magic, damage]);

    assert!(TagRegistry::builder().tag("A..B").build().is_err());
    assert!(
        TagRegistry::builder()
            .tag("State")
            .tag("State")
            .build()
            .is_err()
    );
    assert!(
        TagRegistry::builder()
            .tag_with_parent("Child", "Missing")
            .build()
            .is_err()
    );
    let explicit = TagRegistry::builder()
        .tag_with_parent("Creature.Undead", "Faction.Enemy")
        .tag("Faction.Enemy")
        .build()
        .unwrap();
    assert_eq!(
        explicit.parent(explicit.id("Creature.Undead").unwrap()),
        explicit.id("Faction.Enemy")
    );
}

#[test]
fn inheritance_and_exact_queries() {
    let registry = registry();
    let mut set = TagSet::new(&registry);
    let fire = registry.id("Damage.Magic.Fire").unwrap();
    let magic = registry.id("Damage.Magic").unwrap();
    let ice = registry.id("Damage.Magic.Ice").unwrap();
    let damage = registry.id("Damage").unwrap();
    let source = SourceToken(1);

    assert!(set.grant(source, fire));
    assert!(!set.grant(source, fire));
    assert!(set.has(fire));
    assert!(set.has(magic));
    assert!(set.has(damage));
    assert!(set.has_exact(fire));
    assert!(!set.has_exact(magic));
    assert!(!set.has(ice));

    let any = TagQuery::new().with(ice).with(damage);
    let all = TagQuery::new().with(magic).with(fire);
    let other = TagQuery::new().with(ice);
    assert!(set.has_any(&any));
    assert!(set.has_all(&all));
    assert!(set.has_none(&other));
    assert!(!set.has_any(&other));
    assert!(set.has_all(&TagQuery::new()));
    assert!(set.has_none(&TagQuery::new()));
    assert!(!set.has_any(&TagQuery::new()));

    let named = TagQuery::from_tags(&registry, ["Damage.Magic.Fire"]).unwrap();
    assert!(set.has_any(&named));
    assert!(TagQuery::from_tags(&registry, ["Missing"]).is_err());
}

#[test]
fn overlapping_sources_keep_tags_until_last_source_is_removed() {
    let registry = registry();
    let mut set = TagSet::new(&registry);
    let frozen = registry.id("State.Frozen").unwrap();
    let state = registry.id("State").unwrap();
    let a = SourceToken(1);
    let b = SourceToken(2);

    set.grant(a, frozen);
    set.grant(b, frozen);
    assert_eq!(set.sources().len(), 2);
    assert!(set.has_exact(frozen));
    assert!(set.has(state));

    assert!(set.remove_source(a));
    assert!(!set.remove_source(a));
    assert!(set.has_exact(frozen));
    assert!(set.has(state));

    assert!(set.remove_source(b));
    assert!(!set.has_exact(frozen));
    assert!(!set.has(frozen));
    assert!(!set.has(state));

    // Removing one tag keeps the source's other tags.
    set.grant(a, frozen);
    let stunned = registry.id("State.Stunned").unwrap();
    set.grant(a, stunned);
    assert!(set.remove_tag(a, frozen));
    assert!(!set.has(frozen));
    assert!(set.has_exact(stunned));
    assert_eq!(set.sources().len(), 1);
}

#[test]
fn tag_contributions_inline_up_to_two_tags() {
    let registry = registry();
    let mut set = TagSet::new(&registry);
    let source = SourceToken(1);
    let magic = registry.id("Damage.Magic").unwrap();
    let fire = registry.id("Damage.Magic.Fire").unwrap();
    let ice = registry.id("Damage.Magic.Ice").unwrap();

    set.grant(source, magic);
    assert!(!set.sources()[0].tags.spilled());
    set.grant(source, fire);
    assert!(!set.sources()[0].tags.spilled());
    assert_eq!(set.sources()[0].tags.as_slice(), &[magic, fire]);
    set.grant(source, ice);
    assert!(set.sources()[0].tags.spilled());
    assert_eq!(set.sources()[0].tags.as_slice(), &[magic, fire, ice]);
}

#[test]
#[cfg(feature = "assets-json")]
fn json_loader_matches_builder() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/demo/tags.json");
    let from_json = load_tag_registry(path).unwrap();
    let from_rust = registry();
    assert_eq!(from_json.len(), from_rust.len());
    for def in from_rust.definitions() {
        let name = from_rust
            .definitions()
            .iter()
            .position(|candidate| candidate.id == def.id)
            .and_then(|_| from_json.definitions().iter().find(|d| d.id == def.id));
        assert!(name.is_some());
        assert_eq!(from_json.get(def.id).map(|d| d.parent), Some(def.parent));
    }
}

#[test]
fn tag_set_is_a_bevy_component() {
    let registry = registry();
    let mut app = App::new();
    let entity = app.world_mut().spawn(TagSet::new(&registry)).id();
    assert!(app.world().get::<TagSet>(entity).is_some());
}

#[test]
fn randomized_tag_operations_match_reference_model() {
    let registry = registry();
    let mut set = TagSet::new(&registry);
    let mut model: std::collections::BTreeMap<SourceToken, Vec<TagId>> =
        std::collections::BTreeMap::new();
    let mut seed = 0x1234_5678_9abc_def1_u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let tag_count = registry.len() as u64;
    for _ in 0..1000 {
        let source = SourceToken(next() % 8);
        let tag = registry.definitions()[(next() % tag_count) as usize].id;
        match next() % 5 {
            0 | 1 => {
                let added = set.grant(source, tag);
                let tags = model.entry(source).or_default();
                let expected = !tags.contains(&tag);
                if expected {
                    tags.push(tag);
                }
                assert_eq!(added, expected);
            }
            2 => {
                let removed = set.remove_source(source);
                let expected = model.remove(&source).is_some();
                assert_eq!(removed, expected);
            }
            3 => {
                let removed = set.remove_tag(source, tag);
                let expected = model.get_mut(&source).is_some_and(|tags| {
                    tags.iter()
                        .position(|&candidate| candidate == tag)
                        .is_some_and(|position| {
                            tags.remove(position);
                            true
                        })
                });
                if model.get(&source).is_some_and(Vec::is_empty) {
                    model.remove(&source);
                }
                assert_eq!(removed, expected);
            }
            _ => {}
        }
        for definition in registry.definitions() {
            let id = definition.id;
            let direct = model.values().any(|tags| tags.contains(&id));
            let inherited = model
                .values()
                .flatten()
                .any(|&explicit| explicit == id || registry.has_ancestor(explicit, id));
            assert_eq!(set.has_exact(id), direct, "exact {id:?}");
            assert_eq!(set.has(id), direct || inherited, "has {id:?}");
            let query = TagQuery::new().with(id);
            assert_eq!(set.has_any(&query), direct || inherited, "any {id:?}");
            assert_eq!(set.has_all(&query), direct || inherited, "all {id:?}");
            assert_eq!(set.has_none(&query), !(direct || inherited), "none {id:?}");
        }
    }
}
