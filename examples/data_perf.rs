//! Stress benchmark for the gameplay data foundation: many entities carrying
//! both `AttributeSet` and `TagSet`, a 1,024-tag hierarchy, modifier
//! settlement, and multi-source tag grants/removals.
//!
//! Run with `cargo run --release --example data_perf -- [entities]`.
//! The default entity count is 10,000.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    env,
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
    time::Instant,
};

use actor_runtime::prelude::*;
use bevy::prelude::World;

struct CountingAllocator;

static LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);

// SAFETY: delegates to the system allocator and only updates atomic counters.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            LIVE_BYTES.fetch_add(layout.size(), Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE_BYTES.fetch_sub(layout.size(), Relaxed);
        unsafe { System.dealloc(ptr, layout) };
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            LIVE_BYTES.fetch_add(layout.size(), Relaxed);
        }
        ptr
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() {
            if new_size >= layout.size() {
                LIVE_BYTES.fetch_add(new_size - layout.size(), Relaxed);
            } else {
                LIVE_BYTES.fetch_sub(layout.size() - new_size, Relaxed);
            }
        }
        new_ptr
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn live_bytes() -> usize {
    LIVE_BYTES.load(Relaxed)
}

const DEFAULT_ENTITIES: usize = 10_000;
const TAG_COUNT: usize = 1_024;
const TAGS_PER_ENTITY: usize = 8;
const STATS: usize = 32;
const RESOURCES: usize = 8;

fn elapsed_ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1_000.0
}

fn main() {
    let entities: usize = env::args()
        .nth(1)
        .map(|arg| arg.parse().expect("entities must be a positive integer"))
        .unwrap_or(DEFAULT_ENTITIES);
    assert!(entities > 0);

    let mut attribute_builder = AttributeRegistry::builder();
    for index in 0..STATS {
        attribute_builder = attribute_builder.stat(format!("Stat{index:02}"), 100.0);
    }
    for index in 0..RESOURCES {
        attribute_builder = attribute_builder.attribute(
            AttributeBuilder::resource(format!("Pool{index:02}"), 100.0)
                .min(0.0)
                .max_attribute(format!("Stat{index:02}")),
        );
    }
    let attributes = attribute_builder.build().expect("valid attributes");

    let branches = 32usize;
    let mut tag_builder = TagRegistry::builder();
    for branch in 0..branches {
        tag_builder = tag_builder.tag(format!("Perf.B{branch:02}"));
    }
    let leaves = TAG_COUNT - branches - 1;
    for index in 0..leaves {
        tag_builder = tag_builder.tag(format!("Perf.B{:02}.T{index:03}", index % branches));
    }
    let tags = tag_builder.build().expect("valid tags");
    assert_eq!(tags.len(), TAG_COUNT);

    let leaf_ids: Vec<TagId> = tags
        .definitions()
        .iter()
        .map(|definition| definition.id)
        .filter(|&id| {
            tags.parent(id)
                .and_then(|parent| tags.parent(parent))
                .is_some()
        })
        .collect();
    assert!(leaf_ids.len() > TAGS_PER_ENTITY);

    // Isolate TagSet heap cost: two bitsets and two dense count arrays per
    // entity, with no source contributions attached yet.
    let before_sets = live_bytes();
    let tag_sets: Vec<TagSet> = (0..entities).map(|_| TagSet::new(&tags)).collect();
    let tag_set_bytes = live_bytes().saturating_sub(before_sets);
    drop(tag_sets);
    let per_entity_tag_set = tag_set_bytes as f64 / entities as f64;

    let mut world = World::new();
    let before_world = live_bytes();
    let start = Instant::now();
    let entity_ids: Vec<_> = (0..entities)
        .map(|_| {
            world
                .spawn((AttributeSet::new(&attributes), TagSet::new(&tags)))
                .id()
        })
        .collect();
    let spawn_ms = elapsed_ms(start);
    let world_heap_bytes = live_bytes().saturating_sub(before_world);

    let source = SourceToken(1);
    let start = Instant::now();
    for (entity_index, &entity) in entity_ids.iter().enumerate() {
        let mut set = world.get_mut::<TagSet>(entity).expect("spawned TagSet");
        for offset in 0..TAGS_PER_ENTITY {
            let leaf = leaf_ids[(entity_index * TAGS_PER_ENTITY + offset) % leaf_ids.len()];
            set.grant(source, leaf);
        }
    }
    let grant_ms = elapsed_ms(start);
    assert!(entity_ids.iter().all(|&entity| {
        let set = world.get::<TagSet>(entity).expect("spawned TagSet");
        set.sources().len() == 1 && set.sources()[0].tags.len() == TAGS_PER_ENTITY
    }));

    let start = Instant::now();
    for &entity in &entity_ids {
        let mut set = world.get_mut::<TagSet>(entity).expect("spawned TagSet");
        set.remove_source(source);
    }
    let remove_tags_ms = elapsed_ms(start);
    assert!(entity_ids.iter().all(|&entity| {
        world
            .get::<TagSet>(entity)
            .expect("TagSet")
            .sources()
            .is_empty()
    }));

    let stat = attributes.id("Stat00").expect("Stat00");
    let pool = attributes.id("Pool00").expect("Pool00");
    let start = Instant::now();
    for &entity in &entity_ids {
        let mut set = world
            .get_mut::<AttributeSet>(entity)
            .expect("spawned AttributeSet");
        set.apply_modifier(AttributeModifier::new(source, stat, ModifierOp::Add(20.0)))
            .expect("modifier");
        set.apply_modifier(AttributeModifier::new(
            SourceToken(2),
            stat,
            ModifierOp::AddPercent(0.1),
        ))
        .expect("modifier");
        set.consume(pool, 25.0).expect("consume");
    }
    let mutate_attributes_ms = elapsed_ms(start);

    let start = Instant::now();
    let mut changes = 0usize;
    for &entity in &entity_ids {
        let mut set = world
            .get_mut::<AttributeSet>(entity)
            .expect("spawned AttributeSet");
        changes += set.recalculate().len();
        assert_eq!(set.get(stat), 132.0);
        assert_eq!(set.get(pool), 75.0);
    }
    let settle_ms = elapsed_ms(start);
    assert_eq!(changes, entities * 2);

    let start = Instant::now();
    for &entity in &entity_ids {
        let mut set = world
            .get_mut::<AttributeSet>(entity)
            .expect("spawned AttributeSet");
        set.remove_source(source);
        set.remove_source(SourceToken(2));
        set.recalculate();
    }
    let remove_modifiers_ms = elapsed_ms(start);

    println!(
        "entities={entities},tag_registry_tags={},attribute_registry_attributes={},tags_per_entity={TAGS_PER_ENTITY}",
        tags.len(),
        attributes.len()
    );
    println!(
        "tag_set_heap_bytes={tag_set_bytes},tag_set_bytes_per_entity={per_entity_tag_set:.1},world_heap_bytes={world_heap_bytes}"
    );
    println!(
        "spawn_ms={spawn_ms:.3},grant_tags_ms={grant_ms:.3},remove_tags_ms={remove_tags_ms:.3},mutate_attributes_ms={mutate_attributes_ms:.3},settle_ms={settle_ms:.3},remove_modifiers_ms={remove_modifiers_ms:.3}"
    );
    println!(
        "dirty_after_benchmark={}",
        world
            .iter_entities()
            .filter(|entity| entity
                .get::<AttributeSet>()
                .is_some_and(AttributeSet::is_dirty))
            .count()
    );
}
