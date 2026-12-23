use std::time::Duration;

use actor_runtime::{
    AbilityPhase, ActionIntent, ActorEffect, ActorEffects, ActorEvent, ActorInstance, ActorMessage,
    ActorOrder, ActorRuntime, ActorRuntimePlugin, CapabilityId, CapabilityMessage,
    CapabilityUpdate, MovementIntent, MovementModifiers, PermissionSource, RuntimeSettings,
    SourceToken, StateKey, prototype, spawn_actor,
};
use bevy::{
    app::FixedUpdate,
    prelude::{App, Entity},
};

const TIMESTEP: Duration = Duration::from_millis(10);

struct Harness {
    app: App,
    sequence: u64,
}

impl Harness {
    fn new(runtime: ActorRuntime) -> Self {
        let mut app = App::new();
        app.insert_resource(runtime)
            .insert_resource(RuntimeSettings {
                fixed_timestep: TIMESTEP,
                ..Default::default()
            })
            .add_plugins(ActorRuntimePlugin);
        Self { app, sequence: 0 }
    }

    fn runtime(&self) -> &ActorRuntime {
        self.app.world().resource::<ActorRuntime>()
    }

    fn spawn(&mut self, archetype: &str) -> Entity {
        let id = self.runtime().archetype_id(archetype).expect(archetype);
        spawn_actor(self.app.world_mut(), id).expect("actor spawns")
    }

    fn actor(&self, entity: Entity) -> &ActorInstance {
        let actor = self
            .app
            .world()
            .get::<ActorInstance>(entity)
            .expect("actor exists");
        assert!(
            actor.fault().is_none(),
            "actor {entity:?} faulted: {:?}",
            actor.fault()
        );
        actor
    }

    fn state(&self, name: &str) -> StateKey {
        self.runtime().state_key(name).expect(name)
    }

    fn capability(&self, name: &str) -> CapabilityId {
        self.runtime().capability_id(name).expect(name)
    }

    fn custom(&self, name: &str, payload: u64) -> ActorEvent {
        self.runtime().custom_event(name, payload).expect(name)
    }

    fn ability(&self, name: &str) -> ActorEvent {
        self.runtime().request_ability(name).expect(name)
    }

    fn ability_id(&self, name: &str) -> actor_runtime::AbilityId {
        self.runtime().ability_id(name).expect(name)
    }

    fn is_active(&self, entity: Entity, state: &str) -> bool {
        self.actor(entity)
            .is_active(self.runtime(), self.state(state))
    }

    fn assert_active(&self, entity: Entity, states: &[&str]) {
        for state in states {
            assert!(
                self.is_active(entity, state),
                "{state} not active for {entity:?}"
            );
        }
    }

    fn assert_default_alive(&self, entity: Entity) {
        self.assert_active(
            entity,
            &[
                "actor.alive",
                "actor.movement.idle",
                "actor.action.none",
                "actor.posture.standing",
            ],
        );
        assert_eq!(self.actor(entity).movement(), MovementIntent::Idle);
        assert_eq!(self.actor(entity).action(), None);
    }

    fn assert_speed(&self, entity: Entity, expected: f32) {
        let modifiers = self.actor(entity).modifiers();
        assert!(
            (modifiers.speed_multiplier - expected).abs() < 1e-6,
            "expected speed multiplier {expected}, got {modifiers:?}"
        );
        assert!(!modifiers.movement_locked);
    }

    fn output(&self) -> &ActorEffects {
        self.app.world().resource::<ActorEffects>()
    }

