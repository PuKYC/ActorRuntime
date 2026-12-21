use std::time::Duration;

use bevy::prelude::*;

use plusthree::{Effects, Outcome};
use super::inbox::{Inbox, Work};
use super::lifecycle::{ACTOR_DETACHED, RUNTIME_DISCARDED, spawn_actor_with};
use super::reconcile::deadline;
use super::*;
use crate::{
    AbilityId, AbilitySpec, AbilityTemplate, ActionArgs, ActionIntent, ActionWriter, ActorEffect,
    ActorEvent, ActorRuntime, CapabilityId, EventId, MovementIntent, MovementModifiers,
    PermissionSource, SourceToken, StateKey,
    abilities::AbilityDef,
    adapter::{Kernel, KernelEvent},
    graph::{Definition, EventMatch, StateDef, StateKind, TransitionDef, Trigger, compile},
    prototype,
};

mod ability_templates;
mod lifecycle;

    fn app(runtime: ActorRuntime) -> App {
        let mut app = App::new();
        app.insert_resource(runtime)
            .insert_resource(RuntimeSettings {
                fixed_timestep: Duration::from_millis(10),
                ..Default::default()
            })
            .add_plugins(ActorRuntimePlugin);
        app
    }

    fn spawn(world: &mut World, name: &str) -> Entity {
        let id = world.resource::<ActorRuntime>().archetype_id(name).unwrap();
        spawn_actor(world, id).unwrap()
    }

    fn fixed(app: &mut App) {
        app.world_mut().run_schedule(FixedUpdate);
    }

    fn order(sequence: u64) -> ActorOrder {
        ActorOrder {
            producer: 0,
            sequence,
        }
    }

    fn event(app: &mut App, target: Entity, sequence: u64, event: ActorEvent) {
        app.world_mut().write_message(ActorMessage {
            target,
            order: order(sequence),
            event,
        });
    }

    fn source(app: &mut App, target: Entity, sequence: u64, source: PermissionSource) {
        app.world_mut().write_message(CapabilityMessage {
            target,
            order: order(sequence),
            update: CapabilityUpdate::Set(SourceToken(0), source),
        });
    }

    #[test]
    fn last_preserves_messages_and_effect_feedback_runs_next_tick() {
        fn feedback(effects: Res<ActorEffects>, mut events: MessageWriter<ActorMessage>) {
            for &(target, effect) in effects.effects() {
                if effect == ActorEffect::Movement(MovementIntent::Run) {
                    events.write(ActorMessage {
                        target,
                        order: order(2),
                        event: ActorEvent::Stop,
                    });
                }
            }
        }

        let mut app = app(prototype().unwrap());
        app.add_systems(FixedUpdate, feedback.in_set(ActorSet::ApplyEffects));
        let player = spawn(app.world_mut(), "player");
        event(&mut app, player, 1, ActorEvent::Move);
        source(
            &mut app,
            player,
            1,
            PermissionSource {
                modifiers: MovementModifiers {
                    speed_multiplier: 0.5,
                    movement_locked: false,
                },
                ..Default::default()
            },
        );
        for _ in 0..5 {
            app.update(); // No TimePlugin, hence no fixed tick.
        }
        assert_eq!(app.world().resource::<ActorEffects>().tick(), 0);
        assert!(app.world().resource::<Messages<ActorMessage>>().is_empty());
        assert!(
            app.world()
                .resource::<Messages<CapabilityMessage>>()
                .is_empty()
        );

        fixed(&mut app);
        let actor = app.world().get::<ActorInstance>(player).unwrap();
        assert_eq!(actor.movement(), MovementIntent::Run);
        assert_eq!(actor.modifiers().speed_multiplier, 0.5);
        assert_eq!(
            app.world().resource::<ActorEffects>().effects(),
            &[(player, ActorEffect::Movement(MovementIntent::Run))]
        );
        for _ in 0..5 {
            app.update();
        }
        fixed(&mut app);
        assert_eq!(
            app.world().get::<ActorInstance>(player).unwrap().movement(),
            MovementIntent::Idle
        );
        assert_eq!(
            app.world().resource::<ActorEffects>().effects(),
            &[(player, ActorEffect::Movement(MovementIntent::Idle))]
        );
        fixed(&mut app);
        assert!(app.world().resource::<ActorEffects>().effects().is_empty());
    }

    #[test]
    fn duplicate_order_groups_cannot_select_an_arrival_order_winner() {
        for reverse in [false, true] {
            let mut app = app(prototype().unwrap());
            let player = spawn(app.world_mut(), "player");
            let walk = app
                .world()
                .resource::<ActorRuntime>()
                .capability_id("walk")
                .unwrap();
            let mut repeated_events = [ActorEvent::Stop, ActorEvent::Die];
            let mut repeated_sources = [
                PermissionSource {
                    block_capabilities: vec![walk],
                    ..Default::default()
                },
                PermissionSource::default(),
            ];
            if reverse {
                repeated_events.reverse();
                repeated_sources.reverse();
            }
            for candidate in repeated_events {
                event(&mut app, player, 0, candidate);
            }
            for candidate in repeated_sources {
                source(&mut app, player, 1, candidate);
            }
            // Same order as the rejected capability group, but a distinct phase.
            event(&mut app, player, 1, ActorEvent::Move);
            fixed(&mut app);
            let actor = app.world().get::<ActorInstance>(player).unwrap();
            assert_eq!(actor.movement(), MovementIntent::Run);
            assert!(actor.has_capability(walk));
            assert_eq!(actor.fault(), None);
            let diagnostics = app.world().resource::<ActorEffects>().diagnostics();
            assert_eq!(diagnostics.len(), 2);
            assert!(
                diagnostics
                    .iter()
                    .all(|(entity, detail)| *entity == player && detail.contains("duplicate"))
            );
        }
    }

    #[test]
    fn removed_and_overloaded_actors_lose_their_live_timers() {
        let mut app = app(prototype().unwrap());
        app.world_mut()
            .resource_mut::<RuntimeSettings>()
            .max_events_per_entity = 1;
        let removed = spawn(app.world_mut(), "player");
        let overloaded = spawn(app.world_mut(), "player");
        let probe = app
            .world()
            .resource::<ActorRuntime>()
            .custom_event("demo.timer", 4)
            .unwrap();
        event(&mut app, removed, 0, probe);
        event(&mut app, overloaded, 0, probe);
        fixed(&mut app);
        assert!(
            app.world()
                .resource::<ActorEffects>()
                .pending_timers(removed)
                > 0
        );
        assert!(
            app.world()
                .resource::<ActorEffects>()
                .pending_timers(overloaded)
                > 0
        );

        assert!(app.world_mut().despawn(removed));
        assert_eq!(
            app.world()
                .resource::<ActorEffects>()
                .pending_timers(removed),
            0
        );
        let other = spawn(app.world_mut(), "player");
        let attack = app
            .world()
            .resource::<ActorRuntime>()
            .request_ability("attack")
            .unwrap();
        event(&mut app, removed, 1, ActorEvent::Die);
        event(&mut app, overloaded, 1, ActorEvent::Move);
        event(&mut app, overloaded, 2, attack);
        event(&mut app, other, 1, ActorEvent::Move);
        fixed(&mut app);

        let actor = app.world().get::<ActorInstance>(overloaded).unwrap();
        assert_eq!(actor.fault(), Some("per-actor event limit exceeded"));
        assert_eq!(actor.movement(), MovementIntent::Idle);
        let output = app.world().resource::<ActorEffects>();
        assert_eq!(output.pending_timers(overloaded), 0);
        assert_eq!(
            output.effects(),
            &[(other, ActorEffect::Movement(MovementIntent::Run))]
        );
        for _ in 0..5 {
            fixed(&mut app);
            assert!(app.world().resource::<ActorEffects>().effects().is_empty());
        }
    }

    fn coordination_probe() -> ActorRuntime {
        const ROOT: StateKey = StateKey(0);
        const ALIVE: StateKey = StateKey(1);
        const DEAD: StateKey = StateKey(2);
        const LEFT: StateKey = StateKey(3);
        const LEFT_IDLE: StateKey = StateKey(4);
        const LEFT_BUSY: StateKey = StateKey(5);
        const RIGHT: StateKey = StateKey(6);
        const RIGHT_IDLE: StateKey = StateKey(7);
        const RIGHT_BUSY: StateKey = StateKey(8);
        const PULSE: EventId = EventId(2);
        const LEFT_CAP: CapabilityId = CapabilityId(0);
        const RIGHT_CAP: CapabilityId = CapabilityId(1);

        fn state(name: &str, parent: Option<StateKey>, kind: StateKind) -> StateDef {
            StateDef {
                name: name.into(),
                parent,
                kind,
                requires: vec![],
                blocks: vec![],
                modifiers: MovementModifiers::default(),
                entry: vec![],
                exit: vec![],
                fallback: None,
                executes_ability: false,
            }
        }
        fn transition(
            name: &str,
            source: StateKey,
            target: Option<StateKey>,
            trigger: Trigger,
        ) -> TransitionDef {
            TransitionDef {
                name: name.into(),
                source,
                target,
                trigger,
                priority: 0,
                guard: None,
                actions: vec![],
            }
        }
        fn default_entry(
            _: &ActionArgs<'_>,
            writer: &mut ActionWriter<'_, '_>,
        ) -> Result<(), &'static str> {
            writer.movement(MovementIntent::Swim);
            writer.schedule(
                "pulse",
                Duration::ZERO,
                ActorEvent::Custom {
                    id: PULSE,
                    payload: 0,
                },
            )
        }
        fn busy_entry(
            _: &ActionArgs<'_>,
            writer: &mut ActionWriter<'_, '_>,
        ) -> Result<(), &'static str> {
            writer.movement(MovementIntent::Run);
            writer.start_ability(AbilityId(0))?;
            writer.signal(2);
            Ok(())
        }
        fn pulse(
            _: &ActionArgs<'_>,
            writer: &mut ActionWriter<'_, '_>,
        ) -> Result<(), &'static str> {
            writer.signal(1);
            Ok(())
        }

        use StateKind::{Atomic, Compound, Parallel};
        compile(Definition {
            machine_id: "probe".into(),
            capabilities: ["left", "right"].map(str::to_owned).to_vec(),
            abilities: vec![(
                "attack".into(),
                AbilityDef {
                    spec: AbilitySpec {
                        template: AbilityTemplate::Channel,
                        preparation: Duration::ZERO,
                        execution: Duration::ZERO,
                        recovery: Duration::ZERO,
                    },
                    requires: vec![],
                    blocks: vec![],
                    modifiers: MovementModifiers::default(),
                },
            )],
            events: ["actor.die", "actor.revive", "pulse"]
                .map(str::to_owned)
                .to_vec(),
            states: vec![
                state("probe", None, Compound { initial: ALIVE }),
                state("probe.alive", Some(ROOT), Parallel),
                state("probe.dead", Some(ROOT), Atomic),
                state("left", Some(ALIVE), Compound { initial: LEFT_IDLE }),
                StateDef {
                    entry: vec![default_entry],
                    ..state("left.idle", Some(LEFT), Atomic)
                },
                StateDef {
                    requires: vec![LEFT_CAP],
                    blocks: vec![RIGHT_CAP],
                    fallback: Some(LEFT_IDLE),
                    entry: vec![busy_entry],
                    modifiers: MovementModifiers {
                        speed_multiplier: 0.25,
                        movement_locked: false,
                    },
                    ..state("left.busy", Some(LEFT), Atomic)
                },
                state(
                    "right",
                    Some(ALIVE),
                    Compound {
                        initial: RIGHT_IDLE,
                    },
                ),
                state("right.idle", Some(RIGHT), Atomic),
                StateDef {
                    requires: vec![RIGHT_CAP],
                    blocks: vec![LEFT_CAP],
                    fallback: Some(RIGHT_IDLE),
                    ..state("right.busy", Some(RIGHT), Atomic)
                },
            ],
            transitions: vec![
                transition(
                    "die",
                    ALIVE,
                    Some(DEAD),
                    Trigger::Event(EventMatch::named(EventId(0), "actor.die").unwrap()),
                ),
                transition(
                    "revive",
                    DEAD,
                    Some(ALIVE),
                    Trigger::Event(EventMatch::named(EventId(1), "actor.revive").unwrap()),
                ),
                transition("left.always", LEFT_IDLE, Some(LEFT_BUSY), Trigger::Always),
                transition(
                    "right.always",
                    RIGHT_IDLE,
                    Some(RIGHT_BUSY),
                    Trigger::Always,
                ),
                TransitionDef {
                    actions: vec![pulse],
                    ..transition(
                        "pulse",
                        ALIVE,
                        None,
                        Trigger::Event(EventMatch::Custom(PULSE)),
                    )
                },
            ],
            archetypes: vec![(
                "probe".into(),
                PermissionSource {
                    grant_states: vec![LEFT_BUSY, RIGHT_BUSY],
                    ..Default::default()
                },
            )],
        })
        .unwrap()
    }

    #[test]
    fn permission_feedback_loop_isolates_only_the_unstable_actor() {
        let mut app = app(coordination_probe());
        let unstable = spawn(app.world_mut(), "probe");
        let other = spawn(app.world_mut(), "probe");
        assert_eq!(
            app.world()
                .resource::<ActorEffects>()
                .pending_timers(unstable),
            1
        );
        // Both eventless transitions become legal together, then block each
        // other. Fallback removes the blocks and the same cycle runs again.
        source(
            &mut app,
            unstable,
            0,
            PermissionSource {
                grant_capabilities: vec![CapabilityId(0), CapabilityId(1)],
                ..Default::default()
            },
        );
        fixed(&mut app);

        let actor = app.world().get::<ActorInstance>(unstable).unwrap();
        assert_eq!(
            actor.fault(),
            Some("permission coordination round limit exceeded")
        );
        assert_eq!(actor.action(), None);
        assert_eq!(actor.movement(), MovementIntent::Idle);
        assert_eq!(actor.modifiers(), MovementModifiers::default());
        assert!(!actor.has_capability(CapabilityId(0)));
        assert!(!actor.is_active(app.world().resource::<ActorRuntime>(), StateKey(4)));
        let output = app.world().resource::<ActorEffects>();
        assert_eq!(output.pending_timers(unstable), 0);
        assert_eq!(
            output.effects(),
            &[
                (other, ActorEffect::Movement(MovementIntent::Swim)),
                (other, ActorEffect::Signal(1))
            ]
        );
        assert_eq!(
            output.diagnostics(),
            &[(
                unstable,
                "permission coordination round limit exceeded".into()
            )]
        );
        assert_eq!(
            app.world().get::<ActorInstance>(other).unwrap().fault(),
            None
        );
    }

    #[test]
    fn an_actor_spawned_in_collect_cannot_fire_until_the_next_tick() {
        let mut app = app(coordination_probe());
        let mut spawned = false;
        app.add_systems(
            FixedUpdate,
            (move |world: &mut World| {
                if !spawned {
                    spawn(world, "probe");
                    spawned = true;
                }
            })
            .in_set(ActorSet::Collect),
        );
        fixed(&mut app);
        let world = app.world_mut();
        let entity = world
            .query_filtered::<Entity, With<ActorInstance>>()
            .single(world)
            .unwrap();
        let output = world.resource::<ActorEffects>();
        assert_eq!(output.tick(), 1);
        assert_eq!(output.pending_timers(entity), 1);
        assert!(output.effects().is_empty());
        fixed(&mut app);
        let output = app.world().resource::<ActorEffects>();
        assert_eq!(output.pending_timers(entity), 0);
        assert_eq!(
            output.effects(),
            &[
                (entity, ActorEffect::Movement(MovementIntent::Swim)),
                (entity, ActorEffect::Signal(1))
            ]
        );
    }

    #[test]
    fn timer_deadline_rounds_up_and_is_never_due_this_tick() {
        let step = Duration::from_millis(10);
        assert_eq!(deadline(5, step, Duration::ZERO), Some(6));
        assert_eq!(deadline(5, step, step), Some(6));
        assert_eq!(deadline(5, step, step + Duration::from_nanos(1)), Some(7));
        assert_eq!(deadline(u64::MAX, step, step), None);
        assert_eq!(deadline(0, Duration::from_nanos(1), Duration::MAX), None);
    }
