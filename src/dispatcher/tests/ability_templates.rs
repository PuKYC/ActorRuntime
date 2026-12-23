use super::*;
use crate::{
    AbilityPhase, ActorRuntime,
    abilities::AbilityDef,
    graph::{Definition, EventMatch, StateDef, StateKind, TransitionDef, Trigger, compile},
};

const ROOT: StateKey = StateKey(0);
const ALIVE: StateKey = StateKey(1);
const DEAD: StateKey = StateKey(2);
const ACTION: StateKey = StateKey(3);
const NONE: StateKey = StateKey(4);
const EXECUTING: StateKey = StateKey(5);

fn spec(
    template: AbilityTemplate,
    preparation_ms: u64,
    execution_ms: u64,
    recovery_ms: u64,
) -> AbilitySpec {
    AbilitySpec {
        template,
        preparation: Duration::from_millis(preparation_ms),
        execution: Duration::from_millis(execution_ms),
        recovery: Duration::from_millis(recovery_ms),
    }
}

fn def(spec: AbilitySpec) -> AbilityDef {
    AbilityDef {
        spec,
        requires: Vec::new(),
        blocks: Vec::new(),
        modifiers: MovementModifiers::default(),
    }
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
        executes_ability: false,
    }
}

fn transition(
    name: &str,
    source: StateKey,
    target: Option<StateKey>,
    event: EventId,
    event_name: &str,
) -> TransitionDef {
    TransitionDef {
        name: name.into(),
        source,
        target,
        trigger: Trigger::Event(EventMatch::named(event, event_name).unwrap()),
        priority: 0,
        guard: None,
        actions: Vec::new(),
    }
}

fn ability_runtime(abilities: Vec<(&str, AbilityDef)>) -> ActorRuntime {
    let capabilities: Vec<String> = ["focus", "fly"].map(str::to_owned).to_vec();
    use StateKind::{Atomic, Compound, Parallel};
    compile(Definition {
        machine_id: "probe".into(),
        #[cfg(feature = "ability-gameplay")]
        gameplay_abilities: Vec::new(),
        capabilities,
        abilities: abilities
            .into_iter()
            .map(|(name, def)| (name.into(), def))
            .collect(),
        events: [
            "actor.die",
            "actor.revive",
            "ability.request",
            "ability.phase",
            "ability.finish",
        ]
        .map(str::to_owned)
        .to_vec(),
        states: vec![
            state("probe", None, Compound { initial: ALIVE }),
            state("probe.alive", Some(ROOT), Parallel),
            state("probe.dead", Some(ROOT), Atomic),
            state("probe.action", Some(ALIVE), Compound { initial: NONE }),
            state("probe.action.none", Some(ACTION), Atomic),
            StateDef {
                executes_ability: true,
                fallback: Some(NONE),
                ..state("probe.action.executing", Some(ACTION), Atomic)
            },
        ],
        transitions: vec![
            transition("die", ALIVE, Some(DEAD), EventId(0), "actor.die"),
            transition("revive", DEAD, Some(ALIVE), EventId(1), "actor.revive"),
            transition(
                "ability.start",
                NONE,
                Some(EXECUTING),
                EventId(2),
                "ability.request",
            ),
            transition(
                "ability.repeat",
                EXECUTING,
                None,
                EventId(2),
                "ability.request",
            ),
            transition(
                "ability.phase",
                EXECUTING,
                None,
                EventId(3),
                "ability.phase",
            ),
            transition(
                "ability.finish",
                EXECUTING,
                Some(NONE),
                EventId(4),
                "ability.finish",
            ),
        ],
        archetypes: vec![(
            "actor".into(),
            PermissionSource {
                grant_states: vec![EXECUTING],
                ..Default::default()
            },
        )],
        #[cfg(feature = "attributes")]
        attributes: Default::default(),
        #[cfg(feature = "tags")]
        tags: Default::default(),
        #[cfg(feature = "effects")]
        effects: Default::default(),
    })
    .unwrap()
}