    fn effects(&self, entity: Entity) -> impl Iterator<Item = ActorEffect> + '_ {
        self.output()
            .effects()
            .iter()
            .filter_map(move |&(target, effect)| (target == entity).then_some(effect))
    }

    fn assert_movement_effects(&self, entity: Entity, expected: &[MovementIntent]) {
        let actual: Vec<_> = self
            .effects(entity)
            .filter_map(|effect| match effect {
                ActorEffect::Movement(intent) => Some(intent),
                _ => None,
            })
            .collect();
        assert_eq!(actual, expected);
    }

    fn assert_signals(&self, entity: Entity, expected: &[u64]) {
        let actual: Vec<_> = self
            .effects(entity)
            .filter_map(|effect| match effect {
                ActorEffect::Signal(signal) => Some(signal),
                _ => None,
            })
            .collect();
        assert_eq!(actual, expected);
        self.actor(entity); // A fault must not pass a no-signals assertion.
    }

    fn next_order(&mut self) -> ActorOrder {
        self.sequence += 1;
        ActorOrder {
            producer: 0,
            sequence: self.sequence,
        }
    }

    fn ordered_event(&mut self, target: Entity, order: ActorOrder, event: ActorEvent) {
        self.app
            .world_mut()
            .write_message(ActorMessage {
                target,
                order,
                event,
            })
            .expect("ActorMessage is registered");
    }

    fn event(&mut self, target: Entity, event: ActorEvent) {
        let order = self.next_order();
        self.ordered_event(target, order, event);
    }

    fn ordered_update(&mut self, target: Entity, order: ActorOrder, update: CapabilityUpdate) {
        self.app
            .world_mut()
            .write_message(CapabilityMessage {
                target,
                order,
                update,
            })
            .expect("CapabilityMessage is registered");
    }

    fn update(&mut self, target: Entity, update: CapabilityUpdate) {
        let order = self.next_order();
        self.ordered_update(target, order, update);
    }

    fn permit_flight(&self) -> PermissionSource {
        PermissionSource {
            grant_states: vec![self.state("actor.movement.fly")],
            grant_capabilities: vec![self.capability("flight")],
            ..Default::default()
        }
    }

    fn tick(&mut self) {
        self.app.world_mut().run_schedule(FixedUpdate);
    }

    fn step(&mut self, target: Entity, event: ActorEvent) {
        self.event(target, event);
        self.tick();
    }
}

fn orthogonal_run_attack(runtime: ActorRuntime) {
    let mut h = Harness::new(runtime);
    let player = h.spawn("player");
    h.assert_default_alive(player);

    h.step(player, ActorEvent::Move);
    h.step(player, h.ability("attack"));
    h.assert_active(
        player,
        &[
            "actor.movement.run",
            "actor.action.executing",
            "actor.posture.standing",
        ],
    );
    assert_eq!(h.actor(player).movement(), MovementIntent::Run);
    let attack = h.actor(player).action().expect("attack started");
    assert_eq!(attack.ability, h.ability_id("attack"));
    assert_eq!(attack.phase, AbilityPhase::Executing);
    assert!(
        h.effects(player)
            .any(|effect| effect == ActorEffect::ActionStarted(attack))
    );

    h.step(player, ActorEvent::Stop);
    h.assert_active(player, &["actor.movement.idle", "actor.action.executing"]);
    assert_eq!(h.actor(player).action(), Some(attack));
    assert_eq!(h.actor(player).movement(), MovementIntent::Idle);
    assert!(
        !h.effects(player)
            .any(|effect| matches!(effect, ActorEffect::ActionStopped(_)))
    );

    h.step(player, h.ability("attack"));
    h.assert_default_alive(player);
    let terminating = ActionIntent {
        phase: AbilityPhase::Recovering,
        ..attack
    };
    assert!(
        h.effects(player)
            .any(|effect| effect == ActorEffect::ActionStopped(terminating))
    );

    // Independently revoking Attack should not reset a legal Movement state.
    h.event(player, ActorEvent::Move);
    h.event(player, h.ability("attack"));
    h.tick();
    h.assert_active(player, &["actor.movement.run", "actor.action.executing"]);
    h.update(
        player,
        CapabilityUpdate::Set(
            SourceToken(10),
            PermissionSource {
                block_capabilities: vec![h.capability("attack")],
                ..Default::default()
            },
        ),
    );
    h.tick();
    h.assert_active(player, &["actor.movement.run", "actor.action.none"]);
    assert_eq!(h.actor(player).movement(), MovementIntent::Run);
    assert_eq!(h.actor(player).action(), None);
}

