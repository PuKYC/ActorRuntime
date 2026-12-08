//! Compile the demo Actor chart directly from typed Rust definitions.

use std::time::Duration;

use crate::adapter::{ActionArgs, ActionWriter, RegisteredAction};
use crate::graph::{
    ActorRuntime, BuildError, Definition, EventMatch, StateDef, StateKind, TransitionDef, Trigger,
    compile,
};
use crate::model::{ActionKind, ActorEvent, CapabilityId, EventId, MovementIntent, StateKey};
use crate::permissions::{MovementModifiers, PermissionSource};

// State and capability keys are indices into their respective declarations below.
const ACTOR: StateKey = StateKey(0);
const ALIVE: StateKey = StateKey(1);
const DEAD: StateKey = StateKey(2);
const MOVEMENT: StateKey = StateKey(3);
const IDLE: StateKey = StateKey(4);
const RUN: StateKey = StateKey(5);
const FLY: StateKey = StateKey(6);
const SWIM: StateKey = StateKey(7);
const POSTURE: StateKey = StateKey(8);
const STANDING: StateKey = StateKey(9);
const CROUCH: StateKey = StateKey(10);
const ACTION: StateKey = StateKey(11);
const NONE: StateKey = StateKey(12);
const ATTACK: StateKey = StateKey(13);
const HEAVY: StateKey = StateKey(14);

const WALK: CapabilityId = CapabilityId(0);
const FLIGHT: CapabilityId = CapabilityId(1);
const SWIMMING: CapabilityId = CapabilityId(2);
const CAN_ATTACK: CapabilityId = CapabilityId(3);
const HEAVY_ATTACK: CapabilityId = CapabilityId(4);

const CAPABILITIES: &[&str] = &["walk", "flight", "swim", "attack", "heavy_attack"];
const TIMER_EVENT: &str = "demo.timer";
const EVENTS: &[&str] = &[
    "move",
    "stop",
    "fly",
    "land",
    "swim",
    "water.exit",
    "attack",
    "attack.heavy",
    "action.finished",
    "actor.die",
    "actor.revive",
    "crouch",
    "stand",
    TIMER_EVENT,
];

