//! `cargo run --release --features ability-gameplay --example parts_perf -- 10000 100 10`
//! Optional third argument: total live effects per gameplay actor, including cooldowns.
use actor_runtime::{prelude::*, prototype};
use bevy::prelude::*;
use std::time::{Duration, Instant};

#[cfg(feature = "ability-gameplay")]
#[path = "support/gameplay_runtime.rs"]
mod gameplay_runtime;

fn main() {
    let n = std::env::args()
        .nth(1)
        .map_or(10000, |s| s.parse::<usize>().unwrap());
    let samples = std::env::args()
        .nth(2)
        .map_or(30, |s| s.parse::<usize>().unwrap());
    assert!(n > 0 && samples > 0);
    bench(
        "core",
        n,
        samples,
        || {
            let mut a = App::new();
            a.insert_resource(prototype().unwrap())
                .add_plugins(ActorRuntimePlugin);
            a
        },
        "player",
        |_, _| {},
    );
    #[cfg(feature = "ability-gameplay")]
    let density = std::env::args()
        .nth(3)
        .map(|s| s.parse::<std::num::NonZeroUsize>().unwrap().get());
    #[cfg(feature = "ability-gameplay")]
    bench(
        &density.map_or_else(
            || "gameplay".to_owned(),
            |d| format!("gameplay effects_per_actor={d}"),
        ),
        n,
        samples,
        || {
            let mut a = App::new();
            a.insert_resource(gameplay_runtime::build_runtime())
                .insert_resource(RuntimeSettings {
                    fixed_timestep: Duration::from_millis(10),
                    ..Default::default()
                })
                .add_plugins((ActorRuntimePlugin, GameplayAbilityPlugin));
            a
        },
        "actor",
        |world, actors| {
            let mut producer = ActorProducer::new(
                world
                    .resource_mut::<ExtensionIdAllocator>()
                    .allocate_producer(),
            );
            for (i, &actor) in actors.iter().enumerate() {
                let rt = world.resource::<ActorRuntime>();
                let sets = (
                    AttributeSet::new(rt.attribute_registry()),
                    TagSet::new(rt.tag_registry()),
                );
                let ability = rt
                    .ability_id(["cooldown", "toggle", "channel", "long_cast"][i % 4])
                    .unwrap();
                let buff = rt.effect_registry().id("buff").unwrap();
                world.entity_mut(actor).insert(sets);
                if let Some(count) = density {
                    // Cooldown and toggle already create one effect each.
                    for _ in usize::from(i % 4 < 2)..count {
                        world.write_message(EffectRequest {
                            target: actor,
                            order: producer.next_order(),
                            command: EffectCommand::Apply {
                                effect: buff,
                                instigator: Some(actor),
                            },
                        });
                    }
                }
                world.write_message(GameplayAbilityRequest {
                    actor,
                    ability,
                    order: producer.next_order(),
                    target: None,
                    expires_tick: None,
                });
            }
            world.run_schedule(FixedUpdate);
            world.run_schedule(Last);
            for (i, &actor) in actors.iter().enumerate() {
                assert_eq!(
                    world
                        .get::<ActorInstance>(actor)
                        .unwrap()
                        .action()
                        .is_some(),
                    i % 4 != 0
                );
                assert_eq!(
                    world
                        .get::<ActiveEffects>(actor)
                        .map_or(0, ActiveEffects::len),
                    density.unwrap_or(usize::from(i % 4 < 2))
                );
            }
        },
    );
}

fn bench(
    name: &str,
    n: usize,
    samples: usize,
    setup: impl Fn() -> App,
    archetype: &str,
    populate: impl FnOnce(&mut World, &[Entity]),
) {
    let mut source = setup();
    let player = source
        .world()
        .resource::<ActorRuntime>()
        .archetype_id(archetype)
        .unwrap();
    let actors: Vec<_> = (0..n)
        .map(|_| spawn_actor(source.world_mut(), player).unwrap())
        .collect();
    populate(source.world_mut(), &actors);
    let sample = || {
        let mut dest = setup();
        dest.world_mut().spawn_empty();
        let ids: std::collections::HashMap<_, _> = actors
            .iter()
            .map(|&e| (e, dest.world_mut().spawn_empty().id()))
            .collect();
        let start = Instant::now();
        let saved = WorldParts::capture(source.world()).unwrap();
        let captured = Instant::now();
        let mapped = saved
            .try_map_entities(|e| ids.get(&e).copied().ok_or(e))
            .unwrap();
        let remapped = Instant::now();
        let plan = mapped.prepare(dest.world_mut()).unwrap();
        let prepared = Instant::now();
        let receipt = plan.apply();
        let applied = Instant::now();
        assert_eq!(receipt.actors, n);
        [
            captured - start,
            remapped - captured,
            prepared - remapped,
            applied - prepared,
            applied - start,
        ]
    };
    for _ in 0..3 {
        sample();
    }
    let rows: Vec<_> = (0..samples).map(|_| sample()).collect();
    println!("{name} actors={n} samples={samples} ms: stage p50 p95 p99 max");
    for (i, label) in ["capture", "map", "prepare", "apply", "total"]
        .iter()
        .enumerate()
    {
        let mut values: Vec<Duration> = rows.iter().map(|v| v[i]).collect();
        values.sort_unstable();
        let p = |q: usize| values[(q * samples).div_ceil(100) - 1].as_secs_f64() * 1000.;
        println!(
            "{label} {:.3} {:.3} {:.3} {:.3}",
            p(50),
            p(95),
            p(99),
            p(100)
        );
    }
}