fn one_update_revokes_two_regions_but_retains_posture(runtime: ActorRuntime) {
    let mut h = Harness::new(runtime);
    let bird = h.spawn("bird");
    let flight = h.capability("flight");
    let attack = h.capability("attack");
    let crouch = h.custom("crouch", 0);
    // Crouch requires no capabilities, but is still an optional state.
    h.step(bird, crouch);
    h.assert_default_alive(bird);

    h.update(
        bird,
        CapabilityUpdate::Set(
            SourceToken(11),
            PermissionSource {
                grant_states: vec![h.state("actor.posture.crouch")],
                ..Default::default()
            },
        ),
    );
    h.event(bird, ActorEvent::Fly);
    h.event(bird, h.ability("attack"));
    h.event(bird, crouch);
    h.tick();
    h.assert_active(
        bird,
        &[
            "actor.movement.fly",
            "actor.action.executing",
            "actor.posture.crouch",
        ],
    );
    assert_eq!(h.actor(bird).movement(), MovementIntent::Fly);
    assert_eq!(
        h.actor(bird).action().unwrap().ability,
        h.ability_id("attack")
    );
    h.assert_speed(bird, 0.8);

    h.update(
        bird,
        CapabilityUpdate::Set(
            SourceToken(12),
            PermissionSource {
                block_capabilities: vec![flight, attack],
                ..Default::default()
            },
        ),
    );
    h.tick();
    h.assert_active(
        bird,
        &[
            "actor.movement.idle",
            "actor.action.none",
            "actor.posture.crouch",
        ],
    );
    assert!(!h.actor(bird).has_capability(flight));
    assert!(!h.actor(bird).has_capability(attack));
    assert_eq!(h.actor(bird).movement(), MovementIntent::Idle);
    assert_eq!(h.actor(bird).action(), None);
    h.assert_speed(bird, 0.8);

    h.step(bird, h.custom("stand", 0));
    h.assert_default_alive(bird);
    h.assert_speed(bird, 1.0);
}

fn heavy_and_buff_release_only_their_own_constraints(runtime: ActorRuntime) {
    let mut h = Harness::new(runtime);
    let player = h.spawn("player");
    let flight = h.capability("flight");
    h.update(
        player,
        CapabilityUpdate::Set(SourceToken(13), h.permit_flight()),
    );
    h.step(player, ActorEvent::Fly);
    h.assert_active(player, &["actor.movement.fly", "actor.action.none"]);

    h.step(player, h.ability("heavy"));
    h.assert_active(player, &["actor.movement.idle", "actor.action.executing"]);
    assert_eq!(h.actor(player).movement(), MovementIntent::Idle);
    let heavy = h
        .actor(player)
        .action()
        .expect("heavy attack survives stabilization");
    assert_eq!(heavy.ability, h.ability_id("heavy"));
    assert_eq!(heavy.phase, AbilityPhase::Executing);
    assert!(!h.actor(player).has_capability(flight));
    h.assert_speed(player, 0.4);

    h.step(player, ActorEvent::Fly);
    h.assert_active(player, &["actor.movement.idle", "actor.action.executing"]);
    assert_eq!(h.actor(player).action(), Some(heavy));

    let buff = SourceToken(14);
    h.update(
        player,
        CapabilityUpdate::Set(
            buff,
            PermissionSource {
                block_capabilities: vec![flight],
                modifiers: MovementModifiers {
                    speed_multiplier: 0.5,
                    ..Default::default()
                },
                ..Default::default()
            },
        ),
    );
    h.tick();
    h.assert_speed(player, 0.2);

    h.step(player, h.ability("heavy"));
    h.assert_default_alive(player);
    assert!(!h.actor(player).has_capability(flight));
    h.assert_speed(player, 0.5);
    h.step(player, ActorEvent::Fly);
    h.assert_default_alive(player);

    h.update(player, CapabilityUpdate::Remove(buff));
    h.step(player, ActorEvent::Fly);
    h.assert_active(player, &["actor.movement.fly", "actor.action.none"]);
    assert!(h.actor(player).has_capability(flight));
    h.assert_speed(player, 1.0);
    h.step(player, ActorEvent::Land);
    h.assert_default_alive(player);
}

fn same_tick_timer_replacement(runtime: ActorRuntime) {
    let mut h = Harness::new(runtime);
    let player = h.spawn("player");
    h.step(player, h.custom("demo.timer", 0));
    h.assert_signals(player, &[]);
    assert_eq!(h.output().pending_timers(player), 2);

    h.tick(); // arm + 1; 15 ms rounds up to 2 ticks.
    h.assert_signals(player, &[]);
    h.tick(); // arm + 2; A cancels the original B and schedules a new B.
    h.assert_signals(player, &[1]); // 2 = obsolete B; 3 here = new B fired too early.
    assert_eq!(h.output().pending_timers(player), 1);

    for _ in 0..3 {
        h.tick();
        h.assert_signals(player, &[]);
    }
    h.tick(); // A + 4; 35 ms rounds up to 4 ticks.
    h.assert_signals(player, &[3]);
    assert_eq!(h.output().pending_timers(player), 0);
    h.tick();
    h.assert_signals(player, &[]);
    h.assert_default_alive(player);
}

