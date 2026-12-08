#![cfg(all(feature = "parallel-dispatch", not(target_arch = "wasm32")))]

use std::{collections::HashMap, path::Path, time::Duration};

use actor_runtime::{
    ActionIntent, ActionKind, ActorDispatchMode, ActorEffect, ActorEffects, ActorEvent,
    ActorInstance, ActorMessage, ActorOrder, ActorRuntime, ActorRuntimePlugin, ActorSet,
    CallbackRegistry, CapabilityMessage, CapabilityUpdate, MovementIntent, MovementModifiers,
    PermissionSource, RuntimeSettings, SourceToken, load_actor_runtime, prototype, spawn_actor,
};
use bevy::{
    app::FixedUpdate,
    prelude::{App, Entity, IntoScheduleConfigs, World},
    tasks::{ComputeTaskPool, TaskPoolBuilder},
};

const ACTORS: usize = 96;
const WORKERS: usize = 3;
const EVENT_LIMIT: usize = 8;
const EQUIPMENT: SourceToken = SourceToken(1);
const DEAD_THEN_REVIVED: usize = 1;
const OVERLOAD: &str = "per-actor event limit exceeded";
const STATES: [&str; 15] = [
    "actor",
    "actor.alive",
    "actor.dead",
    "actor.movement",
    "actor.movement.idle",
    "actor.movement.run",
    "actor.movement.fly",
    "actor.movement.swim",
    "actor.posture",
    "actor.posture.standing",
    "actor.posture.crouch",
    "actor.action",
    "actor.action.none",
    "actor.action.attack",
    "actor.action.heavy",
];
const CAPABILITIES: [&str; 5] = ["walk", "flight", "swim", "attack", "heavy_attack"];

fn order(producer: u32, sequence: u64) -> ActorOrder {
    ActorOrder { producer, sequence }
}

fn overloads(actor: usize) -> bool {
    actor.is_multiple_of(17)
}

fn loses_flight(actor: usize) -> bool {
    actor.is_multiple_of(4)
}

#[derive(Debug, PartialEq)]
struct ActorView {
    states: Vec<&'static str>,
    capabilities: Vec<&'static str>,
    movement: MovementIntent,
    action: Option<ActionIntent>,
    modifiers: MovementModifiers,
    fault: Option<String>,
    pending: usize,
}

struct Frame {
    tick: u64,
    effects: Vec<(usize, ActorEffect)>,
    diagnostics: Vec<(usize, String)>,
    actors: Vec<ActorView>,
}

impl Frame {
    fn assert_diagnostics(&self, expected: &[(usize, &str)]) {
        assert_eq!(self.diagnostics.len(), expected.len(), "tick {}", self.tick);
        for ((target, detail), (expected_target, fragment)) in self.diagnostics.iter().zip(expected)
        {
            assert_eq!(target, expected_target, "tick {}", self.tick);
            assert!(detail.contains(fragment), "tick {}: {detail:?}", self.tick);
        }
    }
}

struct Harness {
    app: App,
    actors: Vec<Entity>,
    labels: HashMap<Entity, usize>,
}

impl Harness {
    fn new(runtime: ActorRuntime, mode: Option<ActorDispatchMode>) -> Self {
        // Force a real multiworker pool even when CI exposes only one CPU.
        let pool =
            ComputeTaskPool::get_or_init(|| TaskPoolBuilder::new().num_threads(WORKERS).build());
        assert_eq!(pool.thread_num(), WORKERS);

        let player = runtime.archetype_id("player").unwrap();
        let mut app = App::new();
        app.insert_resource(runtime)
            .insert_resource(RuntimeSettings {
                fixed_timestep: Duration::from_millis(10),
                max_events_per_entity: EVENT_LIMIT,
                ..Default::default()
            });
        if let Some(mode) = mode {
            app.insert_resource(mode);
        }
        app.add_plugins(ActorRuntimePlugin);

        let actors: Vec<_> = (0..ACTORS)
            .map(|_| spawn_actor(app.world_mut(), player).unwrap())
            .collect();
        let labels = actors.iter().enumerate().map(|(i, &e)| (e, i)).collect();
        Self {
            app,
            actors,
            labels,
        }
    }

    fn runtime(&self) -> &ActorRuntime {
        self.app.world().resource::<ActorRuntime>()
    }

