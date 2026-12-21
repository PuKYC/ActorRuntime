//! Compile the demo Actor chart directly from typed Rust definitions.

use std::time::Duration;

use crate::{
    AbilitySpec, AbilityTemplate, ActorEvent, ActorRuntime, BuildError, MovementIntent,
    MovementModifiers,
    adapter::{ActionArgs, ActionWriter},
    builder::{AbilityBuilder, ActorBuilder, ArchetypeBuilder, StateBuilder, TransitionBuilder},
};

#[cfg(feature = "assets-json")]
use crate::adapter::RegisteredAction;

const CAPABILITIES: &[&str] = &["walk", "flight", "swim", "attack", "heavy_attack"];
const TIMER_EVENT: &str = "demo.timer";
const EVENTS: &[&str] = &[
    "move",
    "stop",
    "fly",
    "land",
    "swim",
    "water.exit",
    "ability.request",
    "ability.phase",
    "ability.finish",
    "actor.die",
    "actor.revive",
    "crouch",
    "stand",
    TIMER_EVENT,
];

/// Build the shared Actor chart and its bird, player, and fish archetypes.
pub fn prototype() -> Result<ActorRuntime, BuildError> {
    let mut builder = ActorBuilder::new("actor");
    for &capability in CAPABILITIES {
        builder = builder.capability(capability);
    }
    for &event in EVENTS {
        builder = builder.event(event);
    }
    #[cfg(feature = "attributes")]
    {
        builder = builder.attributes(demo_attributes());
    }
    #[cfg(feature = "tags")]
    {
        builder = builder.tags(demo_tags());
    }
    builder
        .ability(AbilityBuilder::new("attack", channel_spec()).requires(["attack"]))
        .ability(
            AbilityBuilder::new("heavy", channel_spec())
                .requires(["attack", "heavy_attack"])
                .blocks(["flight"])
                .modifiers(speed(0.4)),
        )
        // Structural states.
        .state(StateBuilder::compound("actor", "actor.alive"))
        .state(StateBuilder::parallel("actor.alive").parent("actor"))
        .state(
            StateBuilder::atomic("actor.dead")
                .parent("actor")
                .entry(movement_idle),
        )
        // Movement region.
        .state(
            StateBuilder::compound("actor.movement", "actor.movement.idle").parent("actor.alive"),
        )
        .state(
            StateBuilder::atomic("actor.movement.idle")
                .parent("actor.movement")
                .entry(movement_idle),
        )
        .state(
            StateBuilder::atomic("actor.movement.run")
                .parent("actor.movement")
                .requires(["walk"])
                .fallback("actor.movement.idle")
                .entry(movement_run),
        )
        .state(
            StateBuilder::atomic("actor.movement.fly")
                .parent("actor.movement")
                .requires(["flight"])
                .fallback("actor.movement.idle")
                .entry(movement_flight_start)
                .exit(movement_idle),
        )
        .state(
            StateBuilder::atomic("actor.movement.swim")
                .parent("actor.movement")
                .requires(["swim"])
                .fallback("actor.movement.idle")
                .entry(movement_swim),
        )
        // Posture region.
        .state(
            StateBuilder::compound("actor.posture", "actor.posture.standing").parent("actor.alive"),
        )
        .state(StateBuilder::atomic("actor.posture.standing").parent("actor.posture"))
        .state(
            StateBuilder::atomic("actor.posture.crouch")
                .parent("actor.posture")
                .fallback("actor.posture.standing")
                .modifiers(speed(0.8)),
        )
        // Shared executing-ability region.
        .state(StateBuilder::compound("actor.action", "actor.action.none").parent("actor.alive"))
        .state(StateBuilder::atomic("actor.action.none").parent("actor.action"))
        .state(
            StateBuilder::atomic("actor.action.executing")
                .parent("actor.action")
                .fallback("actor.action.none")
                .executes_ability(true),
        )
        // Transitions.
        .transition(
            TransitionBuilder::event("move.start", "actor.movement.idle", "move")
                .target("actor.movement.run"),
        )
        .transition(
            TransitionBuilder::event("move.stop", "actor.movement.run", "stop")
                .target("actor.movement.idle"),
        )
        .transition(
            TransitionBuilder::event("actor.die", "actor.alive", "actor.die").target("actor.dead"),
        )
        .transition(
            TransitionBuilder::event("actor.revive", "actor.dead", "actor.revive")
                .target("actor.alive"),
        )
        .transition(
            TransitionBuilder::event("flight.start", "actor.movement", "fly")
                .target("actor.movement.fly"),
        )
        .transition(
            TransitionBuilder::event("flight.land", "actor.movement.fly", "land")
                .target("actor.movement.idle"),
        )
        .transition(
            TransitionBuilder::event("swim.start", "actor.movement", "swim")
                .target("actor.movement.swim"),
        )
        .transition(
            TransitionBuilder::event("swim.stop", "actor.movement.swim", "water.exit")
                .target("actor.movement.idle"),
        )
        .transition(
            TransitionBuilder::event("posture.crouch", "actor.posture.standing", "crouch")
                .target("actor.posture.crouch"),
        )
        .transition(
            TransitionBuilder::event("posture.stand", "actor.posture.crouch", "stand")
                .target("actor.posture.standing"),
        )
        .transition(
            TransitionBuilder::event("ability.start", "actor.action.none", "ability.request")
                .target("actor.action.executing"),
        )
        .transition(TransitionBuilder::event(
            "ability.repeat",
            "actor.action.executing",
            "ability.request",
        ))
        .transition(TransitionBuilder::event(
            "ability.phase",
            "actor.action.executing",
            "ability.phase",
        ))
        .transition(
            TransitionBuilder::event("ability.finish", "actor.action.executing", "ability.finish")
                .target("actor.action.none"),
        )
        .transition(
            TransitionBuilder::event("demo.timer", "actor.alive", TIMER_EVENT).action(demo_timer),
        )
        // Initial permission sources.
        .archetype(
            ArchetypeBuilder::new("bird")
                .grant_capabilities(["walk", "flight", "attack"])
                .grant_states([
                    "actor.movement.run",
                    "actor.movement.fly",
                    "actor.action.executing",
                ]),
        )
        .archetype(
            ArchetypeBuilder::new("player")
                .grant_capabilities(["walk", "attack", "heavy_attack"])
                .grant_states([
                    "actor.movement.run",
                    "actor.posture.crouch",
                    "actor.action.executing",
                ]),
        )
        .archetype(
            ArchetypeBuilder::new("fish")
                .grant_capabilities(["swim"])
                .grant_states(["actor.movement.swim"]),
        )
        .build()
}