fn timer_deadlines_and_tie_order(runtime: ActorRuntime) {
    let mut h = Harness::new(runtime);
    let player = h.spawn("player");
    h.step(player, h.custom("demo.timer", 4)); // Registration order: late, early, early-tie.
    h.assert_signals(player, &[]);
    h.tick();
    h.assert_signals(player, &[]);

    // Timers due now must run in schedule order before any ordinary message.
    h.step(player, h.custom("demo.timer", 3));
    h.assert_signals(player, &[5, 6, 3]);
    h.tick();
    h.assert_signals(player, &[]);
    h.tick();
    h.assert_signals(player, &[7]);
    h.tick();
    h.assert_signals(player, &[]);
}

fn deterministic_message_order_and_permission_priority(runtime: ActorRuntime) {
    let mut h = Harness::new(runtime);
    let player = h.spawn("player");
    let equipment = SourceToken(15);

    // Intentionally enqueue the Fly request first with a lower producer and sequence.
    h.ordered_event(
        player,
        ActorOrder {
            producer: 1,
            sequence: 90,
        },
        ActorEvent::Fly,
    );
    h.ordered_update(
        player,
        ActorOrder {
            producer: 2,
            sequence: 91,
        },
        CapabilityUpdate::Set(equipment, h.permit_flight()),
    );
    h.tick();
    h.assert_active(player, &["actor.movement.fly"]);
    h.step(player, ActorEvent::Land);

    h.ordered_event(
        player,
        ActorOrder {
            producer: 1,
            sequence: 92,
        },
        ActorEvent::Fly,
    );
    h.ordered_update(
        player,
        ActorOrder {
            producer: 2,
            sequence: 93,
        },
        CapabilityUpdate::Remove(equipment),
    );
    h.tick();
    h.assert_default_alive(player);
    h.assert_movement_effects(player, &[]);

    // Producer precedes sequence when comparing order keys.
    h.ordered_event(
        player,
        ActorOrder {
            producer: 2,
            sequence: 94,
        },
        ActorEvent::Stop,
    );
    h.ordered_event(
        player,
        ActorOrder {
            producer: 1,
            sequence: 100,
        },
        ActorEvent::Move,
    );
    h.tick();
    h.assert_default_alive(player);
    h.assert_movement_effects(player, &[MovementIntent::Run, MovementIntent::Idle]);

    // Within a producer, sequence (not arrival) determines the order.
    h.ordered_event(
        player,
        ActorOrder {
            producer: 1,
            sequence: 102,
        },
        ActorEvent::Stop,
    );
    h.ordered_event(
        player,
        ActorOrder {
            producer: 1,
            sequence: 101,
        },
        ActorEvent::Move,
    );
    h.tick();
    h.assert_default_alive(player);
    h.assert_movement_effects(player, &[MovementIntent::Run, MovementIntent::Idle]);
}

