#![cfg(feature = "ability-gameplay")]

#[path = "../examples/support/gameplay_runtime.rs"]
mod gameplay_runtime;

use actor_runtime::prelude::*;
use bevy::prelude::*;
use std::{collections::HashMap, time::Duration};

const SEED: u64 = 0x5eed_2601_f00d_cafe;

struct Simulation {
    app: App,
    actors: Vec<Entity>,
    ids: HashMap<Entity, usize>,
}

impl Simulation {
    fn new(n: usize, generation: usize, saved: Option<WorldParts<usize>>) -> Self {
        let mut app = App::new();
        app.insert_resource(gameplay_runtime::build_runtime())
            .insert_resource(RuntimeSettings {
                fixed_timestep: Duration::from_millis(10),
                ..default()
            })
            .add_plugins((ActorRuntimePlugin, GameplayAbilityPlugin));
        #[cfg(all(feature = "parallel-dispatch", not(target_arch = "wasm32")))]
        if generation % 2 == 1 {
            app.insert_resource(ActorDispatchMode::Parallel { min_actors: 2 });
        }
        let w = app.world_mut();
        let mut actors = Vec::with_capacity(n);
        if let Some(saved) = saved {
            for _ in 0..generation {
                w.spawn_empty();
            }
            actors.extend((0..n).map(|_| w.spawn_empty().id()));
            let tick = saved.runtime.tick;
            saved
                .try_map_entities(|id| actors.get(id).copied().ok_or(id))
                .unwrap()
                .restore(w)
                .unwrap_or_else(|e| {
                    panic!("seed={SEED:x} tick={tick} restore={generation}: {e:?}")
                });
        } else {
            let archetype = w.resource::<ActorRuntime>().archetype_id("actor").unwrap();
            for _ in 0..n {
                let e = spawn_actor(w, archetype).unwrap();
                let rt = w.resource::<ActorRuntime>();
                let sets = (
                    AttributeSet::new(rt.attribute_registry()),
                    TagSet::new(rt.tag_registry()),
                );
                w.entity_mut(e).insert(sets);
                actors.push(e);
            }
        }
        let ids = actors
            .iter()
            .copied()
            .enumerate()
            .map(|(i, e)| (e, i))
            .collect();
        Self { app, actors, ids }
    }

    fn snapshot(&self) -> WorldParts<usize> {
        let w = self.app.world();
        WorldParts::capture(w)
            .unwrap_or_else(|e| {
                panic!(
                    "seed={SEED:x} tick={}: {e:?}",
                    w.resource::<ActorEffects>().tick()
                )
            })
            .try_map_entities(|e| self.ids.get(&e).copied().ok_or(e))
            .unwrap()
    }

    fn step(&mut self, inputs: &[(usize, usize, ActorOrder)]) -> Vec<(usize, ActorEffect)> {
        let w = self.app.world_mut();
        w.run_schedule(First);
        let abilities = [
            "instant",
            "short_cd",
            "cast",
            "channel",
            "toggle",
            "channel_bind",
        ];
        for &(id, choice, order) in inputs {
            let actor = self.actors[id];
            if let Some(name) = abilities.get(choice) {
                let ability = w.resource::<ActorRuntime>().ability_id(name).unwrap();
                w.write_message(GameplayAbilityRequest {
                    actor,
                    ability,
                    order,
                    target: None,
                    expires_tick: None,
                });
            } else {
                w.write_message(ActorMessage {
                    target: actor,
                    order,
                    event: if choice == 6 {
                        ActorEvent::Die
                    } else {
                        ActorEvent::Revive
                    },
                });
            }
        }
        w.run_schedule(FixedUpdate);
        w.run_schedule(Last);
        let out = w.resource::<ActorEffects>();
        assert!(
            out.diagnostics().is_empty(),
            "seed={SEED:x} tick={}: {:?}",
            out.tick(),
            out.diagnostics()
        );
        out.effects()
            .iter()
            .map(|(e, effect)| (self.ids[e], *effect))
            .collect()
    }
}