/// Build the shared Actor chart and its bird, player, and fish archetypes.
pub fn prototype() -> Result<ActorRuntime, BuildError> {
    use StateKind::{Atomic, Compound, Parallel};

    compile(Definition {
        machine_id: "actor".into(),
        capabilities: CAPABILITIES.iter().map(|name| (*name).into()).collect(),
        events: EVENTS.iter().map(|name| (*name).into()).collect(),
        states: vec![
            state("actor", None, Compound { initial: ALIVE }),
            state("actor.alive", Some(ACTOR), Parallel),
            StateDef {
                entry: vec![movement_idle],
                ..state("actor.dead", Some(ACTOR), Atomic)
            },
            state("actor.movement", Some(ALIVE), Compound { initial: IDLE }),
            StateDef {
                entry: vec![movement_idle],
                ..state("actor.movement.idle", Some(MOVEMENT), Atomic)
            },
            StateDef {
                entry: vec![movement_run],
                ..optional("actor.movement.run", MOVEMENT, &[WALK], IDLE)
            },
            StateDef {
                entry: vec![movement_flight_start],
                exit: vec![movement_idle],
                ..optional("actor.movement.fly", MOVEMENT, &[FLIGHT], IDLE)
            },
            StateDef {
                entry: vec![movement_swim],
                ..optional("actor.movement.swim", MOVEMENT, &[SWIMMING], IDLE)
            },
            state("actor.posture", Some(ALIVE), Compound { initial: STANDING }),
            state("actor.posture.standing", Some(POSTURE), Atomic),
            StateDef {
                modifiers: speed(0.8),
                ..optional("actor.posture.crouch", POSTURE, &[], STANDING)
            },
            state("actor.action", Some(ALIVE), Compound { initial: NONE }),
            state("actor.action.none", Some(ACTION), Atomic),
            StateDef {
                entry: vec![action_attack_start],
                exit: vec![action_stop],
                ..optional("actor.action.attack", ACTION, &[CAN_ATTACK], NONE)
            },
            StateDef {
                blocks: vec![FLIGHT],
                modifiers: speed(0.4),
                entry: vec![action_heavy_start],
                exit: vec![action_stop],
                ..optional(
                    "actor.action.heavy",
                    ACTION,
                    &[CAN_ATTACK, HEAVY_ATTACK],
                    NONE,
                )
            },
        ],
        transitions: vec![
            on("move.start", IDLE, "move", Some(RUN)),
            on("move.stop", RUN, "stop", Some(IDLE)),
            on("actor.die", ALIVE, "actor.die", Some(DEAD)),
            on("actor.revive", DEAD, "actor.revive", Some(ALIVE)),
            on("flight.start", MOVEMENT, "fly", Some(FLY)),
            on("flight.land", FLY, "land", Some(IDLE)),
            on("swim.start", MOVEMENT, "swim", Some(SWIM)),
            on("swim.stop", SWIM, "water.exit", Some(IDLE)),
            on("posture.crouch", STANDING, "crouch", Some(CROUCH)),
            on("posture.stand", CROUCH, "stand", Some(STANDING)),
            on("attack.start", NONE, "attack", Some(ATTACK)),
            on("heavy.start", NONE, "attack.heavy", Some(HEAVY)),
            on("attack.finish", ATTACK, "action.finished", Some(NONE)),
            on("heavy.finish", HEAVY, "action.finished", Some(NONE)),
            TransitionDef {
                actions: vec![demo_timer],
                ..on("demo.timer", ALIVE, TIMER_EVENT, None)
            },
        ],
        archetypes: vec![
            archetype("bird", &[WALK, FLIGHT, CAN_ATTACK], &[RUN, FLY, ATTACK]),
            archetype(
                "player",
                &[WALK, CAN_ATTACK, HEAVY_ATTACK],
                &[RUN, CROUCH, ATTACK, HEAVY],
            ),
            archetype("fish", &[SWIMMING], &[SWIM]),
        ],
    })
}

fn state(name: &str, parent: Option<StateKey>, kind: StateKind) -> StateDef {
    StateDef {
        name: name.into(),
        parent,
        kind,
        requires: Vec::new(),
        blocks: Vec::new(),
        modifiers: MovementModifiers::default(),
        entry: Vec::new(),
        exit: Vec::new(),
        fallback: None,
    }
}

fn optional(
    name: &str,
    parent: StateKey,
    requires: &[CapabilityId],
    fallback: StateKey,
) -> StateDef {
    StateDef {
        requires: requires.to_vec(),
        fallback: Some(fallback),
        ..state(name, Some(parent), StateKind::Atomic)
    }
}

fn on(name: &str, source: StateKey, event: &str, target: Option<StateKey>) -> TransitionDef {
    let index = EVENTS
        .iter()
        .position(|name| *name == event)
        .expect("prototype transition must use a declared event");
    let event_match = EventMatch::named(EventId(index as u32), event)
        .expect("prototype transition must use a public event");
    TransitionDef {
        name: name.into(),
        source,
        target,
        trigger: Trigger::Event(event_match),
        priority: 0,
        guard: None,
        actions: Vec::new(),
    }
}

fn archetype(
    name: &str,
    capabilities: &[CapabilityId],
    states: &[StateKey],
) -> (String, PermissionSource) {
    (
        name.into(),
        PermissionSource {
            grant_capabilities: capabilities.to_vec(),
            grant_states: states.to_vec(),
            ..Default::default()
        },
    )
}

fn speed(speed_multiplier: f32) -> MovementModifiers {
    MovementModifiers {
        speed_multiplier,
        ..Default::default()
    }
}