fn death_revive_and_stale_action_instance(runtime: ActorRuntime) {
    let mut h = Harness::new(runtime);
    let player = h.spawn("player");
    let flight = h.capability("flight");
    h.update(
        player,
        CapabilityUpdate::Set(SourceToken(16), h.permit_flight()),
    );
    h.event(player, ActorEvent::Move);
    h.event(player, h.custom("crouch", 0));
    h.event(player, h.ability("heavy"));
    h.step(player, h.custom("demo.timer", 4)); // Includes one timer due after revival.
    h.assert_signals(player, &[]);
    assert_eq!(h.output().pending_timers(player), 3);
    h.assert_active(
        player,
        &[
            "actor.movement.run",
            "actor.action.executing",
            "actor.posture.crouch",
        ],
    );
    assert_eq!(h.actor(player).movement(), MovementIntent::Run);
    let old = h.actor(player).action().unwrap();
    assert_eq!(old.ability, h.ability_id("heavy"));
    h.assert_speed(player, 0.32);
    assert!(!h.actor(player).has_capability(flight));

    h.step(player, ActorEvent::Die);
    assert_eq!(h.output().pending_timers(player), 0);
    h.assert_active(player, &["actor", "actor.dead"]);
    for alive_state in [
        "actor.alive",
        "actor.movement",
        "actor.action",
        "actor.posture",
    ] {
        assert!(
            !h.is_active(player, alive_state),
            "{alive_state} survived death"
        );
    }
    assert_eq!(h.actor(player).movement(), MovementIntent::Idle);
    assert_eq!(h.actor(player).action(), None);
    assert!(
        h.effects(player)
            .any(|effect| effect == ActorEffect::ActionStopped(old))
    );
    assert!(h.actor(player).has_capability(flight));
    h.assert_speed(player, 1.0);
    h.assert_signals(player, &[]);

    h.step(player, ActorEvent::Revive);
    h.assert_default_alive(player);
    h.assert_signals(player, &[]);
    h.step(player, h.ability("heavy"));
    let new = h.actor(player).action().unwrap();
    assert_eq!(new.ability, old.ability);
    assert_eq!(new.phase, AbilityPhase::Executing);
    assert_ne!(new.instance, old.instance);
    h.assert_signals(player, &[]);

    // The later timer would now reach actor.alive again if death didn't cancel it.
    h.step(player, h.ability("heavy"));
    h.assert_signals(player, &[]);
    h.assert_active(player, &["actor.action.none"]);
    assert_eq!(h.actor(player).action(), None);
    // The old action instance cannot be finished or reused through public events.
    assert_eq!(new.ability, old.ability);
}

fn actors_have_independent_events_and_permissions(runtime: ActorRuntime) {
    let mut h = Harness::new(runtime);
    let bird = h.spawn("bird");
    let fish = h.spawn("fish");
    let flight = h.capability("flight");
    h.assert_default_alive(bird);
    h.assert_default_alive(fish);
    assert!(!h.actor(fish).has_capability(h.capability("walk")));

    h.event(bird, ActorEvent::Move);
    h.event(fish, ActorEvent::Move);
    h.tick();
    h.assert_active(bird, &["actor.movement.run"]);
    h.assert_default_alive(fish);
    h.event(bird, ActorEvent::Fly);
    h.event(fish, ActorEvent::Swim);
    h.event(bird, h.ability("attack"));
    h.event(fish, h.ability("attack"));
    h.tick();
    h.assert_active(bird, &["actor.movement.fly", "actor.action.executing"]);
    h.assert_active(fish, &["actor.movement.swim", "actor.action.none"]);
    assert_eq!(h.actor(fish).movement(), MovementIntent::Swim);
    h.step(fish, ActorEvent::LeaveWater);
    h.assert_default_alive(fish);
    h.assert_active(bird, &["actor.movement.fly", "actor.action.executing"]);

    // Same token value can mean different things for each Actor.
    let source = SourceToken(17);
    h.update(
        bird,
        CapabilityUpdate::Set(
            source,
            PermissionSource {
                block_capabilities: vec![flight],
                ..Default::default()
            },
        ),
    );
    h.update(fish, CapabilityUpdate::Set(source, h.permit_flight()));
    h.step(fish, ActorEvent::Fly);
    assert!(!h.actor(bird).has_capability(flight));
    assert!(h.actor(fish).has_capability(flight));
    h.assert_active(bird, &["actor.movement.idle", "actor.action.executing"]);
    h.assert_active(fish, &["actor.movement.fly", "actor.action.none"]);
}

fn shared_machine_keeps_1024_actors_independent(runtime: ActorRuntime) {
    let mut h = Harness::new(runtime);
    let actors: Vec<_> = (0..1024).map(|_| h.spawn("player")).collect();
    let token = SourceToken(18);
    let grant = h.permit_flight();
    let flight = h.capability("flight");
    let fly = h.state("actor.movement.fly");
    for (i, &entity) in actors.iter().enumerate() {
        if i % 2 == 0 {
            h.update(entity, CapabilityUpdate::Set(token, grant.clone()));
        }
        h.event(entity, ActorEvent::Fly);
    }
    h.tick();
    assert!(h.output().diagnostics().is_empty());
    for (i, &entity) in actors.iter().enumerate() {
        let actor = h.actor(entity);
        assert_eq!(actor.has_capability(flight), i % 2 == 0, "actor {i}");
        assert_eq!(actor.is_active(h.runtime(), fly), i % 2 == 0, "actor {i}");
    }

    // Reusing a token across actors must not couple their grants or fallbacks.
    for &entity in actors.iter().step_by(4) {
        h.update(entity, CapabilityUpdate::Remove(token));
    }
    h.tick();
    assert!(h.output().diagnostics().is_empty());
    for (i, &entity) in actors.iter().enumerate() {
        let actor = h.actor(entity);
        let retains_flight = i % 4 == 2;
        assert_eq!(actor.has_capability(flight), retains_flight, "actor {i}");
        assert_eq!(
            actor.is_active(h.runtime(), fly),
            retains_flight,
            "actor {i}"
        );
        let intent = if retains_flight {
            MovementIntent::Fly
        } else {
            MovementIntent::Idle
        };
        assert_eq!(actor.movement(), intent, "actor {i}");
    }
}