    fn timer_event(&self, payload: u64) -> ActorEvent {
        self.runtime().custom_event("demo.timer", payload).unwrap()
    }

    fn event(&mut self, actor: usize, order: ActorOrder, event: ActorEvent) {
        self.event_to(self.actors[actor], order, event);
    }

    fn event_to(&mut self, target: Entity, order: ActorOrder, event: ActorEvent) {
        self.app
            .world_mut()
            .write_message(ActorMessage {
                target,
                order,
                event,
            })
            .unwrap();
    }

    fn source(&mut self, actor: usize, order: ActorOrder, update: CapabilityUpdate) {
        self.app
            .world_mut()
            .write_message(CapabilityMessage {
                target: self.actors[actor],
                order,
                update,
            })
            .unwrap();
    }

    fn tick(&mut self, expect_parallel: bool) -> Frame {
        self.app.world_mut().run_schedule(FixedUpdate);
        self.capture(expect_parallel)
    }

    fn capture(&self, expect_parallel: bool) -> Frame {
        let world = self.app.world();
        let output = world.resource::<ActorEffects>();
        if expect_parallel {
            assert!(
                output.parallel_tasks() > 1,
                "tick {} did not submit multiple dispatch tasks",
                output.tick()
            );
        } else {
            assert_eq!(output.parallel_tasks(), 0, "tick {}", output.tick());
        }

        let runtime = self.runtime();
        let states = STATES.map(|name| (name, runtime.state_key(name).unwrap()));
        let capabilities = CAPABILITIES.map(|name| (name, runtime.capability_id(name).unwrap()));
        let actors = self
            .actors
            .iter()
            .map(|&entity| {
                let actor = world.get::<ActorInstance>(entity).unwrap();
                ActorView {
                    states: states
                        .iter()
                        .filter_map(|&(name, id)| actor.is_active(runtime, id).then_some(name))
                        .collect(),
                    capabilities: capabilities
                        .iter()
                        .filter_map(|&(name, id)| actor.has_capability(id).then_some(name))
                        .collect(),
                    movement: actor.movement(),
                    action: actor.action(),
                    modifiers: actor.modifiers(),
                    fault: actor.fault().map(str::to_owned),
                    pending: output.pending_timers(entity),
                }
            })
            .collect();
        Frame {
            tick: output.tick(),
            effects: output
                .effects()
                .iter()
                .map(|(entity, effect)| (self.labels[entity], *effect))
                .collect(),
            diagnostics: output
                .diagnostics()
                .iter()
                .map(|(entity, detail)| (self.labels[entity], detail.clone()))
                .collect(),
            actors,
        }
    }
}

fn invalid_source() -> CapabilityUpdate {
    CapabilityUpdate::Set(
        EQUIPMENT,
        PermissionSource {
            modifiers: MovementModifiers {
                speed_multiplier: -1.0,
                ..Default::default()
            },
            ..Default::default()
        },
    )
}