/// Callback names that JSON definitions can bind to the same implementations.
pub(crate) fn demo_actions() -> &'static [(&'static str, RegisteredAction)] {
    &[
        ("movement.idle", movement_idle),
        ("movement.run", movement_run),
        ("movement.flight.start", movement_flight_start),
        ("movement.flight.stop", movement_idle),
        ("movement.swim", movement_swim),
        ("action.attack.start", action_attack_start),
        ("action.attack.stop", action_stop),
        ("action.heavy.start", action_heavy_start),
        ("action.heavy.stop", action_stop),
        ("demo.timer", demo_timer),
    ]
}

fn movement_idle(
    _: &ActionArgs<'_>,
    writer: &mut ActionWriter<'_, '_>,
) -> Result<(), &'static str> {
    writer.movement(MovementIntent::Idle);
    Ok(())
}

fn movement_run(_: &ActionArgs<'_>, writer: &mut ActionWriter<'_, '_>) -> Result<(), &'static str> {
    writer.movement(MovementIntent::Run);
    Ok(())
}

fn movement_flight_start(
    _: &ActionArgs<'_>,
    writer: &mut ActionWriter<'_, '_>,
) -> Result<(), &'static str> {
    writer.movement(MovementIntent::Fly);
    Ok(())
}

fn movement_swim(
    _: &ActionArgs<'_>,
    writer: &mut ActionWriter<'_, '_>,
) -> Result<(), &'static str> {
    writer.movement(MovementIntent::Swim);
    Ok(())
}

fn action_attack_start(
    _: &ActionArgs<'_>,
    writer: &mut ActionWriter<'_, '_>,
) -> Result<(), &'static str> {
    writer.start_action(ActionKind::Attack)?;
    Ok(())
}

fn action_heavy_start(
    _: &ActionArgs<'_>,
    writer: &mut ActionWriter<'_, '_>,
) -> Result<(), &'static str> {
    writer.start_action(ActionKind::Heavy)?;
    Ok(())
}

fn action_stop(_: &ActionArgs<'_>, writer: &mut ActionWriter<'_, '_>) -> Result<(), &'static str> {
    writer.stop_action();
    Ok(())
}

// The standalone timer probe doesn't depend on movement, posture or action state.
// A single Custom ID carries the command; scheduled events keep the triggering
// ID, so the very same callback works with any manifest's ID allocation.
fn demo_timer(
    args: &ActionArgs<'_>,
    writer: &mut ActionWriter<'_, '_>,
) -> Result<(), &'static str> {
    const ARM_REPLACEMENT: u64 = 0;
    const FIRE_A: u64 = 1;
    const ORIGINAL_B: u64 = 2;
    const REPLACEMENT_B: u64 = 3;
    const ARM_DEADLINES: u64 = 4;
    const EARLY: u64 = 5;
    const EARLY_TIE: u64 = 6;
    const LATE: u64 = 7;
    const A: &str = "demo.timer.a";
    const B: &str = "demo.timer.b";
    const NEAR: Duration = Duration::from_millis(15);
    const FAR: Duration = Duration::from_millis(35);

    let Some(ActorEvent::Custom { id, payload }) = args.event else {
        return Err("demo.timer requires a Custom event");
    };
    let event = |payload| ActorEvent::Custom { id, payload };
    match payload {
        ARM_REPLACEMENT => {
            writer.schedule(A, NEAR, event(FIRE_A))?;
            writer.schedule(B, NEAR, event(ORIGINAL_B))?;
        }
        FIRE_A => {
            writer.signal(FIRE_A);
            writer.cancel_timer(B);
            writer.schedule(B, FAR, event(REPLACEMENT_B))?;
        }
        ARM_DEADLINES => {
            // Deliberately register the latest deadline first.
            writer.schedule("demo.timer.late", FAR, event(LATE))?;
            writer.schedule("demo.timer.early", NEAR, event(EARLY))?;
            writer.schedule("demo.timer.early_tie", NEAR, event(EARLY_TIE))?;
        }
        ORIGINAL_B | REPLACEMENT_B | EARLY | EARLY_TIE | LATE => writer.signal(payload),
        _ => {}
    }
    Ok(())
}