fn request(app: &mut App, target: Entity, sequence: u64, name: &str) {
    let request = app
        .world()
        .resource::<ActorRuntime>()
        .request_ability(name)
        .unwrap();
    event(app, target, sequence, request);
}

fn action(app: &App, target: Entity) -> Option<ActionIntent> {
    let actor = app.world().get::<ActorInstance>(target).unwrap();
    assert_eq!(actor.fault(), None);
    actor.action()
}

fn phase(app: &App, target: Entity) -> Option<AbilityPhase> {
    action(app, target).map(|action| action.phase)
}

fn assert_state(app: &App, target: Entity, executing: bool) {
    let runtime = app.world().resource::<ActorRuntime>();
    let actor = app.world().get::<ActorInstance>(target).unwrap();
    assert_eq!(actor.is_active(runtime, EXECUTING), executing);
    assert_eq!(actor.is_active(runtime, NONE), !executing);
}

fn pending(app: &App, target: Entity) -> usize {
    app.world()
        .resource::<ActorEffects>()
        .pending_timers(target)
}

fn effects(app: &App, target: Entity) -> Vec<ActorEffect> {
    app.world()
        .resource::<ActorEffects>()
        .effects()
        .iter()
        .filter(|(entity, _)| *entity == target)
        .map(|(_, effect)| *effect)
        .collect()
}

#[test]
fn instant_ability_finishes_within_one_tick() {
    let mut app = app(ability_runtime(vec![(
        "instant",
        def(spec(AbilityTemplate::Instant, 0, 0, 0)),
    )]));
    let actor = spawn(app.world_mut(), "actor");
    request(&mut app, actor, 1, "instant");
    fixed(&mut app);
    assert_eq!(phase(&app, actor), None);
    assert_state(&app, actor, false);
    assert_eq!(pending(&app, actor), 0);
    let observed = effects(&app, actor);
    assert_eq!(observed.len(), 3, "{observed:?}");
    let ActorEffect::ActionStarted(started) = observed[0] else {
        panic!("expected ActionStarted, got {:?}", observed[0]);
    };
    assert_eq!(started.phase, AbilityPhase::Executing);
    assert_eq!(observed[1], ActorEffect::ActionExecuted(started));
    assert_eq!(observed[2], ActorEffect::ActionStopped(started));
}

#[test]
fn cast_progresses_through_timed_phases() {
    let mut app = app(ability_runtime(vec![(
        "cast",
        def(spec(AbilityTemplate::Cast, 10, 20, 10)),
    )]));
    let actor = spawn(app.world_mut(), "actor");
    request(&mut app, actor, 1, "cast");
    fixed(&mut app);
    assert_eq!(phase(&app, actor), Some(AbilityPhase::Preparing));
    assert_eq!(pending(&app, actor), 1);
    let observed = effects(&app, actor);
    assert_eq!(observed.len(), 1, "{observed:?}");
    let ActorEffect::ActionStarted(preparing) = observed[0] else {
        panic!("expected ActionStarted, got {:?}", observed[0]);
    };
    assert_eq!(preparing.phase, AbilityPhase::Preparing);

    fixed(&mut app);
    assert_eq!(phase(&app, actor), Some(AbilityPhase::Executing));
    assert_eq!(pending(&app, actor), 1);
    let executing = ActionIntent {
        phase: AbilityPhase::Executing,
        ..preparing
    };
    assert_eq!(
        effects(&app, actor),
        [
            ActorEffect::ActionPhaseChanged(executing),
            ActorEffect::ActionExecuted(executing),
        ]
    );

    fixed(&mut app);
    assert_eq!(phase(&app, actor), Some(AbilityPhase::Executing));
    assert!(effects(&app, actor).is_empty());

    fixed(&mut app);
    assert_eq!(phase(&app, actor), Some(AbilityPhase::Recovering));
    assert_eq!(pending(&app, actor), 1);
    let recovering = ActionIntent {
        phase: AbilityPhase::Recovering,
        ..preparing
    };
    assert_eq!(
        effects(&app, actor),
        [ActorEffect::ActionPhaseChanged(recovering)]
    );

    fixed(&mut app);
    assert_eq!(phase(&app, actor), None);
    assert_state(&app, actor, false);
    assert_eq!(pending(&app, actor), 0);
    assert_eq!(
        effects(&app, actor),
        [ActorEffect::ActionStopped(recovering)]
    );
}