#[cfg(feature = "attributes")]
fn demo_attributes() -> crate::attributes::AttributeRegistry {
    use crate::attributes::{AttributeBuilder, AttributeRegistry};

    AttributeRegistry::builder()
        .attribute(AttributeBuilder::stat("MaxHealth", 100.0).min(1.0))
        .attribute(
            AttributeBuilder::resource("Health", 100.0)
                .min(0.0)
                .max_attribute("MaxHealth"),
        )
        .attribute(AttributeBuilder::stat("MaxMana", 50.0).min(0.0))
        .attribute(
            AttributeBuilder::resource("Mana", 50.0)
                .min(0.0)
                .max_attribute("MaxMana"),
        )
        .attribute(AttributeBuilder::stat("Attack", 10.0).min(0.0))
        .attribute(AttributeBuilder::stat("MoveSpeed", 5.0).min(0.0))
        .build()
        .expect("demo attributes are valid")
}

#[cfg(feature = "tags")]
fn demo_tags() -> crate::tags::TagRegistry {
    crate::tags::TagRegistry::builder()
        .tag("State.Frozen")
        .tag("State.Stunned")
        .tag("State.Dead")
        .tag("Damage.Magic.Fire")
        .tag("Damage.Magic.Ice")
        .tag("Faction.Enemy")
        .build()
        .expect("demo tags are valid")
}

fn channel_spec() -> AbilitySpec {
    AbilitySpec {
        template: AbilityTemplate::Channel,
        preparation: Duration::ZERO,
        execution: Duration::ZERO,
        recovery: Duration::ZERO,
    }
}

fn speed(speed_multiplier: f32) -> MovementModifiers {
    MovementModifiers {
        speed_multiplier,
        ..Default::default()
    }
}

/// Callback names that JSON definitions can bind to the same implementations.
#[cfg(feature = "assets-json")]
pub(crate) fn demo_actions() -> &'static [(&'static str, RegisteredAction)] {
    &[
        ("movement.idle", movement_idle),
        ("movement.run", movement_run),
        ("movement.flight.start", movement_flight_start),
        ("movement.flight.stop", movement_idle),
        ("movement.swim", movement_swim),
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