fn differential(n: usize, ticks: usize) {
    #[cfg(all(feature = "parallel-dispatch", not(target_arch = "wasm32")))]
    bevy::tasks::ComputeTaskPool::get_or_init(|| {
        bevy::tasks::TaskPoolBuilder::new().num_threads(4).build()
    });
    let mut state = SEED;
    let mut next = || {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        (state >> 32) as usize
    };
    let mut reference = Simulation::new(n, 0, None);
    let mut branch = Simulation::new(n, 0, None);
    let mut producer = ActorProducer::new(700);
    let mut parallel = false;
    let mut inputs = Vec::new();
    // One random checkpoint per window; always restore the preceding branch.
    for generation in 1..=100 {
        let checkpoint = next() % (ticks / 100);
        for offset in 0..ticks / 100 {
            let tick = (generation - 1) * (ticks / 100) + offset + 1;
            if offset == checkpoint {
                branch = Simulation::new(n, generation, Some(branch.snapshot()));
                assert_eq!(
                    reference.snapshot(),
                    branch.snapshot(),
                    "seed={SEED:x} before tick={tick}"
                );
            }
            inputs.clear();
            for id in 0..n {
                if next() % 4 == 0 {
                    inputs.push((id, next() % 8, producer.next_order()));
                }
            }
            assert_eq!(
                reference.step(&inputs),
                branch.step(&inputs),
                "seed={SEED:x} tick={tick}"
            );
            parallel |= branch
                .app
                .world()
                .resource::<ActorEffects>()
                .parallel_tasks()
                > 1;
            let a = reference.snapshot();
            let b = branch.snapshot();
            if a != b {
                for (left, right) in a.entities.iter().zip(&b.entities) {
                    assert_eq!(
                        left, right,
                        "seed={SEED:x} tick={tick} actor={}",
                        left.entity
                    );
                }
                assert_eq!(a.runtime, b.runtime, "seed={SEED:x} tick={tick}");
                panic!("seed={SEED:x} tick={tick}: world metadata differs");
            }
        }
    }
    assert_eq!(
        parallel,
        cfg!(all(
            feature = "parallel-dispatch",
            not(target_arch = "wasm32")
        ))
    );
}

#[test]
fn malformed_gameplay_parts_leave_destination_reusable() {
    let mut source = Simulation::new(8, 0, None);
    let mut producer = ActorProducer::new(700);
    let inputs: Vec<_> = (0..8).map(|i| (i, 4, producer.next_order())).collect();
    source.step(&inputs);
    let mut dst = Simulation::new(0, 0, None);
    let w = dst.app.world_mut();
    let actors: Vec<_> = (0..8).map(|_| w.spawn_empty().id()).collect();
    let valid = source
        .snapshot()
        .try_map_entities(|id| actors.get(id).copied().ok_or(id))
        .unwrap();
    let empty = WorldParts::capture(w).unwrap();
    let mut state = SEED;
    for case in 0..128 {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        let mut bad = valid.clone();
        let index = (state >> 32) as usize % actors.len();
        let other = bad.entities[(index + 1) % actors.len()].entity;
        let e = &mut bad.entities[index];
        let effect = &mut e.effects.as_mut().unwrap().instances[0];
        let active = &mut e.gameplay.as_mut().unwrap().active[0];
        match (state >> 40) % 8 {
            0 => effect.stacks = 0,
            1 => effect.modifier_sources.clear(),
            2 => active.started_tick = bad.runtime.tick + 1,
            3 => active.bound_effects[0].target = other,
            4 => active.action = ActionInstanceId::from_raw(0),
            5 => e.entity = other,
            6 => e.actor.as_mut().unwrap().machine.config.clear(),
            _ => effect.definition = EffectId::from_raw(u32::MAX),
        }
        assert!(bad.prepare(w).is_err(), "seed={SEED:x} case={case}");
        assert_eq!(WorldParts::capture(w).unwrap(), empty);
    }
    valid.clone().restore(w).unwrap();
    assert_eq!(WorldParts::capture(w).unwrap(), valid);
}

#[test]
fn consecutive_gameplay_restores() {
    differential(16, 100);
}

#[test]
#[ignore = "long-running release differential"]
fn gameplay_restores_10k() {
    differential(128, 10_000);
}