#[test]
fn interrupting_before_execution_stops_without_executing() {
    let mut app = app(ability_runtime(vec![(
        "cast",
        def(spec(AbilityTemplate::Cast, 50, 20, 10)),
    )]));
    let actor = spawn(app.world_mut(), "actor");
    request(&mut app, actor, 1, "cast");
    fixed(&mut app);
    let preparing = action(&app, actor).unwrap();
    assert_eq!(preparing.phase, AbilityPhase::Preparing);
    assert_eq!(
        effects(&app, actor),
        [ActorEffect::ActionStarted(preparing)]
    );

    event(&mut app, actor, 2, ActorEvent::Die);
    fixed(&mut app);
    assert_eq!(action(&app, actor), None);
    assert_eq!(
        effects(&app, actor),
        [ActorEffect::ActionStopped(preparing)]
    );
    assert_eq!(pending(&app, actor), 0);
}

#[test]
fn charge_releases_on_repeat_and_ignores_extra_repeat() {
    let mut app = app(ability_runtime(vec![(
        "charge",
        def(spec(AbilityTemplate::Charge, 50, 20, 10)),
    )]));
    let actor = spawn(app.world_mut(), "actor");
    request(&mut app, actor, 1, "charge");
    fixed(&mut app);
    assert_eq!(phase(&app, actor), Some(AbilityPhase::Preparing));

    // Repeating during preparation cancels the preparation timer and starts
    // the execution phase immediately.
    request(&mut app, actor, 2, "charge");
    fixed(&mut app);
    assert_eq!(phase(&app, actor), Some(AbilityPhase::Executing));
    assert_eq!(pending(&app, actor), 1);
    let executing = action(&app, actor).unwrap();
    assert_eq!(
        effects(&app, actor),
        [
            ActorEffect::ActionPhaseChanged(executing),
            ActorEffect::ActionExecuted(executing),
        ]
    );

    // A repeat during execution is not a valid release point for Charge.
    request(&mut app, actor, 3, "charge");
    fixed(&mut app);
    assert_eq!(phase(&app, actor), Some(AbilityPhase::Executing));
    assert_eq!(pending(&app, actor), 1);
    assert!(effects(&app, actor).is_empty());

    // Execution expires into recovery; a repeat while recovering is ignored.
    request(&mut app, actor, 4, "charge");
    fixed(&mut app);
    assert_eq!(phase(&app, actor), Some(AbilityPhase::Recovering));
    assert_eq!(pending(&app, actor), 1);

    fixed(&mut app);
    assert_eq!(phase(&app, actor), None);
    assert_state(&app, actor, false);
    assert_eq!(pending(&app, actor), 0);
}

