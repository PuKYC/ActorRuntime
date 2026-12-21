use std::time::Duration;

use actor_runtime::prelude::*;
use actor_runtime::prototype;
use bevy::prelude::*;

const SLOTS: usize = 10;
const TICKS: usize = 120;
const TIMESTEP: Duration = Duration::from_millis(10);
const MANUAL_TOKEN_BASE: u64 = 1 << 40;
const STATES: [&str; 12] = [
    "actor",
    "actor.alive",
    "actor.dead",
    "actor.movement.idle",
    "actor.movement.run",
    "actor.movement.fly",
    "actor.movement.swim",
    "actor.posture.standing",
    "actor.posture.crouch",
    "actor.action.none",
    "actor.action.executing",
    "unused",
];
const CAPABILITIES: [&str; 5] = ["walk", "flight", "swim", "attack", "heavy_attack"];

#[derive(Clone, Debug)]
enum Op {
    Spawn {
        slot: usize,
    },
    Despawn {
        slot: usize,
    },
    Event {
        slot: usize,
        event: BasicEvent,
    },
    Ability {
        slot: usize,
        heavy: bool,
    },
    Source {
        slot: usize,
        lane: u8,
        update: SourceOp,
    },
    Timer {
        slot: usize,
        payload: u64,
    },
}

#[derive(Clone, Copy, Debug)]
enum BasicEvent {
    Move,
    Stop,
    Fly,
    Land,
    Swim,
    LeaveWater,
    Die,
    Revive,
    Crouch,
    Stand,
}

#[derive(Clone, Copy, Debug)]
enum SourceOp {
    GrantFlight,
    BlockWalk,
    SlowAndLock,
    Remove,
}

struct SplitMix64(u64);

impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn pick(&mut self, limit: usize) -> usize {
        (self.next() % limit as u64) as usize
    }
}

fn generate_script(seed: u64) -> Vec<Vec<Op>> {
    let mut rng = SplitMix64(seed);
    let mut script = vec![Vec::new(); TICKS];
    // Start with a full set of actors so every seed exercises interactions.
    for slot in 0..SLOTS {
        script[0].push(Op::Spawn { slot });
    }
    for tick_ops in script.iter_mut().skip(1) {
        let count = 2 + rng.pick(5);
        for _ in 0..count {
            let slot = rng.pick(SLOTS);
            let op = match rng.pick(100) {
                0..=7 => Op::Spawn { slot },
                8..=12 => Op::Despawn { slot },
                13..=39 => Op::Event {
                    slot,
                    event: match rng.pick(10) {
                        0 | 1 => BasicEvent::Move,
                        2 => BasicEvent::Stop,
                        3 => BasicEvent::Fly,
                        4 => BasicEvent::Land,
                        5 => BasicEvent::Swim,
                        6 => BasicEvent::LeaveWater,
                        7 => BasicEvent::Die,
                        8 => BasicEvent::Crouch,
                        _ => BasicEvent::Stand,
                    },
                },
                40..=44 => Op::Event {
                    slot,
                    event: BasicEvent::Revive,
                },
                45..=59 => Op::Ability {
                    slot,
                    heavy: rng.pick(2) == 0,
                },
                60..=81 => Op::Source {
                    slot,
                    lane: rng.pick(3) as u8,
                    update: match rng.pick(4) {
                        0 => SourceOp::GrantFlight,
                        1 => SourceOp::BlockWalk,
                        2 => SourceOp::SlowAndLock,
                        _ => SourceOp::Remove,
                    },
                },
                _ => Op::Timer {
                    slot,
                    payload: rng.pick(8) as u64,
                },
            };
            tick_ops.push(op);
        }
    }
    script
}

#[derive(Component, Default)]
struct FeedbackState {
    executed: u32,
    source: Option<SourceToken>,
}

#[derive(Resource)]
struct FeedbackProducer(ActorProducer);

#[derive(Resource)]
struct FeedbackTokens(SourceTokenAllocator);