fn exercise(runtime: ActorRuntime, mode: Option<ActorDispatchMode>, parallel: bool) -> Vec<Frame> {
    use ActorEffect::{ActionStarted, ActionStopped, Movement, Signal};
    use MovementIntent::{Fly, Idle, Run};

    let mut h = Harness::new(runtime, mode);
    let mut sorted: Vec<_> = (0..ACTORS).collect();
    sorted.sort_unstable_by_key(|&i| h.actors[i]);
    let grant_flight = PermissionSource {
        grant_states: vec![h.runtime().state_key("actor.movement.fly").unwrap()],
        grant_capabilities: vec![h.runtime().capability_id("flight").unwrap()],
        modifiers: MovementModifiers {
            speed_multiplier: 0.5,
            ..Default::default()
        },
        ..Default::default()
    };
    let block_walk = PermissionSource {
        block_capabilities: vec![h.runtime().capability_id("walk").unwrap()],
        ..Default::default()
    };

    // Deliberately mix actor arrivals and reverse some producer/sequence keys.
    // The effect stream must still be grouped in Entity order, then macrostep order.
    for i in (0..ACTORS).map(|i| (37 * i + 9) % ACTORS) {
        if i.is_multiple_of(3) {
            h.event(i, order(2, 3), ActorEvent::Die);
            h.event(i, order(2, 3), ActorEvent::Stop);
        }
        h.event(
            i,
            order(2, 0),
            h.timer_event(if i.is_multiple_of(2) { 0 } else { 4 }),
        );
        h.event(i, order(1, 30), ActorEvent::Attack);
        h.event(i, order(1, 20), ActorEvent::Fly);
        h.event(i, order(0, 100), ActorEvent::Move);
        if i.is_multiple_of(7) {
            h.source(i, order(3, 0), invalid_source());
        }
        if i.is_multiple_of(2) {
            h.source(
                i,
                order(2, 0),
                CapabilityUpdate::Set(EQUIPMENT, grant_flight.clone()),
            );
        }
        if i.is_multiple_of(5) {
            // Same order as Move, but in the independent capability phase.
            h.source(
                i,
                order(0, 100),
                CapabilityUpdate::Set(EQUIPMENT, block_walk.clone()),
            );
            h.source(i, order(0, 100), CapabilityUpdate::Remove(EQUIPMENT));
        }
    }
    let armed = h.tick(parallel);
    let mut effects = Vec::new();
    let mut diagnostics = Vec::new();
    for &i in &sorted {
        let actor = &armed.actors[i];
        let even = i.is_multiple_of(2);
        let action = actor.action.expect("the attack started");
        assert_eq!(action.kind, ActionKind::Attack);
        assert_eq!(actor.fault, None);
        assert!(actor.states.contains(&"actor.action.attack"));
        assert_eq!(actor.movement, if even { Fly } else { Run });
        assert_eq!(actor.capabilities.contains(&"flight"), even);
        assert_eq!(
            actor.modifiers.speed_multiplier,
            if even { 0.5 } else { 1.0 }
        );
        assert_eq!(actor.pending, if even { 2 } else { 3 });
        effects.push((i, Movement(Run)));
        if even {
            effects.push((i, Movement(Fly)));
        }
        effects.push((i, ActionStarted(action)));
        if i.is_multiple_of(5) {
            diagnostics.push((i, "duplicate actor message order Capability"));
        }
        if i.is_multiple_of(7) {
            diagnostics.push((i, "invalid permission source"));
        }
        if i.is_multiple_of(3) {
            diagnostics.push((i, "duplicate actor message order Actor"));
        }
    }
    assert_eq!(armed.effects, effects);
    armed.assert_diagnostics(&diagnostics);

    // Do not parallelize a single addressed actor just because many actors exist.
    let revived = DEAD_THEN_REVIVED;
    let old = armed.actors[revived].action.unwrap();
    h.event(revived, order(0, 0), ActorEvent::Die);
    let died = h.tick(false);
    assert_eq!(
        died.effects,
        [(revived, Movement(Idle)), (revived, ActionStopped(old))]
    );
    assert!(died.diagnostics.is_empty());
    assert_eq!(died.actors[revived].states, ["actor", "actor.dead"]);
    assert_eq!(died.actors[revived].pending, 0);

    // Many actors' timers share this deadline. For even actors, A cancels and
    // re-arms B before the dispatcher tries to consume the already-extracted B.
    for &i in sorted.iter().rev().filter(|&&i| i != revived) {
        h.event(i, order(0, 0), h.timer_event(3));
        if loses_flight(i) {
            h.source(i, order(0, 0), CapabilityUpdate::Remove(EQUIPMENT));
        }
        if overloads(i) {
            h.source(i, order(0, 1), invalid_source());
            for n in 1..=EVENT_LIMIT {
                h.event(i, order(0, n as u64), h.timer_event(3));
            }
        }
    }
    let due = h.tick(parallel);
    effects.clear();
    diagnostics.clear();
    for &i in &sorted {
        let actor = &due.actors[i];
        if i == revived {
            continue;
        }
        if overloads(i) {
            // Faults retain diagnostics but discard even effects already produced
            // this tick and cancel both queued and newly scheduled timers.
            diagnostics.extend([(i, "invalid permission source"), (i, OVERLOAD)]);
            assert_eq!(actor.fault.as_deref(), Some(OVERLOAD));
            assert!(actor.states.is_empty());
            assert!(actor.capabilities.is_empty());
            assert_eq!(actor.movement, Idle);
            assert_eq!(actor.action, None);
            assert_eq!(actor.modifiers, MovementModifiers::default());
            assert_eq!(actor.pending, 0);
            continue;
        }
        assert_eq!(actor.fault, None);
        assert_eq!(actor.action, armed.actors[i].action);
        assert_eq!(actor.pending, 1);
        if loses_flight(i) {
            assert_eq!(actor.movement, Idle);
            assert!(actor.states.contains(&"actor.movement.idle"));
            assert!(!actor.capabilities.contains(&"flight"));
            assert_eq!(actor.modifiers, MovementModifiers::default());
            effects.push((i, Movement(Idle)));
        } else {
            assert_eq!(actor.movement, armed.actors[i].movement);
            assert_eq!(actor.modifiers, armed.actors[i].modifiers);
        }
        if i.is_multiple_of(2) {
            effects.push((i, Signal(1)));
        } else {
            effects.extend([(i, Signal(5)), (i, Signal(6))]);
        }
        effects.push((i, Signal(3))); // User message, after all live due timers.
    }
    assert_eq!(due.effects, effects);
    due.assert_diagnostics(&diagnostics);

    h.event(
        revived,
        order(0, 2),
        ActorEvent::ActionFinished(old.instance),
    );
    h.event(revived, order(0, 1), ActorEvent::Attack);
    h.event(revived, order(0, 0), ActorEvent::Revive);
    let reborn = h.tick(false);
    let new = reborn.actors[revived].action.unwrap();
    assert_ne!(new.instance, old.instance);
    assert_eq!(reborn.effects, [(revived, ActionStarted(new))]);
    assert!(reborn.diagnostics.is_empty());

    // 35 ms rounds to four ticks. The old late timers fire at arm + 4,
    // while B's replacements wait for A + 4, with a quiet tick in between.
    let late = h.tick(parallel);
    assert_eq!(
        late.effects,
        sorted
            .iter()
            .copied()
            .filter(|&i| !i.is_multiple_of(2) && i != revived && !overloads(i))
            .map(|i| (i, Signal(7)))
            .collect::<Vec<_>>()
    );
    assert!(late.diagnostics.is_empty());
    let quiet = h.tick(false);
    assert!(quiet.effects.is_empty() && quiet.diagnostics.is_empty());

    h.event(0, order(0, 0), h.timer_event(3)); // Already isolated; must stay silent.
    let rearmed = h.tick(parallel);
    assert_eq!(
        rearmed.effects,
        sorted
            .iter()
            .copied()
            .filter(|&i| i.is_multiple_of(2) && !overloads(i))
            .map(|i| (i, Signal(3)))
            .collect::<Vec<_>>()
    );
    assert!(rearmed.diagnostics.is_empty());
    assert!(rearmed.actors.iter().all(|actor| actor.pending == 0));
    assert_eq!(rearmed.actors[0].fault.as_deref(), Some(OVERLOAD));
    assert_eq!(rearmed.actors[revived].action, Some(new));

    vec![armed, died, due, reborn, late, quiet, rearmed]
}