#[test]
fn channel_and_toggle_stay_active_until_repeat_closes_them() {
    let mut app = app(ability_runtime(vec![
        ("channel", def(spec(AbilityTemplate::Channel, 0, 0, 10))),
        ("toggle", def(spec(AbilityTemplate::Toggle, 0, 0, 10))),
    ]));
    let channel_actor = spawn(app.world_mut(), "actor");
    let toggle_actor = spawn(app.world_mut(), "actor");

    request(&mut app, channel_actor, 1, "channel");
    request(&mut app, toggle_actor, 1, "toggle");
    fixed(&mut app);
    assert_eq!(phase(&app, channel_actor), Some(AbilityPhase::Executing));
    assert_eq!(phase(&app, toggle_actor), Some(AbilityPhase::Executing));
    assert_eq!(pending(&app, channel_actor), 0);
    assert_eq!(pending(&app, toggle_actor), 0);
    for target in [channel_actor, toggle_actor] {
        let executing = action(&app, target).unwrap();
        assert_eq!(
            effects(&app, target),
            [
                ActorEffect::ActionStarted(executing),
                ActorEffect::ActionExecuted(executing),
            ]
        );
    }

    // A different ability request cannot replace or close the active one.
    request(&mut app, channel_actor, 2, "toggle");
    fixed(&mut app);
    assert_eq!(phase(&app, channel_actor), Some(AbilityPhase::Executing));
    assert_eq!(action(&app, channel_actor).unwrap().ability.index(), 0);
    assert!(effects(&app, channel_actor).is_empty());

    request(&mut app, channel_actor, 3, "channel");
    request(&mut app, toggle_actor, 2, "toggle");
    fixed(&mut app);
    assert_eq!(phase(&app, channel_actor), Some(AbilityPhase::Recovering));
    assert_eq!(phase(&app, toggle_actor), Some(AbilityPhase::Recovering));
    assert_eq!(pending(&app, channel_actor), 1);
    assert_eq!(pending(&app, toggle_actor), 1);
    for target in [channel_actor, toggle_actor] {
        let recovering = action(&app, target).unwrap();
        assert_eq!(
            effects(&app, target),
            [ActorEffect::ActionPhaseChanged(recovering)]
        );
    }

    let recovering = [channel_actor, toggle_actor].map(|target| {
        let action = action(&app, target).unwrap();
        assert_eq!(action.phase, AbilityPhase::Recovering);
        action
    });

    fixed(&mut app);
    assert_eq!(phase(&app, channel_actor), None);
    assert_eq!(phase(&app, toggle_actor), None);
    assert_state(&app, channel_actor, false);
    assert_state(&app, toggle_actor, false);
    for (target, stopped) in [channel_actor, toggle_actor].into_iter().zip(recovering) {
        assert_eq!(effects(&app, target), [ActorEffect::ActionStopped(stopped)]);
    }
}

#[test]
fn zero_duration_phases_are_skipped() {
    let mut app = app(ability_runtime(vec![
        ("zero_cast", def(spec(AbilityTemplate::Cast, 0, 0, 0))),
        (
            "skip_preparation",
            def(spec(AbilityTemplate::Cast, 0, 10, 0)),
        ),
        ("zero_charge", def(spec(AbilityTemplate::Charge, 0, 0, 0))),
        (
            "indefinite_channel",
            def(spec(AbilityTemplate::Channel, 0, 0, 0)),
        ),
    ]));
    let zero_cast = spawn(app.world_mut(), "actor");
    let skip_preparation = spawn(app.world_mut(), "actor");
    let zero_charge = spawn(app.world_mut(), "actor");
    let indefinite_channel = spawn(app.world_mut(), "actor");

    request(&mut app, zero_cast, 1, "zero_cast");
    request(&mut app, skip_preparation, 1, "skip_preparation");
    request(&mut app, zero_charge, 1, "zero_charge");
    request(&mut app, indefinite_channel, 1, "indefinite_channel");
    fixed(&mut app);
    assert_eq!(phase(&app, zero_cast), None);
    let zero_events = effects(&app, zero_cast);
    assert_eq!(zero_events.len(), 4, "{zero_events:?}");
    let ActorEffect::ActionStarted(started) = zero_events[0] else {
        panic!("expected ActionStarted, got {:?}", zero_events[0]);
    };
    assert_eq!(started.phase, AbilityPhase::Executing);
    assert_eq!(zero_events[1], ActorEffect::ActionExecuted(started));
    let recovering = ActionIntent {
        phase: AbilityPhase::Recovering,
        ..started
    };
    assert_eq!(
        zero_events[2..],
        [
            ActorEffect::ActionPhaseChanged(recovering),
            ActorEffect::ActionStopped(recovering),
        ]
    );
    assert_eq!(phase(&app, zero_charge), None);
    assert_eq!(phase(&app, skip_preparation), Some(AbilityPhase::Executing));
    assert_eq!(
        phase(&app, indefinite_channel),
        Some(AbilityPhase::Executing)
    );
    assert_eq!(pending(&app, skip_preparation), 1);
    assert_eq!(pending(&app, indefinite_channel), 0);

    // Executing is skipped into a zero-length recovery, which finishes at once.
    fixed(&mut app);
    assert_eq!(phase(&app, skip_preparation), None);
    assert_state(&app, skip_preparation, false);
    assert_eq!(pending(&app, skip_preparation), 0);
    assert_eq!(
        phase(&app, indefinite_channel),
        Some(AbilityPhase::Executing)
    );
}