fn extension_feedback(
    runtime: Res<ActorRuntime>,
    effects: Res<ActorEffects>,
    mut producer: ResMut<FeedbackProducer>,
    mut tokens: ResMut<FeedbackTokens>,
    mut actors: Query<(&ActorInstance, &mut FeedbackState)>,
    mut capabilities: MessageWriter<CapabilityMessage>,
) {
    let walk = runtime.capability_id("walk").unwrap();
    for &(entity, effect) in effects.effects() {
        if !matches!(effect, ActorEffect::ActionExecuted(_)) {
            continue;
        }
        let Ok((actor, mut state)) = actors.get_mut(entity) else {
            continue;
        };
        if actor.fault().is_some() {
            continue;
        }
        state.executed += 1;
        match state.executed % 3 {
            1 => {
                let token = tokens.0.allocate();
                state.source = Some(token);
                capabilities.write(CapabilityMessage {
                    target: entity,
                    order: producer.0.next_order(),
                    update: CapabilityUpdate::Set(
                        token,
                        PermissionSource {
                            block_capabilities: vec![walk],
                            ..Default::default()
                        },
                    ),
                });
            }
            2 => {
                if let Some(token) = state.source.take() {
                    capabilities.write(CapabilityMessage {
                        target: entity,
                        order: producer.0.next_order(),
                        update: CapabilityUpdate::Remove(token),
                    });
                }
            }
            _ => {}
        }
    }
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

#[derive(Debug, PartialEq)]
struct Frame {
    tick: u64,
    parallel: bool,
    effects: Vec<(usize, ActorEffect)>,
    diagnostics: Vec<(usize, String)>,
    actors: Vec<Option<ActorView>>,
}

struct Harness {
    app: App,
    slots: Vec<Option<Entity>>,
    host_producer: ActorProducer,
}

impl Harness {
    fn new(mode: ActorDispatchMode) -> Self {
        let mut app = App::new();
        app.insert_resource(prototype().unwrap())
            .insert_resource(RuntimeSettings {
                fixed_timestep: TIMESTEP,
                ..Default::default()
            })
            .insert_resource(mode)
            .add_plugins(ActorRuntimePlugin)
            .add_systems(
                FixedUpdate,
                extension_feedback.in_set(ActorSet::ApplyEffects),
            );
        let (host_producer, feedback_producer, feedback_tokens) = {
            let mut ids = app.world_mut().resource_mut::<ExtensionIdAllocator>();
            let host = ActorProducer::new(ids.allocate_producer());
            let feedback = ActorProducer::new(ids.allocate_producer());
            let tokens = ids.allocate_source_token_allocator();
            (host, feedback, tokens)
        };
        app.insert_resource(FeedbackProducer(feedback_producer))
            .insert_resource(FeedbackTokens(feedback_tokens));
        Self {
            app,
            slots: vec![None; SLOTS],
            host_producer,
        }
    }

    fn runtime(&self) -> &ActorRuntime {
        self.app.world().resource::<ActorRuntime>()
    }

    fn spawn(&mut self, slot: usize) {
        if self.slots[slot].is_some() {
            return;
        }
        let archetype = self.runtime().archetype_id("player").unwrap();
        let entity = spawn_actor(self.app.world_mut(), archetype).unwrap();
        self.app
            .world_mut()
            .entity_mut(entity)
            .insert(FeedbackState::default());
        self.slots[slot] = Some(entity);
    }

    fn despawn(&mut self, slot: usize) {
        if let Some(entity) = self.slots[slot].take() {
            assert!(self.app.world_mut().despawn(entity));
        }
    }

    fn write_event(&mut self, slot: usize, event: ActorEvent) {
        let Some(entity) = self.slots[slot] else {
            return;
        };
        self.app
            .world_mut()
            .write_message(ActorMessage {
                target: entity,
                order: self.host_producer.next_order(),
                event,
            })
            .unwrap();
    }

    fn source(&mut self, slot: usize, lane: u8, source: PermissionSource) {
        let Some(entity) = self.slots[slot] else {
            return;
        };
        self.app
            .world_mut()
            .write_message(CapabilityMessage {
                target: entity,
                order: self.host_producer.next_order(),
                update: CapabilityUpdate::Set(SourceToken(MANUAL_TOKEN_BASE + lane as u64), source),
            })
            .unwrap();
    }

    fn remove_source(&mut self, slot: usize, lane: u8) {
        let Some(entity) = self.slots[slot] else {
            return;
        };
        self.app
            .world_mut()
            .write_message(CapabilityMessage {
                target: entity,
                order: self.host_producer.next_order(),
                update: CapabilityUpdate::Remove(SourceToken(MANUAL_TOKEN_BASE + lane as u64)),
            })
            .unwrap();
    }

    fn apply(&mut self, op: &Op) {
        match *op {
            Op::Spawn { slot } => self.spawn(slot),
            Op::Despawn { slot } => self.despawn(slot),
            Op::Event { slot, event } => {
                let event = match event {
                    BasicEvent::Move => ActorEvent::Move,
                    BasicEvent::Stop => ActorEvent::Stop,
                    BasicEvent::Fly => ActorEvent::Fly,
                    BasicEvent::Land => ActorEvent::Land,
                    BasicEvent::Swim => ActorEvent::Swim,
                    BasicEvent::LeaveWater => ActorEvent::LeaveWater,
                    BasicEvent::Die => ActorEvent::Die,
                    BasicEvent::Revive => ActorEvent::Revive,
                    BasicEvent::Crouch => self.runtime().custom_event("crouch", 0).unwrap(),
                    BasicEvent::Stand => self.runtime().custom_event("stand", 0).unwrap(),
                };
                self.write_event(slot, event);
            }
            Op::Ability { slot, heavy } => {
                let event = self
                    .runtime()
                    .request_ability(if heavy { "heavy" } else { "attack" })
                    .unwrap();
                self.write_event(slot, event);
            }
            Op::Source { slot, lane, update } => match update {
                SourceOp::GrantFlight => self.source(
                    slot,
                    lane,
                    PermissionSource {
                        grant_states: vec![self.runtime().state_key("actor.movement.fly").unwrap()],
                        grant_capabilities: vec![self.runtime().capability_id("flight").unwrap()],
                        modifiers: MovementModifiers {
                            speed_multiplier: 0.5,
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                ),
                SourceOp::BlockWalk => self.source(
                    slot,
                    lane,
                    PermissionSource {
                        block_capabilities: vec![self.runtime().capability_id("walk").unwrap()],
                        ..Default::default()
                    },
                ),
                SourceOp::SlowAndLock => self.source(
                    slot,
                    lane,
                    PermissionSource {
                        modifiers: MovementModifiers {
                            speed_multiplier: 0.75,
                            movement_locked: true,
                        },
                        ..Default::default()
                    },
                ),
                SourceOp::Remove => self.remove_source(slot, lane),
            },
            Op::Timer { slot, payload } => {
                let event = self.runtime().custom_event("demo.timer", payload).unwrap();
                self.write_event(slot, event);
            }
        }
    }

    fn tick(&mut self, seed: u64) -> Frame {
        self.app.world_mut().run_schedule(FixedUpdate);
        let frame = self.capture();
        self.check_invariants(&frame, seed);
        frame
    }

    fn capture(&self) -> Frame {
        let world = self.app.world();
        let runtime = world.resource::<ActorRuntime>();
        let output = world.resource::<ActorEffects>();
        let state_ids: Vec<_> = STATES[..STATES.len() - 1]
            .iter()
            .map(|name| (*name, runtime.state_key(name).unwrap()))
            .collect();
        let capability_ids: Vec<_> = CAPABILITIES
            .iter()
            .map(|name| (*name, runtime.capability_id(name).unwrap()))
            .collect();
        let label = |entity: Entity| {
            self.slots
                .iter()
                .position(|slot| *slot == Some(entity))
                .unwrap_or_else(|| panic!("effect targets untracked entity {entity:?}"))
        };
        let actors = self
            .slots
            .iter()
            .map(|slot| {
                let entity = (*slot)?;
                let actor = world.get::<ActorInstance>(entity)?;
                Some(ActorView {
                    states: state_ids
                        .iter()
                        .filter_map(|&(name, id)| actor.is_active(runtime, id).then_some(name))
                        .collect(),
                    capabilities: capability_ids
                        .iter()
                        .filter_map(|&(name, id)| actor.has_capability(id).then_some(name))
                        .collect(),
                    movement: actor.movement(),
                    action: actor.action(),
                    modifiers: actor.modifiers(),
                    fault: actor.fault().map(str::to_owned),
                    pending: output.pending_timers(entity),
                })
            })
            .collect();
        Frame {
            tick: output.tick(),
            parallel: output.parallel_tasks() > 0,
            effects: output
                .effects()
                .iter()
                .map(|&(entity, effect)| (label(entity), effect))
                .collect(),
            diagnostics: output
                .diagnostics()
                .iter()
                .map(|(entity, detail)| (label(*entity), detail.clone()))
                .collect(),
            actors,
        }
    }

    fn check_invariants(&self, frame: &Frame, seed: u64) {
        let context = format!("seed {seed:#x}, tick {}", frame.tick);
        for (slot, actor) in frame.actors.iter().enumerate() {
            let Some(actor) = actor else {
                continue;
            };
            if let Some(fault) = &actor.fault {
                assert!(!fault.is_empty(), "{context}, slot {slot}");
                assert!(actor.states.is_empty(), "{context}, slot {slot}");
                assert!(actor.capabilities.is_empty(), "{context}, slot {slot}");
                assert_eq!(
                    actor.movement,
                    MovementIntent::Idle,
                    "{context}, slot {slot}"
                );
                assert_eq!(actor.action, None, "{context}, slot {slot}");
                assert_eq!(
                    actor.modifiers,
                    MovementModifiers::default(),
                    "{context}, slot {slot}"
                );
                assert_eq!(actor.pending, 0, "{context}, slot {slot}");
                continue;
            }
            let active = |name: &str| actor.states.contains(&name);
            assert!(active("actor"), "{context}, slot {slot}: root missing");
            let alive = active("actor.alive");
            let dead = active("actor.dead");
            assert_ne!(alive, dead, "{context}, slot {slot}: lifecycle broken");
            if dead {
                assert_eq!(
                    actor.states,
                    ["actor", "actor.dead"],
                    "{context}, slot {slot}"
                );
                assert_eq!(
                    actor.movement,
                    MovementIntent::Idle,
                    "{context}, slot {slot}"
                );
                assert_eq!(actor.action, None, "{context}, slot {slot}");
                assert_eq!(actor.pending, 0, "{context}, slot {slot}");
                continue;
            }
            let movement_leaves = [
                "actor.movement.idle",
                "actor.movement.run",
                "actor.movement.fly",
                "actor.movement.swim",
            ]
            .iter()
            .filter(|name| active(name))
            .count();
            assert_eq!(movement_leaves, 1, "{context}, slot {slot}: {actor:?}");
            let posture_leaves = ["actor.posture.standing", "actor.posture.crouch"]
                .iter()
                .filter(|name| active(name))
                .count();
            assert_eq!(posture_leaves, 1, "{context}, slot {slot}: {actor:?}");
            let action_leaves = ["actor.action.none", "actor.action.executing"]
                .iter()
                .filter(|name| active(name))
                .count();
            assert_eq!(action_leaves, 1, "{context}, slot {slot}: {actor:?}");
            if actor.action.is_some() {
                assert!(active("actor.action.executing"), "{context}, slot {slot}");
            } else {
                assert!(active("actor.action.none"), "{context}, slot {slot}");
            }
            assert!(
                actor.modifiers.speed_multiplier.is_finite()
                    && (0.0..=8.0).contains(&actor.modifiers.speed_multiplier),
                "{context}, slot {slot}: {actor:?}"
            );
        }
    }
}

fn run_script(script: &[Vec<Op>], mode: ActorDispatchMode, seed: u64) -> Vec<Frame> {
    let mut harness = Harness::new(mode);
    let mut frames = Vec::with_capacity(script.len());
    for ops in script {
        for op in ops {
            harness.apply(op);
        }
        frames.push(harness.tick(seed));
    }
    frames
}

#[test]
fn randomized_event_sequences_preserve_runtime_invariants() {
    for seed in [0x5eed_u64, 0xc0ffee, 0xdecafbad] {
        let script = generate_script(seed);
        let frames = run_script(&script, ActorDispatchMode::Serial, seed);
        assert_eq!(frames.len(), TICKS);
        assert_eq!(frames.last().unwrap().tick, TICKS as u64);
    }
}

#[cfg(all(feature = "parallel-dispatch", not(target_arch = "wasm32")))]
#[test]
fn randomized_event_sequences_match_between_serial_and_parallel_dispatch() {
    use bevy::tasks::{ComputeTaskPool, TaskPoolBuilder};

    ComputeTaskPool::get_or_init(|| TaskPoolBuilder::new().num_threads(3).build());
    for seed in [0x5eed_u64, 0xc0ffee] {
        let script = generate_script(seed);
        let serial = run_script(&script, ActorDispatchMode::Serial, seed);
        let parallel = run_script(&script, ActorDispatchMode::Parallel { min_actors: 2 }, seed);
        assert!(
            parallel.iter().any(|frame| frame.parallel),
            "seed {seed:#x} never exercised parallel dispatch"
        );
        for (serial, parallel) in serial.iter().zip(&parallel) {
            let context = format!("seed {seed:#x}, tick {}", serial.tick);
            assert_eq!(serial.tick, parallel.tick, "{context}");
            assert_eq!(serial.effects, parallel.effects, "{context}");
            assert_eq!(serial.diagnostics, parallel.diagnostics, "{context}");
            assert_eq!(serial.actors, parallel.actors, "{context}");
        }
    }
}