fn exercise_recycled_target(mode: ActorDispatchMode, parallel: bool) -> [Frame; 3] {
    use ActorEffect::Signal;

    let mut h = Harness::new(prototype().unwrap(), Some(mode));
    let slot = ACTORS / 2;
    let retired = h.actors[slot];
    let replacement =
        Entity::from_index_and_generation(retired.index(), retired.generation().after_versions(1));
    let player = h.runtime().archetype_id("player").unwrap();
    let arm = h.timer_event(4); // Tied deadlines at +2 and one late deadline at +4.

    h.app.add_systems(
        FixedUpdate,
        (move |world: &mut World| {
            if world.resource::<ActorEffects>().tick() != 3 {
                return;
            }
            // Recycle the exact index without relying on allocator reuse order.
            let temporary = spawn_actor(world, player).unwrap();
            let fresh = world.entity_mut(temporary).take::<ActorInstance>().unwrap();
            assert!(world.despawn(temporary));
            let next_generation = world.despawn_no_free(retired).unwrap();
            assert_eq!(next_generation, replacement);
            world.spawn_at(next_generation, fresh).unwrap();
        })
        .after(ActorSet::UpdateCapabilities)
        .before(ActorSet::Dispatch),
    );
    for i in (0..ACTORS).rev() {
        h.event(i, order(0, 0), arm);
    }
    let armed = h.tick(parallel);
    assert!(armed.actors.iter().all(|actor| actor.pending == 3));
    assert!(h.tick(false).effects.is_empty());

    // Both generations are in the prepared inbox: old due timers and a stale
    // message, plus a valid message arming the same timer keys on the new actor.
    h.event(slot, order(0, 0), h.timer_event(3));
    h.event_to(replacement, order(0, 0), arm);
    h.app.world_mut().run_schedule(FixedUpdate);
    let world = h.app.world();
    let output = world.resource::<ActorEffects>();
    assert!(world.get::<ActorInstance>(retired).is_none());
    assert_eq!(output.pending_timers(retired), 0);
    assert!(
        output
            .effects()
            .iter()
            .all(|(entity, _)| *entity != retired)
    );
    h.actors[slot] = replacement;
    h.labels.remove(&retired);
    h.labels.insert(replacement, slot);
    let due = h.capture(parallel);

    let mut sorted: Vec<_> = (0..ACTORS).collect();
    sorted.sort_unstable_by_key(|&i| h.actors[i]);
    assert_eq!(
        due.effects,
        sorted
            .iter()
            .copied()
            .filter(|&i| i != slot)
            .flat_map(|i| [(i, Signal(5)), (i, Signal(6))])
            .collect::<Vec<_>>()
    );
    assert_eq!(due.actors[slot].pending, 3);
    assert!(h.tick(false).effects.is_empty());

    let late = h.tick(parallel);
    let mut expected = Vec::new();
    for i in sorted {
        if i == slot {
            expected.extend([(i, Signal(5)), (i, Signal(6))]);
        } else {
            expected.push((i, Signal(7)));
        }
    }
    assert_eq!(late.effects, expected);
    assert_eq!(late.actors[slot].pending, 1);
    assert!(h.tick(false).effects.is_empty());

    let last = h.tick(false);
    assert_eq!(last.effects, [(slot, Signal(7))]);
    assert!(last.actors.iter().all(|actor| actor.pending == 0));
    [due, late, last]
}