#[test]
fn stale_internal_events_cannot_finish_or_advance_a_new_instance() {
    let mut app = app(ability_runtime(vec![(
        "channel",
        def(spec(AbilityTemplate::Channel, 0, 0, 0)),
    )]));
    let actor = spawn(app.world_mut(), "actor");
    request(&mut app, actor, 1, "channel");
    fixed(&mut app);
    let old = action(&app, actor).unwrap();

    // Repeat closes the zero-recovery channel immediately.
    request(&mut app, actor, 2, "channel");
    fixed(&mut app);
    assert_eq!(action(&app, actor), None);

    request(&mut app, actor, 3, "channel");
    fixed(&mut app);
    let current = action(&app, actor).unwrap();
    assert_ne!(old.instance, current.instance);

    let mut snapshot = app
        .world()
        .get::<ActorInstance>(actor)
        .unwrap()
        .snapshot
        .clone()
        .unwrap();
    let runtime = app.world().resource::<ActorRuntime>();
    let mut effects = Effects::<Kernel>::default();
    for event in [
        KernelEvent::AbilityFinish(old.instance),
        KernelEvent::AbilityPhase {
            instance: old.instance,
            next: Some(AbilityPhase::Recovering),
        },
    ] {
        let outcome = runtime.machine.step(&mut snapshot, event, &mut effects);
        assert_eq!(outcome, Outcome::Unhandled);
        assert_eq!(snapshot.context().intents.action, Some(current));
    }
    effects.drain();
}