fn cancel_ability_stops_channel_and_is_noop_when_idle(runtime: ActorRuntime) {
    let mut h = Harness::new(runtime);
    let player = h.spawn("player");
    h.assert_default_alive(player);

    // Canceling without an active action is a harmless no-op.
    h.step(player, ActorEvent::CancelAbility);
    h.assert_default_alive(player);
    assert!(h.effects(player).next().is_none());
    assert!(h.output().diagnostics().is_empty());

    h.step(player, h.ability("attack"));
    let attack = h.actor(player).action().expect("attack started");
    assert_eq!(attack.ability, h.ability_id("attack"));
    assert_eq!(attack.phase, AbilityPhase::Executing);
    h.assert_active(player, &["actor.action.executing"]);

    // Canceling runs the normal ability.finish cleanup and stops the channel.
    h.step(player, ActorEvent::CancelAbility);
    h.assert_default_alive(player);
    assert_eq!(
        h.effects(player).collect::<Vec<_>>(),
        [ActorEffect::ActionStopped(attack)]
    );
    assert!(h.output().diagnostics().is_empty());

    // A second cancel while idle remains harmless.
    h.tick();
    h.assert_default_alive(player);
    assert!(h.effects(player).next().is_none());
    assert!(h.output().diagnostics().is_empty());
}

fn ability_introspection_accessors_report_demo_policy(runtime: ActorRuntime) {
    let h = Harness::new(runtime);
    let attack = h.ability_id("attack");
    let heavy = h.ability_id("heavy");
    let attack_capability = h.capability("attack");
    let heavy_capability = h.capability("heavy_attack");

    let attack_requires = [attack_capability];
    assert_eq!(
        h.runtime().ability_requires(attack),
        Some(attack_requires.as_slice())
    );
    let heavy_requires = [attack_capability, heavy_capability];
    assert_eq!(
        h.runtime().ability_requires(heavy),
        Some(heavy_requires.as_slice())
    );
    // Both demo abilities are zero-duration channels.
    assert!(h.runtime().ability_repeat_allowed(attack));
    assert!(h.runtime().ability_repeat_allowed(heavy));
}

macro_rules! scenario_tests {
    ($build:ident; $($scenario:ident),+ $(,)?) => {
        $(
            #[test]
            fn $scenario() {
                super::$scenario(super::$build());
            }
        )+
    };
}

// Each scenario receives a fresh runtime and resolves all IDs by stable name.
// A JSON test module can use the same list with a different build function.
macro_rules! runtime_suite {
    ($module:ident, $build:ident) => {
        mod $module {
            scenario_tests!($build;
                orthogonal_run_attack,
                one_update_revokes_two_regions_but_retains_posture,
                heavy_and_buff_release_only_their_own_constraints,
                same_tick_timer_replacement,
                timer_deadlines_and_tie_order,
                deterministic_message_order_and_permission_priority,
                death_revive_and_stale_action_instance,
                actors_have_independent_events_and_permissions,
                shared_machine_keeps_1024_actors_independent,
                cancel_ability_stops_channel_and_is_noop_when_idle,
                ability_introspection_accessors_report_demo_policy,
            );
        }
    };
}

fn typed_runtime() -> ActorRuntime {
    prototype().expect("the typed Actor chart compiles")
}