#[test]
fn recycled_target_after_due_timer_extraction_matches_serial() {
    let serial = exercise_recycled_target(ActorDispatchMode::Serial, false);
    let parallel = exercise_recycled_target(ActorDispatchMode::Parallel { min_actors: 2 }, true);
    for (serial, parallel) in serial.iter().zip(&parallel) {
        assert_eq!(parallel.effects, serial.effects, "tick {}", serial.tick);
        assert_eq!(
            parallel.diagnostics, serial.diagnostics,
            "tick {}",
            serial.tick
        );
        assert!(serial.diagnostics.is_empty(), "tick {}", serial.tick);
        for (i, (actual, expected)) in parallel.actors.iter().zip(&serial.actors).enumerate() {
            assert_eq!(actual, expected, "tick {}, actor {i}", serial.tick);
        }
    }
}

#[test]
fn typed_parallel_dispatch_matches_serial() {
    assert_dispatch_parity(|| prototype().unwrap());
}

#[test]
fn json_parallel_dispatch_matches_serial() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/demo/manifest.json");
    assert_dispatch_parity(|| load_actor_runtime(&manifest, &CallbackRegistry::demo()).unwrap());
}

fn assert_dispatch_parity(runtime: impl Fn() -> ActorRuntime) {
    let serial = exercise(runtime(), Some(ActorDispatchMode::Serial), false);
    for (name, mode, parallel) in [
        ("default", None, false),
        (
            "above addressed-actor count",
            Some(ActorDispatchMode::Parallel {
                min_actors: ACTORS + 1,
            }),
            false,
        ),
        (
            "multiworker",
            Some(ActorDispatchMode::Parallel { min_actors: 2 }),
            true,
        ),
    ] {
        let actual = exercise(runtime(), mode, parallel);
        assert_eq!(actual.len(), serial.len(), "{name}");
        for (frame, expected) in actual.iter().zip(&serial) {
            assert_eq!(frame.tick, expected.tick, "{name}");
            assert_eq!(
                frame.effects, expected.effects,
                "{name}: tick {}",
                frame.tick
            );
            assert_eq!(
                frame.diagnostics, expected.diagnostics,
                "{name}: tick {}",
                frame.tick
            );
            for (i, (actor, expected)) in frame.actors.iter().zip(&expected.actors).enumerate() {
                assert_eq!(actor, expected, "{name}: tick {}, actor {i}", frame.tick);
            }
        }
    }
}