#[test]
fn revoking_ability_requirements_falls_back_and_releases_contributions() {
    let mut buff = def(spec(AbilityTemplate::Channel, 0, 0, 0));
    buff.requires = vec![CapabilityId(0)];
    buff.blocks = vec![CapabilityId(1)];
    buff.modifiers = MovementModifiers {
        speed_multiplier: 0.5,
        ..Default::default()
    };
    let runtime = compile(Definition {
        machine_id: "probe".into(),
        #[cfg(feature = "ability-gameplay")]
        gameplay_abilities: Vec::new(),
        capabilities: ["focus", "fly"].map(str::to_owned).to_vec(),
        abilities: vec![("buff".into(), buff)],
        events: [
            "actor.die",
            "actor.revive",
            "ability.request",
            "ability.phase",
            "ability.finish",
        ]
        .map(str::to_owned)
        .to_vec(),
        states: vec![
            state("probe", None, StateKind::Compound { initial: ALIVE }),
            state("probe.alive", Some(ROOT), StateKind::Parallel),
            state("probe.dead", Some(ROOT), StateKind::Atomic),
            state(
                "probe.action",
                Some(ALIVE),
                StateKind::Compound { initial: NONE },
            ),
            state("probe.action.none", Some(ACTION), StateKind::Atomic),
            StateDef {
                executes_ability: true,
                fallback: Some(NONE),
                ..state("probe.action.executing", Some(ACTION), StateKind::Atomic)
            },
        ],
        transitions: vec![
            transition("die", ALIVE, Some(DEAD), EventId(0), "actor.die"),
            transition("revive", DEAD, Some(ALIVE), EventId(1), "actor.revive"),
            transition(
                "ability.start",
                NONE,
                Some(EXECUTING),
                EventId(2),
                "ability.request",
            ),
            transition(
                "ability.repeat",
                EXECUTING,
                None,
                EventId(2),
                "ability.request",
            ),
            transition(
                "ability.phase",
                EXECUTING,
                None,
                EventId(3),
                "ability.phase",
            ),
            transition(
                "ability.finish",
                EXECUTING,
                Some(NONE),
                EventId(4),
                "ability.finish",
            ),
        ],
        archetypes: vec![(
            "actor".into(),
            PermissionSource {
                grant_states: vec![EXECUTING],
                grant_capabilities: vec![CapabilityId(0), CapabilityId(1)],
                ..Default::default()
            },
        )],
        #[cfg(feature = "attributes")]
        attributes: Default::default(),
        #[cfg(feature = "tags")]
        tags: Default::default(),
        #[cfg(feature = "effects")]
        effects: Default::default(),
    })
    .unwrap();
    let mut app = app(runtime);
    let actor = spawn(app.world_mut(), "actor");
    request(&mut app, actor, 1, "buff");
    fixed(&mut app);
    let instance = action(&app, actor).unwrap();
    let actor_state = app.world().get::<ActorInstance>(actor).unwrap();
    assert_eq!(actor_state.action(), Some(instance));
    assert!(actor_state.has_capability(CapabilityId(0)));
    assert!(!actor_state.has_capability(CapabilityId(1)));
    assert_eq!(actor_state.modifiers().speed_multiplier, 0.5);

    source(
        &mut app,
        actor,
        2,
        PermissionSource {
            block_capabilities: vec![CapabilityId(0)],
            ..Default::default()
        },
    );
    fixed(&mut app);
    let actor_state = app.world().get::<ActorInstance>(actor).unwrap();
    assert_eq!(actor_state.action(), None);
    assert!(!actor_state.has_capability(CapabilityId(0)));
    assert!(actor_state.has_capability(CapabilityId(1)));
    assert_eq!(actor_state.modifiers().speed_multiplier, 1.0);
    assert_state(&app, actor, false);
}

#[cfg(all(feature = "parallel-dispatch", not(target_arch = "wasm32")))]
#[test]
fn timed_ability_phases_match_between_serial_and_parallel_dispatch() {
    use bevy::tasks::{ComputeTaskPool, TaskPoolBuilder};

    type Sample = (Option<AbilityPhase>, bool, usize);

    fn trace(mode: ActorDispatchMode) -> (Vec<Vec<Sample>>, bool) {
        let mut app = app(ability_runtime(vec![(
            "cast",
            def(spec(AbilityTemplate::Cast, 10, 20, 10)),
        )]));
        app.insert_resource(mode);
        let actors = [
            spawn(app.world_mut(), "actor"),
            spawn(app.world_mut(), "actor"),
        ];
        for &actor in &actors {
            request(&mut app, actor, 1, "cast");
        }
        let mut trace = Vec::new();
        let mut used_parallel = false;
        for _ in 0..5 {
            fixed(&mut app);
            used_parallel |= app.world().resource::<ActorEffects>().parallel_tasks() > 1;
            trace.push(
                actors
                    .iter()
                    .map(|&actor| {
                        let actor_state = app.world().get::<ActorInstance>(actor).unwrap();
                        assert_eq!(actor_state.fault(), None);
                        let executing = actor_state
                            .is_active(app.world().resource::<ActorRuntime>(), EXECUTING);
                        (
                            actor_state.action().map(|action| action.phase),
                            executing,
                            pending(&app, actor),
                        )
                    })
                    .collect(),
            );
        }
        (trace, used_parallel)
    }

    ComputeTaskPool::get_or_init(|| TaskPoolBuilder::new().num_threads(3).build());
    let (serial, serial_parallel) = trace(ActorDispatchMode::Serial);
    let (parallel, parallel_used) = trace(ActorDispatchMode::Parallel { min_actors: 2 });
    assert!(!serial_parallel);
    assert!(parallel_used);
    assert_eq!(serial, parallel);
}