#[test]
fn cancel_cast_ability_during_preparation_stops_without_executing() {
    use actor_runtime::{
        AbilityBuilder, AbilitySpec, AbilityTemplate, ActorBuilder, ArchetypeBuilder, StateBuilder,
        TransitionBuilder,
    };

    let spec = AbilitySpec {
        template: AbilityTemplate::Cast,
        preparation: Duration::from_millis(50),
        execution: Duration::from_millis(20),
        recovery: Duration::from_millis(10),
    };
    let mut builder = ActorBuilder::new("actor");
    for event in [
        "ability.request",
        "ability.phase",
        "ability.finish",
        "actor.die",
        "actor.revive",
    ] {
        builder = builder.event(event);
    }
    let runtime = builder
        .ability(AbilityBuilder::new("cast", spec))
        .state(StateBuilder::compound("actor", "actor.alive"))
        .state(StateBuilder::parallel("actor.alive").parent("actor"))
        .state(StateBuilder::atomic("actor.dead").parent("actor"))
        .state(StateBuilder::compound("actor.action", "actor.action.none").parent("actor.alive"))
        .state(StateBuilder::atomic("actor.action.none").parent("actor.action"))
        .state(
            StateBuilder::atomic("actor.action.executing")
                .parent("actor.action")
                .fallback("actor.action.none")
                .executes_ability(true),
        )
        .transition(
            TransitionBuilder::event("actor.die", "actor.alive", "actor.die").target("actor.dead"),
        )
        .transition(
            TransitionBuilder::event("actor.revive", "actor.dead", "actor.revive")
                .target("actor.alive"),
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
        .archetype(ArchetypeBuilder::new("actor").grant_states(["actor.action.executing"]))
        .build()
        .expect("cast runtime builds");

    let mut h = Harness::new(runtime);
    let actor = h.spawn("actor");
    h.step(actor, h.ability("cast"));
    let preparing = h.actor(actor).action().expect("cast started");
    assert_eq!(preparing.phase, AbilityPhase::Preparing);
    h.assert_active(actor, &["actor.action.executing"]);
    assert_eq!(h.output().pending_timers(actor), 1);

    h.step(actor, ActorEvent::CancelAbility);
    h.assert_active(actor, &["actor.action.none"]);
    assert_eq!(h.actor(actor).action(), None);
    assert_eq!(h.output().pending_timers(actor), 0);
    assert_eq!(
        h.effects(actor).collect::<Vec<_>>(),
        [ActorEffect::ActionStopped(preparing)]
    );
    assert!(
        !h.effects(actor)
            .any(|effect| matches!(effect, ActorEffect::ActionExecuted(_)))
    );
    assert!(h.output().diagnostics().is_empty());
}

#[cfg(feature = "assets-json")]
fn json_runtime() -> ActorRuntime {
    let manifest =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/demo/manifest.json");
    actor_runtime::load_actor_runtime(manifest, &actor_runtime::CallbackRegistry::demo())
        .expect("the JSON Actor chart compiles")
}

runtime_suite!(typed, typed_runtime);
#[cfg(feature = "assets-json")]
runtime_suite!(json, json_runtime);

#[cfg(feature = "perf-sections")]
#[test]
fn section_timing_attributes_transitions_and_due_timers() {
    let runtime = prototype().expect("the typed Actor chart compiles");
    let mut h = Harness::new(runtime);
    let actors = (0..16).map(|_| h.spawn("player")).collect::<Vec<_>>();
    for &entity in &actors {
        h.event(entity, ActorEvent::Move);
    }
    h.tick();
    assert!(h.output().diagnostics().is_empty());

    let sections = h.output().sections();
    assert!(sections.step > Duration::ZERO, "{sections:?}");
    assert!(sections.kernel >= sections.step + sections.config + sections.capture);
    assert_eq!(sections.timer_consume, Duration::ZERO);
    for &entity in &actors {
        h.assert_movement_effects(entity, &[MovementIntent::Run]);
    }

    let arm = h.custom("demo.timer", 4);
    for &entity in &actors {
        h.event(entity, arm);
    }
    h.tick(); // Arm the timers without consuming any.
    assert_eq!(h.output().sections().timer_consume, Duration::ZERO);
    h.tick(); // One tick before expiry.
    assert_eq!(h.output().sections().timer_consume, Duration::ZERO);
    h.tick(); // Two timers per actor expire at this deadline.
    for entity in actors {
        h.assert_signals(entity, &[5, 6]);
    }
    assert!(h.output().diagnostics().is_empty());
    let sections = h.output().sections();
    assert!(sections.timer_consume > Duration::ZERO, "{sections:?}");
    assert!(sections.kernel >= sections.step + sections.timer_consume);
}
