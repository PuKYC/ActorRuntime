#![cfg(feature = "ability-gameplay")]

use std::time::Duration;

use actor_runtime::prelude::*;
use bevy::{app::FixedUpdate, prelude::*};

const TIMESTEP: Duration = Duration::from_millis(10);

struct Fixture {
    attributes: AttributeRegistry,
    tags: TagRegistry,
    effects: EffectRegistry,
}

impl Fixture {
    fn new() -> Self {
        let attributes = AttributeRegistry::builder()
            .attribute(AttributeBuilder::stat("MaxMana", 100.0).min(0.0))
            .attribute(
                AttributeBuilder::resource("Mana", 100.0)
                    .min(0.0)
                    .max_attribute("MaxMana"),
            )
            .attribute(AttributeBuilder::stat("Attack", 10.0).min(0.0))
            .attribute(AttributeBuilder::resource("Health", 100.0).min(0.0))
            .build()
            .unwrap();
        let tags = TagRegistry::builder()
            .tag("State.Ready")
            .tag("State.Blocked")
            .tag("State.Marked")
            .tag("Cooldown.Shared")
            .tag("Cooldown.Category")
            .build()
            .unwrap();
        let attack = attributes.id("Attack").unwrap();
        let mana = attributes.id("Mana").unwrap();
        let marked = tags.id("State.Marked").unwrap();
        let effects = EffectRegistry::builder(&attributes, &tags)
            .effect(
                EffectDefinitionBuilder::new("buff")
                    .infinite()
                    .modifier(EffectModifier {
                        attribute: attack,
                        operation: ModifierOp::Add(5.0),
                        priority: 0,
                    }),
            )
            .effect(
                EffectDefinitionBuilder::new("target_buff")
                    .infinite()
                    .modifier(EffectModifier {
                        attribute: attack,
                        operation: ModifierOp::Add(2.0),
                        priority: 0,
                    }),
            )
            .effect(
                EffectDefinitionBuilder::new("mark")
                    .infinite()
                    .granted_tag(marked),
            )
            .effect(
                EffectDefinitionBuilder::new("restore_mana")
                    .instant()
                    .execution(EffectExecution::Restore {
                        attribute: mana,
                        amount: 5.0,
                    }),
            )
            .build()
            .unwrap();
        Self {
            attributes,
            tags,
            effects,
        }
    }

    fn mana(&self) -> AttributeId {
        self.attributes.id("Mana").unwrap()
    }

    fn attack(&self) -> AttributeId {
        self.attributes.id("Attack").unwrap()
    }

    fn health(&self) -> AttributeId {
        self.attributes.id("Health").unwrap()
    }

    fn ready(&self) -> TagId {
        self.tags.id("State.Ready").unwrap()
    }

    fn blocked(&self) -> TagId {
        self.tags.id("State.Blocked").unwrap()
    }

    fn marked(&self) -> TagId {
        self.tags.id("State.Marked").unwrap()
    }

    fn shared(&self) -> TagId {
        self.tags.id("Cooldown.Shared").unwrap()
    }

    fn category(&self) -> TagId {
        self.tags.id("Cooldown.Category").unwrap()
    }

    fn buff(&self) -> EffectId {
        self.effects.id("buff").unwrap()
    }

    fn target_buff(&self) -> EffectId {
        self.effects.id("target_buff").unwrap()
    }

    fn mark(&self) -> EffectId {
        self.effects.id("mark").unwrap()
    }

    fn restore_mana(&self) -> EffectId {
        self.effects.id("restore_mana").unwrap()
    }

    fn builder(&self, gameplay: Vec<GameplayAbilityBuilder>) -> ActorBuilder {
        self.builder_with_effects(self.effects.clone(), gameplay)
    }

    fn builder_with_effects(
        &self,
        effects: EffectRegistry,
        gameplay: Vec<GameplayAbilityBuilder>,
    ) -> ActorBuilder {
        let instant = AbilitySpec {
            template: AbilityTemplate::Instant,
            preparation: Duration::ZERO,
            execution: Duration::ZERO,
            recovery: Duration::ZERO,
        };
        let cast = AbilitySpec {
            template: AbilityTemplate::Cast,
            preparation: Duration::from_millis(20),
            execution: Duration::from_millis(20),
            recovery: Duration::from_millis(10),
        };
        let charge = AbilitySpec {
            template: AbilityTemplate::Charge,
            preparation: Duration::from_millis(30),
            execution: Duration::from_millis(20),
            recovery: Duration::from_millis(10),
        };
        let channel = AbilitySpec {
            template: AbilityTemplate::Channel,
            preparation: Duration::ZERO,
            execution: Duration::ZERO,
            recovery: Duration::from_millis(10),
        };
        let toggle = AbilitySpec {
            template: AbilityTemplate::Toggle,
            preparation: Duration::ZERO,
            execution: Duration::ZERO,
            recovery: Duration::from_millis(10),
        };

        let mut builder = ActorBuilder::new("actor")
            .attributes(self.attributes.clone())
            .tags(self.tags.clone())
            .effects(effects)
            .event("ability.request")
            .event("ability.phase")
            .event("ability.finish")
            .event("actor.die")
            .event("actor.revive")
            .capability("skill")
            .capability("secret")
            .ability(AbilityBuilder::new("instant", instant))
            .ability(AbilityBuilder::new("cast", cast).requires(["skill"]))
            .ability(AbilityBuilder::new("charge", charge).requires(["skill"]))
            .ability(AbilityBuilder::new("channel", channel))
            .ability(AbilityBuilder::new("toggle", toggle).requires(["skill"]))
            .ability(AbilityBuilder::new("restricted", instant).requires(["secret"]))
            .ability(AbilityBuilder::new("alt", instant))
            .state(StateBuilder::compound("actor", "actor.alive"))
            .state(StateBuilder::parallel("actor.alive").parent("actor"))
            .state(StateBuilder::atomic("actor.dead").parent("actor"))
            .state(
                StateBuilder::compound("actor.action", "actor.action.none").parent("actor.alive"),
            )
            .state(StateBuilder::atomic("actor.action.none").parent("actor.action"))
            .state(
                StateBuilder::atomic("actor.action.executing")
                    .parent("actor.action")
                    .fallback("actor.action.none")
                    .executes_ability(true),
            )
            .transition(
                TransitionBuilder::event("die", "actor.alive", "actor.die").target("actor.dead"),
            )
            .transition(
                TransitionBuilder::event("revive", "actor.dead", "actor.revive")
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
                TransitionBuilder::event(
                    "ability.finish",
                    "actor.action.executing",
                    "ability.finish",
                )
                .target("actor.action.none"),
            )
            .archetype(
                ArchetypeBuilder::new("actor")
                    .grant_capabilities(["skill"])
                    .grant_states(["actor.action.executing"]),
            )
            .archetype(ArchetypeBuilder::new("unskilled").grant_states(["actor.action.executing"]));
        for gameplay in gameplay {
            builder = builder.gameplay_ability(gameplay);
        }
        builder
    }

    fn runtime(&self, gameplay: Vec<GameplayAbilityBuilder>) -> ActorRuntime {
        self.builder(gameplay).build().unwrap()
    }
}

struct Harness {
    app: App,
    producer: ActorProducer,
    events: Vec<GameplayAbilityEvent>,
}

impl Harness {
    fn new(runtime: ActorRuntime) -> Self {
        let mut app = App::new();
        app.insert_resource(runtime)
            .insert_resource(RuntimeSettings {
                fixed_timestep: TIMESTEP,
                ..Default::default()
            })
            .add_plugins((ActorRuntimePlugin, GameplayAbilityPlugin));
        Self {
            app,
            producer: ActorProducer::new(1),
            events: Vec::new(),
        }
    }

    fn runtime(&self) -> &ActorRuntime {
        self.app.world().resource::<ActorRuntime>()
    }

    fn spawn(&mut self, archetype: &str) -> Entity {
        let runtime = self.runtime();
        let archetype = runtime.archetype_id(archetype).unwrap();
        let attributes = AttributeSet::new(runtime.attribute_registry());
        let tags = TagSet::new(runtime.tag_registry());
        let entity = spawn_actor(self.app.world_mut(), archetype).unwrap();
        self.app
            .world_mut()
            .entity_mut(entity)
            .insert((attributes, tags));
        entity
    }

    fn ability(&self, name: &str) -> AbilityId {
        self.runtime().ability_id(name).unwrap()
    }

    fn request(&mut self, actor: Entity, ability: &str) -> ActorOrder {
        self.request_full(actor, ability, None, None)
    }

    fn request_target(&mut self, actor: Entity, ability: &str, target: Entity) -> ActorOrder {
        self.request_full(actor, ability, Some(target), None)
    }

    fn request_full(
        &mut self,
        actor: Entity,
        ability: &str,
        target: Option<Entity>,
        expires_tick: Option<u64>,
    ) -> ActorOrder {
        let ability = self.ability(ability);
        let order = self.producer.next_order();
        self.app.world_mut().write_message(GameplayAbilityRequest {
            actor,
            ability,
            order,
            target,
            expires_tick,
        });
        order
    }

    fn tick(&mut self) {
        self.app.world_mut().run_schedule(FixedUpdate);
        self.events.extend(
            self.app
                .world_mut()
                .resource_mut::<Messages<GameplayAbilityEvent>>()
                .drain(),
        );
    }

    fn take_events(&mut self) -> Vec<GameplayAbilityEvent> {
        std::mem::take(&mut self.events)
    }

    fn attributes(&self, actor: Entity) -> &AttributeSet {
        self.app.world().get::<AttributeSet>(actor).unwrap()
    }

    fn tags(&self, actor: Entity) -> &TagSet {
        self.app.world().get::<TagSet>(actor).unwrap()
    }

    fn effects(&self, actor: Entity) -> Option<&ActiveEffects> {
        self.app.world().get::<ActiveEffects>(actor)
    }

    fn state(&self, actor: Entity) -> Option<&GameplayAbilityState> {
        self.app.world().get::<GameplayAbilityState>(actor)
    }

    fn action(&self, actor: Entity) -> Option<ActionIntent> {
        self.app
            .world()
            .get::<ActorInstance>(actor)
            .and_then(ActorInstance::action)
    }

    fn kinds(&self, actor: Entity) -> Vec<GameplayAbilityEventKind> {
        self.events
            .iter()
            .filter(|event| event.actor == actor)
            .map(|event| event.kind.clone())
            .collect()
    }
}

fn rejected(events: &[GameplayAbilityEvent], actor: Entity, reason: AbilityFailureReason) -> bool {
    events.iter().any(|event| {
        event.actor == actor
            && matches!(
                event.kind,
                GameplayAbilityEventKind::Rejected(found) if found == reason
            )
    })
}

#[test]
fn instant_cast_commits_cost_starts_cooldown_and_rejects_until_expired() {
    let fixture = Fixture::new();
    let mana = fixture.mana();
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("instant")
            .cost(mana, 10.0)
            .cooldown(5),
    ]);
    let mut h = Harness::new(runtime);
    let actor = h.spawn("actor");
    let order = h.request(actor, "instant");
    h.tick();
    assert_eq!(h.attributes(actor).get(mana), 90.0);
    assert!(h.state(actor).unwrap().is_idle());
    assert!(h.action(actor).is_none());
    let kinds = h.kinds(actor);
    assert!(
        kinds.contains(&GameplayAbilityEventKind::Started {
            action: h
                .events
                .iter()
                .find_map(|event| match event.kind {
                    GameplayAbilityEventKind::Started { action } => Some(action),
                    _ => None,
                })
                .unwrap()
        })
    );
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::Executed { .. }))
    );
    assert!(kinds.iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::CostCommitted { attribute, amount, .. }
            if *attribute == mana && (*amount - 10.0).abs() < 1e-6
    )));
    assert!(kinds.iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::CooldownStarted {
            kind: CooldownKind::Independent,
            ticks: 5,
            ..
        }
    )));
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::Finished { .. }))
    );
    assert_eq!(
        h.events
            .iter()
            .find(|event| event.actor == actor)
            .map(|event| event.order),
        Some(Some(order))
    );

    let cooldown_effect = {
        let runtime = h.runtime();
        runtime
            .effect_id("__actor_runtime.ability_gameplay.cooldown.instant.0")
            .unwrap()
    };
    assert_eq!(h.effects(actor).unwrap().len(), 1);
    assert_eq!(
        h.effects(actor).unwrap().iter().next().unwrap().definition,
        cooldown_effect
    );
    assert_eq!(
        h.runtime()
            .effect_registry()
            .get(cooldown_effect)
            .unwrap()
            .ownership,
        EffectOwnership::Protected
    );

    // A second request in the same tick is rejected by cooldown check. Wait
    // until the cooldown has expired to cast again.
    h.request(actor, "instant");
    h.tick();
    assert!(rejected(
        &h.events,
        actor,
        AbilityFailureReason::OnCooldown(CooldownKind::Independent)
    ));
    assert_eq!(h.attributes(actor).get(mana), 90.0);

    for _ in 0..4 {
        h.tick();
    }
    h.take_events();
    h.request(actor, "instant");
    h.tick();
    assert_eq!(h.attributes(actor).get(mana), 80.0);
    assert!(
        h.kinds(actor)
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::Finished { .. }))
    );
}

#[test]
fn gameplay_disabled_for_undeclared_abilities_and_preserves_registry() {
    let fixture = Fixture::new();
    let runtime = fixture.runtime(Vec::new());
    assert!(runtime.gameplay_ability_registry().is_empty());
    assert_eq!(runtime.gameplay_ability_registry().len(), 0);
    assert_eq!(runtime.effect_registry().len(), fixture.effects.len());
    let mut h = Harness::new(runtime);
    let actor = h.spawn("actor");
    assert!(h.state(actor).is_none());
    h.request(actor, "instant");
    h.tick();
    assert!(rejected(
        &h.events,
        actor,
        AbilityFailureReason::UnknownAbility
    ));
    // Legacy abilities without declarations are untouched: the state machine
    // still starts them, but gameplay state is never lazily attached.
    let cast = h.ability("cast");
    let order = h.producer.next_order();
    h.app.world_mut().write_message(ActorMessage {
        target: actor,
        order,
        event: ActorEvent::RequestAbility(cast),
    });
    h.tick();
    assert!(h.state(actor).is_none());
    assert!(h.action(actor).is_some());
}

#[test]
fn build_validation_reports_gameplay_errors() {
    let fixture = Fixture::new();
    let mana = fixture.mana();
    let attack = fixture.attack();
    let shared = fixture.shared();
    let buff = fixture.buff();

    let cases: Vec<(Vec<GameplayAbilityBuilder>, &str)> = vec![
        (
            vec![GameplayAbilityBuilder::new("missing")],
            "unknown ability",
        ),
        (
            vec![
                GameplayAbilityBuilder::new("instant"),
                GameplayAbilityBuilder::new("instant"),
            ],
            "duplicate gameplay",
        ),
        (
            vec![GameplayAbilityBuilder::new("instant").cost(attack, 1.0)],
            "not a resource",
        ),
        (
            vec![GameplayAbilityBuilder::new("instant").cost(mana, 0.0)]
                .into_iter()
                .map(|b| b.cost_at(CostTiming::Periodic, mana, 1.0))
                .collect(),
            "periodic costs require a periodic interval",
        ),
        (
            vec![GameplayAbilityBuilder::new("instant").periodic(0)],
            "periodic interval must be greater than zero",
        ),
        (
            vec![GameplayAbilityBuilder::new("cast").cooldown(0)],
            "cooldown ticks must be greater than zero",
        ),
        (
            vec![GameplayAbilityBuilder::new("cast").shared_cooldown(shared, 0)],
            "cooldown ticks must be greater than zero",
        ),
        (
            vec![
                GameplayAbilityBuilder::new("cast").effect_binding(AbilityEffectBinding::new(
                    AbilityEffectTrigger::Periodic,
                    buff,
                    AbilityEffectTarget::Caster,
                )),
            ],
            "Periodic effect bindings require a periodic interval",
        ),
        (
            vec![
                GameplayAbilityBuilder::new("cast")
                    .periodic(2)
                    .periodic_binding(AbilityEffectBinding::new(
                        AbilityEffectTrigger::Start,
                        buff,
                        AbilityEffectTarget::Caster,
                    )),
            ],
            "must use the Periodic trigger",
        ),
    ];
    for (declarations, expected) in cases {
        let error = match fixture.builder(declarations).build() {
            Ok(_) => panic!("expected build failure for {expected:?}"),
            Err(error) => error.to_string(),
        };
        assert!(
            error.contains(expected),
            "expected {expected:?} in {error:?}"
        );
    }
}

#[test]
fn requirement_failures_are_structured_and_control_requests_bypass_checks() {
    let fixture = Fixture::new();
    let mana = fixture.mana();
    let attack = fixture.attack();
    let ready = fixture.ready();
    let blocked = fixture.blocked();
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("cast")
            .require_all_tags(TagQuery::new().with(ready))
            .require_attribute(attack, AttributeComparison::AtLeast, 15.0)
            .target_policy(AbilityTargetPolicy {
                required: true,
                allow_self: false,
                require_alive: true,
            })
            .cost(mana, 20.0),
        GameplayAbilityBuilder::new("restricted"),
        GameplayAbilityBuilder::new("instant").block_tags(TagQuery::new().with(blocked)),
    ]);
    let mut h = Harness::new(runtime);
    let actor = h.spawn("actor");
    let unskilled = h.spawn("unskilled");
    let target = h.spawn("actor");
    let dead_target = h.spawn("actor");

    // Non-control rejection reasons.
    h.request(actor, "instant");
    h.tick();
    // Missing capability wins before gameplay checks.
    h.request(unskilled, "cast");
    h.tick();
    assert!(rejected(
        &h.events,
        unskilled,
        AbilityFailureReason::AbilityNotGranted
    ));
    // Missing target.
    h.request(actor, "cast");
    h.tick();
    assert!(rejected(
        &h.events,
        actor,
        AbilityFailureReason::InvalidTarget
    ));
    // Missing required tags and low attribute.
    h.request_target(actor, "cast", target);
    h.tick();
    assert!(rejected(
        &h.events,
        actor,
        AbilityFailureReason::MissingRequiredTag
    ));
    let ready_id = h.runtime().tag_id("State.Ready").unwrap();
    {
        let mut tags = h.app.world_mut().get_mut::<TagSet>(actor).unwrap();
        tags.grant(SourceToken(1), ready_id);
    }
    h.request_target(actor, "cast", target);
    h.tick();
    assert!(rejected(
        &h.events,
        actor,
        AbilityFailureReason::AttributeRequirementNotMet(attack)
    ));
    {
        let mut attrs = h.app.world_mut().get_mut::<AttributeSet>(actor).unwrap();
        attrs.set_base(attack, 20.0).unwrap();
        attrs.recalculate();
    }
    // Self target disallowed.
    h.request_target(actor, "cast", actor);
    h.tick();
    assert!(rejected(
        &h.events,
        actor,
        AbilityFailureReason::InvalidTarget
    ));
    // Dead target rejected and expiry checked.
    {
        let runtime = h.app.world().resource::<ActorRuntime>();
        let dead_key = runtime.state_key("actor.dead").unwrap();
        let _ = dead_key;
    }
    let death_order = h.producer.next_order();
    h.app.world_mut().write_message(ActorMessage {
        target: dead_target,
        order: death_order,
        event: ActorEvent::Die,
    });
    h.tick();
    h.request_target(actor, "cast", dead_target);
    h.tick();
    assert!(rejected(
        &h.events,
        actor,
        AbilityFailureReason::TargetExpired
    ));
    // Expired request.
    h.request_full(actor, "cast", Some(target), Some(0));
    h.tick();
    assert!(rejected(
        &h.events,
        actor,
        AbilityFailureReason::RequestExpired
    ));
    // Insufficient resource.
    {
        let mut attrs = h.app.world_mut().get_mut::<AttributeSet>(actor).unwrap();
        attrs.set_base(mana, 5.0).unwrap();
        attrs.recalculate();
    }
    h.request_target(actor, "cast", target);
    h.tick();
    assert!(rejected(
        &h.events,
        actor,
        AbilityFailureReason::ResourceInsufficient(mana)
    ));

    // Control request: start a channel, then stop it without satisfying the
    // cast's tags/attributes/costs again.
    {
        let mut attrs = h.app.world_mut().get_mut::<AttributeSet>(actor).unwrap();
        attrs.set_base(mana, 100.0).unwrap();
        attrs.recalculate();
    }
    let fixture2 = Fixture::new();
    let mana2 = fixture2.mana();
    let runtime2 = fixture2.runtime(vec![
        GameplayAbilityBuilder::new("channel")
            .require_all_tags(TagQuery::new().with(fixture2.ready()))
            .cost(mana2, 10.0),
    ]);
    let mut h2 = Harness::new(runtime2);
    let channeler = h2.spawn("actor");
    let ready2 = h2.runtime().tag_id("State.Ready").unwrap();
    {
        let mut tags = h2.app.world_mut().get_mut::<TagSet>(channeler).unwrap();
        tags.grant(SourceToken(1), ready2);
    }
    h2.request(channeler, "channel");
    h2.tick();
    assert!(h2.action(channeler).is_some());
    assert_eq!(h2.attributes(channeler).get(mana2), 90.0);
    // Remove the required tag and try to stop the channel.
    {
        let mut tags = h2.app.world_mut().get_mut::<TagSet>(channeler).unwrap();
        tags.remove_source(SourceToken(1));
    }
    h2.take_events();
    h2.request(channeler, "channel");
    h2.tick();
    let control = h2.action(channeler).expect("channel enters recovery");
    assert_eq!(control.phase, AbilityPhase::Recovering);
    h2.tick();
    assert!(h2.action(channeler).is_none());
    assert!(
        h2.kinds(channeler)
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::Finished { .. }))
    );
    assert!(
        !h2.kinds(channeler)
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::Rejected(_)))
    );
}

#[test]
fn same_tick_multiple_new_requests_are_deterministic_and_single_pending() {
    let fixture = Fixture::new();
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("cast"),
        GameplayAbilityBuilder::new("instant"),
    ]);
    let mut h = Harness::new(runtime);
    let actor = h.spawn("actor");
    // Equal order duplicates are rejected after the first request.
    let order = h.producer.next_order();
    let cast = h.ability("cast");
    let instant = h.ability("instant");
    h.app.world_mut().write_message(GameplayAbilityRequest {
        actor,
        ability: cast,
        order,
        target: None,
        expires_tick: None,
    });
    h.app.world_mut().write_message(GameplayAbilityRequest {
        actor,
        ability: instant,
        order,
        target: None,
        expires_tick: None,
    });
    h.tick();
    assert!(rejected(
        &h.events,
        actor,
        AbilityFailureReason::DuplicateOrder
    ));

    // Two different orders in one tick: the first is accepted, the second is
    // StateNotAllowed because pending is already non-empty.
    h.take_events();
    h.request(actor, "cast");
    h.request(actor, "instant");
    h.tick();
    let rejected_state = h
        .events
        .iter()
        .filter(|event| {
            event.actor == actor
                && matches!(
                    event.kind,
                    GameplayAbilityEventKind::Rejected(AbilityFailureReason::StateNotAllowed)
                )
        })
        .count();
    assert_eq!(rejected_state, 1);
    assert!(h.action(actor).is_some());
    assert_eq!(h.action(actor).unwrap().ability, cast);
}

#[cfg(all(feature = "parallel-dispatch", not(target_arch = "wasm32")))]
#[test]
fn parallel_and_serial_dispatch_produce_identical_events_and_state() {
    type RunResult = (
        Vec<(u64, AbilityId, GameplayAbilityEventKind)>,
        Vec<(f32, f32, usize)>,
    );

    fn run(mode: ActorDispatchMode) -> RunResult {
        let fixture = Fixture::new();
        let mana = fixture.mana();
        let attack = fixture.attack();
        let runtime = fixture.runtime(vec![
            GameplayAbilityBuilder::new("cast")
                .cost(mana, 20.0)
                .cooldown(4)
                .effect_binding(AbilityEffectBinding::new(
                    AbilityEffectTrigger::Execute,
                    fixture.buff(),
                    AbilityEffectTarget::Caster,
                )),
            GameplayAbilityBuilder::new("instant")
                .cost(mana, 10.0)
                .effect_binding(AbilityEffectBinding::new(
                    AbilityEffectTrigger::Execute,
                    fixture.buff(),
                    AbilityEffectTarget::Caster,
                )),
        ]);
        let mut h = Harness::new(runtime);
        let actors = (0..8).map(|_| h.spawn("actor")).collect::<Vec<_>>();
        for (index, &actor) in actors.iter().enumerate() {
            // Same-tick mixed requests across actors.
            h.request(actor, if index % 2 == 0 { "cast" } else { "instant" });
            if index % 3 == 0 {
                h.request(actor, "instant");
            }
        }
        h.app.insert_resource(mode);
        // Settings changes before ticks; run several ticks to include phases.
        for _ in 0..8 {
            h.tick();
        }
        let events = h
            .events
            .iter()
            .map(|event| (event.actor.to_bits(), event.ability, event.kind.clone()))
            .collect::<Vec<_>>();
        let values = actors
            .iter()
            .map(|&actor| {
                (
                    h.attributes(actor).get(mana),
                    h.attributes(actor).get(attack),
                    h.effects(actor).map_or(0, ActiveEffects::len),
                )
            })
            .collect::<Vec<_>>();
        (events, values)
    }

    let serial = run(ActorDispatchMode::Serial);
    let parallel = run(ActorDispatchMode::Parallel { min_actors: 2 });
    assert_eq!(serial.1, parallel.1);
    assert_eq!(serial.0, parallel.0);
}

#[cfg(feature = "assets-json")]
#[test]
fn json_and_builder_gameplay_declarations_match() {
    use serde_json::json;
    use std::fs;

    let fixture = Fixture::new();
    let mana = fixture.mana();
    let attack = fixture.attack();
    let ready = fixture.ready();

    let builder_runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("cast")
            .require_all_tags(TagQuery::new().with(ready))
            .require_attribute(attack, AttributeComparison::AtLeast, 15.0)
            .require_attribute_percent(mana, AttributeComparison::AtLeast, 50.0)
            .cost_at(CostTiming::Start, mana, 4.0)
            .cost_at(CostTiming::Execute, mana, 6.0)
            .periodic(3)
            .periodic_effect(fixture.restore_mana(), AbilityEffectTarget::Caster)
            .shared_cooldown(fixture.shared(), 7)
            .cooldown_at(
                CooldownStartTiming::Start,
                CooldownKind::Category(fixture.category()),
                9,
            )
            .target_kind(AbilityTargetKind::Entities)
            .min_targets(1)
            .max_targets(3)
            .target_invalidation(AbilityTargetInvalidation::AllowEmpty)
            .require_target_tags(TagQuery::new().with(ready))
            .block_target_tags(TagQuery::new().with(fixture.blocked()))
            .target_policy(AbilityTargetPolicy {
                required: true,
                allow_self: false,
                require_alive: false,
            })
            .effect(
                AbilityEffectTrigger::Start,
                fixture.buff(),
                AbilityEffectTarget::Caster,
            )
            .effect_binding(
                AbilityEffectBinding::new(
                    AbilityEffectTrigger::End,
                    fixture.target_buff(),
                    AbilityEffectTarget::Target,
                )
                .remove_on_end(false),
            ),
    ]);

    let parent = std::env::temp_dir().join(format!(
        "actor-runtime-gameplay-json-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&parent);
    fs::create_dir_all(&parent).unwrap();
    fs::write(
        parent.join("attributes.json"),
        serde_json::to_string(&json!({
            "attributes": [
                {"name":"MaxMana", "kind":"stat", "default":100.0, "min":0.0},
                {"name":"Mana", "kind":"resource", "default":100.0, "min":0.0, "max_attribute":"MaxMana"},
                {"name":"Attack", "kind":"stat", "default":10.0, "min":0.0},
                {"name":"Health", "kind":"resource", "default":100.0, "min":0.0}
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        parent.join("tags.json"),
        serde_json::to_string(&json!({
            "tags": ["State.Ready", "State.Blocked", "State.Marked", "Cooldown.Shared", "Cooldown.Category"]
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        parent.join("effects.json"),
        serde_json::to_string(&json!({
            "effects": [
                {"id":"buff", "duration":"infinite", "modifiers":[{"attribute":"Attack","operation":"Add","value":5.0}]},
                {"id":"target_buff", "duration":"infinite", "modifiers":[{"attribute":"Attack","operation":"Add","value":2.0}]},
                {"id":"mark", "duration":"infinite", "granted_tags":["State.Marked"]},
                {"id":"restore_mana", "duration":"instant", "executions":[{"operation":"Restore","attribute":"Mana","amount":5.0}]}
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    let spec_json = json!({
        "events": ["ability.request", "ability.phase", "ability.finish", "actor.die", "actor.revive"],
        "capabilities": ["skill", "secret"],
        "abilities": [
            {"id":"instant", "template":"instant"},
            {"id":"cast", "template":"cast", "preparation_ms":20, "execution_ms":20, "recovery_ms":10, "requires":["skill"]},
            {"id":"charge", "template":"charge", "preparation_ms":30, "execution_ms":20, "recovery_ms":10, "requires":["skill"]},
            {"id":"channel", "template":"channel", "recovery_ms":10},
            {"id":"toggle", "template":"toggle", "recovery_ms":10, "requires":["skill"]},
            {"id":"restricted", "template":"instant", "requires":["secret"]},
            {"id":"alt", "template":"instant"}
        ],
        "states": [
            {"id":"actor", "kind":"compound", "initial":"actor.alive"},
            {"id":"actor.alive", "parent":"actor", "kind":"parallel"},
            {"id":"actor.dead", "parent":"actor", "kind":"atomic"},
            {"id":"actor.action", "parent":"actor.alive", "kind":"compound", "initial":"actor.action.none"},
            {"id":"actor.action.none", "parent":"actor.action", "kind":"atomic"},
            {"id":"actor.action.executing", "parent":"actor.action", "kind":"atomic", "executes_ability":true, "on_revoke":{"policy":"fallback","target":"actor.action.none"}}
        ],
        "transitions": [
            {"id":"die", "source":"actor.alive", "event":"actor.die", "target":"actor.dead"},
            {"id":"revive", "source":"actor.dead", "event":"actor.revive", "target":"actor.alive"},
            {"id":"ability.start", "source":"actor.action.none", "event":"ability.request", "target":"actor.action.executing"},
            {"id":"ability.repeat", "source":"actor.action.executing", "event":"ability.request"},
            {"id":"ability.phase", "source":"actor.action.executing", "event":"ability.phase"},
            {"id":"ability.finish", "source":"actor.action.executing", "event":"ability.finish", "target":"actor.action.none"}
        ],
        "gameplay_abilities": [{
            "ability":"cast",
            "requirements": {
                "required_all":["State.Ready"],
                "attributes": [
                    {"attribute":"Attack", "comparison":"at_least", "value":15.0},
                    {"attribute":"Mana", "comparison":"at_least", "percent_of_max":50.0}
                ]
            },
            "costs": [
                {"attribute":"Mana", "amount":4.0, "timing":"start"},
                {"attribute":"Mana", "amount":6.0, "timing":"execute"}
            ],
            "periodic": {
                "interval_ticks": 3,
                "effects":[{"trigger":"periodic","effect":"restore_mana","target":"caster"}]
            },
            "cooldowns": [
                {"kind":"shared", "tag":"Cooldown.Shared", "ticks":7},
                {"kind":"category", "tag":"Cooldown.Category", "ticks":9, "timing":"start"}
            ],
            "target": {
                "required":true,
                "allow_self":false,
                "require_alive":false,
                "kind":"entities",
                "min_targets":1,
                "max_targets":3,
                "invalidation":"allow_empty",
                "required_tags":["State.Ready"],
                "blocked_tags":["State.Blocked"]
            },
            "effects": [
                {"trigger":"start", "effect":"buff", "target":"caster"},
                {"trigger":"end", "effect":"target_buff", "target":"target", "remove_on_end":false}
            ]
        }]
    });
    fs::write(parent.join("states.json"), spec_json.to_string()).unwrap();
    fs::write(
        parent.join("manifest.json"),
        json!({
            "schema_version": 1,
            "machine_id": "actor",
            "state_files": ["states.json"],
            "attribute_files": ["attributes.json"],
            "tag_files": ["tags.json"],
            "effect_files": ["effects.json"]
        })
        .to_string(),
    )
    .unwrap();
    let json_runtime =
        load_actor_runtime(parent.join("manifest.json"), &CallbackRegistry::default()).unwrap();
    let _ = fs::remove_dir_all(&parent);

    let builder_registry = builder_runtime.gameplay_ability_registry();
    let json_registry = json_runtime.gameplay_ability_registry();
    assert_eq!(builder_registry.len(), 1);
    assert_eq!(json_registry.len(), 1);
    let name = json_runtime.ability_id("cast").unwrap();
    let builder_ability = builder_runtime.ability_id("cast").unwrap();
    let builder_def = builder_registry.get(builder_ability).unwrap();
    let json_def = json_registry.get(name).unwrap();
    assert_eq!(builder_def.tags, json_def.tags);
    assert_eq!(builder_def.requirements, json_def.requirements);
    assert_eq!(builder_def.costs, json_def.costs);
    assert_eq!(builder_def.periodic, json_def.periodic);
    assert_eq!(builder_def.cooldowns, json_def.cooldowns);
    assert_eq!(builder_def.target, json_def.target);
    let builder_targeting = builder_registry.targeting(builder_ability).unwrap();
    let json_targeting = json_registry.targeting(name).unwrap();
    assert_eq!(builder_targeting.kind, json_targeting.kind);
    assert_eq!(builder_targeting.required, json_targeting.required);
    assert_eq!(builder_targeting.allow_self, json_targeting.allow_self);
    assert_eq!(
        builder_targeting.require_alive,
        json_targeting.require_alive
    );
    assert_eq!(builder_targeting.min_targets, json_targeting.min_targets);
    assert_eq!(builder_targeting.max_targets, json_targeting.max_targets);
    assert_eq!(builder_targeting.invalidation, json_targeting.invalidation);
    assert_eq!(
        builder_targeting.required_tags,
        json_targeting.required_tags
    );
    assert_eq!(builder_targeting.blocked_tags, json_targeting.blocked_tags);
    assert_eq!(builder_def.effects.len(), json_def.effects.len());
    for (builder, json) in builder_def.effects.iter().zip(json_def.effects.iter()) {
        assert_eq!(builder.trigger, json.trigger);
        assert_eq!(builder.target, json.target);
        assert_eq!(builder.remove_on_end, json.remove_on_end);
    }
    assert_eq!(
        builder_runtime
            .gameplay_ability_registry()
            .all_cooldown_rules()
            .iter()
            .map(|rule| (rule.kind, rule.ticks, rule.start_timing))
            .collect::<Vec<_>>(),
        json_runtime
            .gameplay_ability_registry()
            .all_cooldown_rules()
            .iter()
            .map(|rule| (rule.kind, rule.ticks, rule.start_timing))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        builder_runtime.effect_registry().len(),
        json_runtime.effect_registry().len()
    );
}

#[test]
fn costs_reserve_commit_by_timing_and_rollback_on_interrupt() {
    let fixture = Fixture::new();
    let mana = fixture.mana();
    let health = fixture.health();
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("cast")
            .cost_at(CostTiming::Start, mana, 10.0)
            .cost_at(CostTiming::Execute, health, 20.0)
            .cost_at(CostTiming::End, mana, 5.0),
    ]);
    let mut h = Harness::new(runtime);
    let actor = h.spawn("actor");

    h.request(actor, "cast");
    h.tick();
    assert_eq!(h.action(actor).unwrap().phase, AbilityPhase::Preparing);
    assert_eq!(h.attributes(actor).get(mana), 90.0);
    assert_eq!(h.attributes(actor).get(health), 100.0);
    {
        let state = h.state(actor).unwrap();
        assert_eq!(state.pending_count(), 0);
        assert_eq!(state.active_count(), 1);
        assert_eq!(state.committed(mana), 10.0);
        assert_eq!(state.committed(health), 0.0);
        assert_eq!(state.reserved(health), 20.0);
        assert_eq!(state.reserved(mana), 5.0);
        assert_eq!(state.available(mana, h.attributes(actor)), 85.0);
        assert_eq!(state.available(health, h.attributes(actor)), 80.0);
    }

    for _ in 0..8 {
        if h.action(actor)
            .is_some_and(|action| action.phase == AbilityPhase::Executing)
        {
            break;
        }
        h.tick();
    }
    assert_eq!(h.action(actor).unwrap().phase, AbilityPhase::Executing);
    assert_eq!(h.attributes(actor).get(health), 80.0);
    {
        let state = h.state(actor).unwrap();
        assert_eq!(state.committed(health), 20.0);
        assert_eq!(state.committed(mana), 10.0);
        assert_eq!(state.reserved(health), 0.0);
        assert_eq!(state.reserved(mana), 5.0);
    }
    for _ in 0..8 {
        if h.action(actor).is_none() {
            break;
        }
        h.tick();
    }
    assert!(h.action(actor).is_none());
    assert_eq!(h.attributes(actor).get(mana), 85.0);
    assert_eq!(h.attributes(actor).get(health), 80.0);
    let kinds = h.kinds(actor);
    assert!(kinds.iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::CostCommitted { attribute, amount, .. }
            if *attribute == mana && (*amount - 5.0).abs() < 1e-5
    )));
    assert!(matches!(
        kinds.last(),
        Some(GameplayAbilityEventKind::Finished { .. })
    ));

    // Interrupting during preparation rolls back future reservations without
    // refunding already-committed Start costs.
    let second = h.spawn("actor");
    h.request(second, "cast");
    h.tick();
    assert_eq!(h.attributes(second).get(mana), 90.0);
    let cancel_order = h.producer.next_order();
    h.app.world_mut().write_message(ActorMessage {
        target: second,
        order: cancel_order,
        event: ActorEvent::CancelAbility,
    });
    h.tick();
    assert!(h.action(second).is_none());
    assert_eq!(h.attributes(second).get(mana), 90.0);
    assert_eq!(h.attributes(second).get(health), 100.0);
    {
        let state = h.state(second).unwrap();
        assert_eq!(state.active_count(), 0);
        assert_eq!(state.pending_count(), 0);
        assert_eq!(state.reserved(mana), 0.0);
        assert_eq!(state.reserved(health), 0.0);
    }
    assert!(h.kinds(second).iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::Interrupted {
            reason: AbilityInterruptReason::Cancelled,
            ..
        }
    )));
    assert!(!h.kinds(second).iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::CostCommitted { attribute, .. } if *attribute == health
    )));
    // Start cost committed once; no End cost (mana 5) was committed.
    let committed = h
        .kinds(second)
        .into_iter()
        .filter_map(|kind| match kind {
            GameplayAbilityEventKind::CostCommitted {
                attribute, amount, ..
            } => Some((attribute, amount)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(committed.len(), 1);
    assert_eq!(committed[0].0, mana);
    assert!((committed[0].1 - 10.0).abs() < 1e-5);
}

#[test]
fn periodic_cost_is_paid_before_periodic_effect_and_failure_interrupts() {
    let fixture = Fixture::new();
    let mana = fixture.mana();
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("channel")
            .cost(mana, 10.0)
            .periodic(2)
            .cost_at(CostTiming::Periodic, mana, 5.0)
            .periodic_effect(fixture.restore_mana(), AbilityEffectTarget::Caster),
        GameplayAbilityBuilder::new("toggle")
            .cost(mana, 95.0)
            .periodic(1)
            .cost_at(CostTiming::Periodic, mana, 10.0)
            .effect_binding(AbilityEffectBinding::new(
                AbilityEffectTrigger::Stop,
                fixture.target_buff(),
                AbilityEffectTarget::Caster,
            )),
    ]);
    let mut h = Harness::new(runtime);
    let actor = h.spawn("actor");
    h.request(actor, "channel");
    h.tick();
    assert_eq!(h.action(actor).unwrap().phase, AbilityPhase::Executing);
    assert_eq!(h.attributes(actor).get(mana), 90.0);

    let mut saw_order = false;
    for _ in 0..6 {
        let before = h.events.len();
        h.tick();
        let new_events = &h.events[before..];
        let cost_index = new_events.iter().position(|event| {
            matches!(
                event.kind,
                GameplayAbilityEventKind::CostCommitted { attribute, .. } if attribute == mana
            )
        });
        let effect_index = new_events.iter().position(|event| {
            matches!(
                event.kind,
                GameplayAbilityEventKind::EffectTriggered { effect, .. }
                    if effect == fixture.restore_mana()
            )
        });
        if let (Some(cost_index), Some(effect_index)) = (cost_index, effect_index) {
            assert!(
                cost_index < effect_index,
                "periodic cost must precede effect"
            );
            saw_order = true;
            break;
        }
    }
    assert!(saw_order, "expected a periodic cost and effect in one tick");
    assert_eq!(h.attributes(actor).get(mana), 90.0, "cost 5 then restore 5");
    let cancel_order = h.producer.next_order();
    h.app.world_mut().write_message(ActorMessage {
        target: actor,
        order: cancel_order,
        event: ActorEvent::CancelAbility,
    });
    h.tick();
    assert!(h.action(actor).is_none());

    // A due periodic cost that cannot be paid interrupts and runs Stop
    // bindings without executing the periodic effect.
    let depleted = h.spawn("actor");
    h.request(depleted, "toggle");
    h.tick();
    assert_eq!(h.action(depleted).unwrap().phase, AbilityPhase::Executing);
    assert_eq!(h.attributes(depleted).get(mana), 5.0);
    h.tick();
    assert!(h.action(depleted).is_none());
    let kinds = h.kinds(depleted);
    assert!(kinds.iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::Interrupted {
            reason: AbilityInterruptReason::ResourceDepleted(attribute),
            ..
        } if *attribute == mana
    )));
    assert!(kinds.iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::EffectTriggered { effect, target, .. }
            if *effect == fixture.target_buff() && *target == depleted
    )));
    assert_eq!(h.attributes(depleted).get(mana), 5.0);
    assert!(h.state(depleted).unwrap().is_idle());
}

#[test]
fn lifecycle_bindings_apply_to_casters_and_targets_with_cleanup() {
    let fixture = Fixture::new();
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("channel")
            .cost(fixture.mana(), 10.0)
            .effect_binding(AbilityEffectBinding::new(
                AbilityEffectTrigger::Start,
                fixture.mark(),
                AbilityEffectTarget::Caster,
            ))
            .effect_binding(AbilityEffectBinding::new(
                AbilityEffectTrigger::Execute,
                fixture.target_buff(),
                AbilityEffectTarget::Target,
            ))
            .effect_binding(AbilityEffectBinding::new(
                AbilityEffectTrigger::Recover,
                fixture.restore_mana(),
                AbilityEffectTarget::Caster,
            ))
            .effect_binding(
                AbilityEffectBinding::new(
                    AbilityEffectTrigger::End,
                    fixture.buff(),
                    AbilityEffectTarget::Caster,
                )
                .remove_on_end(false),
            )
            .effect_binding(
                AbilityEffectBinding::new(
                    AbilityEffectTrigger::Stop,
                    fixture.buff(),
                    AbilityEffectTarget::Target,
                )
                .remove_on_end(false),
            ),
    ]);
    let mut h = Harness::new(runtime);
    let actor = h.spawn("actor");
    let target = h.spawn("actor");
    h.request_target(actor, "channel", target);
    h.tick();
    assert_eq!(h.action(actor).unwrap().phase, AbilityPhase::Executing);
    assert_eq!(h.attributes(actor).get(fixture.mana()), 90.0);
    assert!(h.tags(actor).has(fixture.marked()));
    assert!(
        h.effects(actor)
            .is_some_and(|effects| effects.iter().any(|e| e.definition == fixture.mark()))
    );
    assert_eq!(h.attributes(target).get(fixture.attack()), 12.0);
    assert!(h.kinds(actor).iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::EffectTriggered {
            effect,
            target: bound_target,
            ..
        } if *effect == fixture.mark() && *bound_target == actor
    )));
    assert!(h.kinds(actor).iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::EffectTriggered {
            effect,
            target: bound_target,
            ..
        } if *effect == fixture.target_buff() && *bound_target == target
    )));

    h.request(actor, "channel");
    h.tick();
    assert_eq!(h.action(actor).unwrap().phase, AbilityPhase::Recovering);
    assert!(h.kinds(actor).iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::EffectTriggered {
            effect,
            target: bound_target,
            ..
        } if *effect == fixture.restore_mana() && *bound_target == actor
    )));
    // Recover restores 5 mana after the initial Execute cost of 10.
    assert_eq!(h.attributes(actor).get(fixture.mana()), 95.0);

    h.tick();
    assert!(h.action(actor).is_none());
    let kinds = h.kinds(actor);
    assert!(matches!(
        kinds.last(),
        Some(GameplayAbilityEventKind::Finished { .. })
    ));
    // End fires on the caster, and Stop fires on the bound target.
    assert!(kinds.iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::EffectTriggered { effect, target: bound_target, .. }
            if *effect == fixture.buff() && *bound_target == actor
    )));
    assert!(kinds.iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::EffectTriggered { effect, target: bound_target, .. }
            if *effect == fixture.buff() && *bound_target == target
    )));
    assert!(!h.tags(actor).has(fixture.marked()));
    assert!(
        !h.effects(actor)
            .is_some_and(|effects| effects.iter().any(|e| e.definition == fixture.mark()))
    );
    assert!(!h.effects(target).is_some_and(|effects| {
        effects
            .iter()
            .any(|e| e.definition == fixture.target_buff())
    }));
    assert_eq!(h.attributes(actor).get(fixture.attack()), 15.0);
    assert_eq!(h.attributes(target).get(fixture.attack()), 15.0);

    // Interrupt only fires Stop, not End.
    let interrupted = h.spawn("actor");
    let interrupted_target = h.spawn("actor");
    h.request_target(interrupted, "channel", interrupted_target);
    h.tick();
    let cancel_order = h.producer.next_order();
    h.app.world_mut().write_message(ActorMessage {
        target: interrupted,
        order: cancel_order,
        event: ActorEvent::CancelAbility,
    });
    h.tick();
    assert!(h.action(interrupted).is_none());
    let kinds = h.kinds(interrupted);
    assert!(kinds.iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::Interrupted {
            reason: AbilityInterruptReason::Cancelled,
            ..
        }
    )));
    // Interrupt fires Stop on the bound target, never End on the caster.
    assert!(kinds.iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::EffectTriggered { effect, target: bound_target, .. }
            if *effect == fixture.buff() && *bound_target == interrupted_target
    )));
    assert!(!kinds.iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::EffectTriggered { effect, target: bound_target, .. }
            if *effect == fixture.buff() && *bound_target == interrupted
    )));
    assert_eq!(h.attributes(interrupted).get(fixture.attack()), 10.0);
    assert_eq!(h.attributes(interrupted_target).get(fixture.attack()), 15.0);
    assert!(!h.tags(interrupted).has(fixture.marked()));
    assert!(!h.effects(interrupted_target).is_some_and(|effects| {
        effects
            .iter()
            .any(|e| e.definition == fixture.target_buff())
    }));
}

#[test]
fn multiple_cooldowns_shared_category_global_and_protection() {
    let fixture = Fixture::new();
    let shared = fixture.shared();
    let category = fixture.category();
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("instant")
            .shared_cooldown(shared, 5)
            .category_cooldown(category, 8),
        GameplayAbilityBuilder::new("alt").shared_cooldown(shared, 3),
        GameplayAbilityBuilder::new("cast").category_cooldown(category, 2),
    ]);
    let mut h = Harness::new(runtime);
    let actor = h.spawn("actor");
    h.request(actor, "instant");
    h.tick();
    let started = h
        .kinds(actor)
        .into_iter()
        .filter_map(|kind| match kind {
            GameplayAbilityEventKind::CooldownStarted { kind, ticks, .. } => Some((kind, ticks)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        started,
        vec![
            (CooldownKind::Shared(shared), 5),
            (CooldownKind::Category(category), 8),
        ]
    );
    {
        let registry = h.runtime().effect_registry();
        let effects = h.effects(actor).unwrap();
        assert_eq!(effects.len(), 2);
        assert!(effects.iter().all(|effect| {
            registry.get(effect.definition).unwrap().ownership == EffectOwnership::Protected
        }));
    }

    // Clear skips protected cooldown effects.
    let clear_order = h.producer.next_order();
    h.app.world_mut().write_message(EffectRequest {
        target: actor,
        order: clear_order,
        command: EffectCommand::Clear,
    });
    h.tick();
    assert_eq!(h.effects(actor).unwrap().len(), 2);

    h.take_events();
    h.request(actor, "alt");
    h.tick();
    assert!(rejected(
        &h.events,
        actor,
        AbilityFailureReason::OnCooldown(CooldownKind::Shared(shared))
    ));
    h.request(actor, "cast");
    h.tick();
    assert!(rejected(
        &h.events,
        actor,
        AbilityFailureReason::OnCooldown(CooldownKind::Category(category))
    ));

    // Explicit Remove still removes a protected cooldown instance.
    let shared_cd_effect = h
        .runtime()
        .effect_id("__actor_runtime.ability_gameplay.cooldown.instant.0")
        .unwrap();
    let category_cd_effect = h
        .runtime()
        .effect_id("__actor_runtime.ability_gameplay.cooldown.instant.1")
        .unwrap();
    let shared_instance = h
        .effects(actor)
        .unwrap()
        .iter()
        .find(|effect| effect.definition == shared_cd_effect)
        .unwrap()
        .instance;
    let remove_order = h.producer.next_order();
    h.app.world_mut().write_message(EffectRequest {
        target: actor,
        order: remove_order,
        command: EffectCommand::Remove {
            instance: shared_instance,
        },
    });
    h.tick();
    assert!(
        h.effects(actor)
            .unwrap()
            .iter()
            .all(|effect| effect.definition != shared_cd_effect)
    );
    assert!(
        h.effects(actor)
            .unwrap()
            .iter()
            .any(|effect| effect.definition == category_cd_effect)
    );
    h.take_events();
    h.request(actor, "cast");
    h.tick();
    assert!(rejected(
        &h.events,
        actor,
        AbilityFailureReason::OnCooldown(CooldownKind::Category(category))
    ));
    let category_instance = h
        .effects(actor)
        .unwrap()
        .iter()
        .find(|effect| effect.definition == category_cd_effect)
        .unwrap()
        .instance;
    let remove_order = h.producer.next_order();
    h.app.world_mut().write_message(EffectRequest {
        target: actor,
        order: remove_order,
        command: EffectCommand::Remove {
            instance: category_instance,
        },
    });
    h.tick();
    h.take_events();
    h.request(actor, "alt");
    h.tick();
    assert!(
        h.kinds(actor)
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::Started { .. }))
    );

    // Global cooldowns reject every new cast with a distinct reason.
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("instant").global_cooldown(3),
        GameplayAbilityBuilder::new("alt").cooldown(5),
    ]);
    let mut h = Harness::new(runtime);
    let actor = h.spawn("actor");
    h.request(actor, "instant");
    h.tick();
    assert!(h.kinds(actor).iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::CooldownStarted {
            kind: CooldownKind::Global,
            ticks: 3,
            ..
        }
    )));
    h.take_events();
    h.request(actor, "alt");
    h.tick();
    assert!(rejected(
        &h.events,
        actor,
        AbilityFailureReason::GlobalCooldown
    ));
    for _ in 0..5 {
        if h.effects(actor).is_none_or(ActiveEffects::is_empty) {
            break;
        }
        h.tick();
    }
    h.take_events();
    h.request(actor, "alt");
    h.tick();
    assert!(
        h.kinds(actor)
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::Started { .. }))
    );
}

#[test]
fn cooldown_start_execute_end_timings_and_interrupt_preserves_started() {
    let fixture = Fixture::new();
    let mana = fixture.mana();

    // Start timing begins during preparation and survives an interrupt.
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("cast")
            .cost(mana, 10.0)
            .cooldown_at(CooldownStartTiming::Start, CooldownKind::Independent, 4),
    ]);
    let mut h = Harness::new(runtime);
    let actor = h.spawn("actor");
    h.request(actor, "cast");
    h.tick();
    assert_eq!(h.action(actor).unwrap().phase, AbilityPhase::Preparing);
    assert!(h.kinds(actor).iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::CooldownStarted {
            kind: CooldownKind::Independent,
            ticks: 4,
            ..
        }
    )));
    assert_eq!(h.effects(actor).unwrap().len(), 1);
    let cancel_order = h.producer.next_order();
    h.app.world_mut().write_message(ActorMessage {
        target: actor,
        order: cancel_order,
        event: ActorEvent::CancelAbility,
    });
    h.tick();
    assert!(h.action(actor).is_none());
    assert!(h.kinds(actor).iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::Interrupted {
            reason: AbilityInterruptReason::Cancelled,
            ..
        }
    )));
    assert_eq!(
        h.effects(actor).unwrap().len(),
        1,
        "started cooldown is preserved across interrupt"
    );
    h.take_events();
    h.request(actor, "cast");
    h.tick();
    assert!(rejected(
        &h.events,
        actor,
        AbilityFailureReason::OnCooldown(CooldownKind::Independent)
    ));

    // Execute timing starts only when execution begins.
    let runtime = fixture.runtime(vec![GameplayAbilityBuilder::new("cast").cooldown_at(
        CooldownStartTiming::Execute,
        CooldownKind::Independent,
        3,
    )]);
    let mut h = Harness::new(runtime);
    let actor = h.spawn("actor");
    h.request(actor, "cast");
    h.tick();
    assert_eq!(h.action(actor).unwrap().phase, AbilityPhase::Preparing);
    assert!(
        !h.kinds(actor)
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::CooldownStarted { .. }))
    );
    assert!(h.effects(actor).is_none_or(ActiveEffects::is_empty));
    for _ in 0..5 {
        h.tick();
        if h.action(actor)
            .is_some_and(|action| action.phase == AbilityPhase::Executing)
        {
            break;
        }
    }
    assert_eq!(h.action(actor).unwrap().phase, AbilityPhase::Executing);
    assert!(h.kinds(actor).iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::CooldownStarted {
            kind: CooldownKind::Independent,
            ticks: 3,
            ..
        }
    )));
    let cancel_order = h.producer.next_order();
    h.app.world_mut().write_message(ActorMessage {
        target: actor,
        order: cancel_order,
        event: ActorEvent::CancelAbility,
    });
    h.tick();
    assert!(h.action(actor).is_none());
    assert_eq!(h.effects(actor).unwrap().len(), 1);

    // End timing starts only on a normal finish and is skipped on interrupt.
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("cast")
            .cost(mana, 5.0)
            .cooldown_at(CooldownStartTiming::End, CooldownKind::Independent, 2),
    ]);
    let mut h = Harness::new(runtime);
    let actor = h.spawn("actor");
    h.request(actor, "cast");
    h.tick();
    assert_eq!(h.action(actor).unwrap().phase, AbilityPhase::Preparing);
    let cancel_order = h.producer.next_order();
    h.app.world_mut().write_message(ActorMessage {
        target: actor,
        order: cancel_order,
        event: ActorEvent::CancelAbility,
    });
    h.tick();
    assert!(h.action(actor).is_none());
    assert!(
        !h.kinds(actor)
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::CooldownStarted { .. }))
    );
    assert_eq!(h.attributes(actor).get(mana), 100.0);
    h.take_events();
    h.request(actor, "cast");
    h.tick();
    for _ in 0..8 {
        if h.action(actor).is_none() {
            break;
        }
        h.tick();
    }
    assert!(h.action(actor).is_none());
    assert_eq!(h.attributes(actor).get(mana), 95.0);
    assert!(h.kinds(actor).iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::CooldownStarted {
            kind: CooldownKind::Independent,
            ticks: 2,
            ..
        }
    )));
    assert_eq!(h.effects(actor).unwrap().len(), 1);
}

#[test]
fn parts_restore_cross_actor_binding_and_cooldown_without_replay() {
    let fixture = Fixture::new();
    let setup = || {
        Harness::new(fixture.runtime(vec![GameplayAbilityBuilder::new("channel")
        .cost(fixture.mana(),10.).cooldown(5).effect_binding(AbilityEffectBinding::new(
            AbilityEffectTrigger::Execute,fixture.target_buff(),AbilityEffectTarget::Target))]))
    };
    let mut a = setup();
    let caster = a.spawn("actor");
    let target = a.spawn("actor");
    a.request_target(caster, "channel", target);
    a.tick();
    let mut b = setup();
    let t = b.app.world_mut().spawn_empty().id();
    let c = b.app.world_mut().spawn_empty().id();
    let p = WorldParts::capture(a.app.world())
        .unwrap()
        .try_map_entities(|e| {
            if e == caster {
                Ok(c)
            } else if e == target {
                Ok(t)
            } else {
                Err(())
            }
        })
        .unwrap();
    let mut bad = p.clone();
    bad.entities
        .iter_mut()
        .find_map(|e| e.gameplay.as_mut())
        .unwrap()
        .active[0]
        .bound_effects[0]
        .target = c;
    assert!(bad.restore(b.app.world_mut()).is_err());
    assert!(b.app.world().get::<ActorInstance>(t).is_none());
    p.restore(b.app.world_mut()).unwrap();
    assert!(b.app.world().resource::<Messages<EffectEvent>>().is_empty());
    assert!(
        b.app
            .world()
            .resource::<Messages<EffectReceipt>>()
            .is_empty()
    );
    assert_eq!(b.attributes(c).get(fixture.mana()), 90.);
    assert_eq!(b.attributes(t).get(fixture.attack()), 12.);
    assert_eq!(
        CooldownQuery::new(b.app.world()).independent_remaining(c, b.ability("channel")),
        5
    );
    b.app.world_mut().despawn(c);
    b.tick();
    assert_eq!(b.attributes(t).get(fixture.attack()), 10.);
}

#[test]
fn parts_restore_preparing_cast_requires_its_live_start_cooldown() {
    let fixture = Fixture::new();
    let setup = || {
        Harness::new(fixture.runtime(vec![
            GameplayAbilityBuilder::new("cast")
                .cost_at(CostTiming::Execute, fixture.mana(), 10.)
                .cooldown_at(CooldownStartTiming::Start, CooldownKind::Independent, 5),
        ]))
    };
    let mut source = setup();
    let actor = source.spawn("actor");
    source.request(actor, "cast");
    source.tick();
    let mut dest = setup();
    let restored = dest.app.world_mut().spawn_empty().id();
    let parts = WorldParts::capture(source.app.world())
        .unwrap()
        .try_map_entities(|_| Ok::<_, ()>(restored))
        .unwrap();
    let mut bad = parts.clone();
    bad.entities[0].gameplay.as_mut().unwrap().active[0]
        .cooldown_instances
        .clear();
    assert!(matches!(
        bad.restore(dest.app.world_mut()),
        Err(RestoreError::Ability { path, .. }) if path == "cooldown_instances"
    ));
    parts.restore(dest.app.world_mut()).unwrap();
    dest.tick();
    dest.tick();
    assert_eq!(
        dest.action(restored).unwrap().phase,
        AbilityPhase::Executing
    );
    assert_eq!(dest.attributes(restored).get(fixture.mana()), 90.);
}

#[test]
fn parts_restore_does_not_assign_a_replacement_cooldown_to_the_cast() {
    let fixture = Fixture::new();
    let setup =
        || Harness::new(fixture.runtime(vec![GameplayAbilityBuilder::new("channel").cooldown(1)]));
    let mut source = setup();
    let actor = source.spawn("actor");
    source.request(actor, "channel");
    source.tick();
    source.tick();
    let effect = source
        .runtime()
        .effect_id("__actor_runtime.ability_gameplay.cooldown.channel.0")
        .unwrap();
    source.app.world_mut().write_message(EffectRequest {
        target: actor,
        order: source.producer.next_order(),
        command: EffectCommand::Apply {
            effect,
            instigator: Some(actor),
        },
    });
    source.tick();
    let mut dest = setup();
    let restored = dest.app.world_mut().spawn_empty().id();
    let parts = WorldParts::capture(source.app.world())
        .unwrap()
        .try_map_entities(|_| Ok::<_, ()>(restored))
        .unwrap();
    let mut bad = parts.clone();
    let replacement = bad.entities[0].effects.as_ref().unwrap().instances[0].instance;
    bad.entities[0].gameplay.as_mut().unwrap().active[0]
        .cooldown_instances
        .push(replacement);
    assert!(matches!(
        bad.restore(dest.app.world_mut()),
        Err(RestoreError::Ability { path, .. }) if path == "cooldown_instances"
    ));
    parts.restore(dest.app.world_mut()).unwrap();
    assert_eq!(
        CooldownQuery::new(dest.app.world())
            .independent_remaining(restored, dest.ability("channel")),
        1
    );
}

#[test]
fn parts_restore_rejects_declared_bindings_before_their_trigger() {
    let fixture = Fixture::new();
    let triggers = [
        AbilityEffectTrigger::Execute,
        AbilityEffectTrigger::Recover,
        AbilityEffectTrigger::Periodic,
        AbilityEffectTrigger::End,
        AbilityEffectTrigger::Stop,
        AbilityEffectTrigger::Interrupt,
    ];
    let setup = || {
        let mut cast = GameplayAbilityBuilder::new("cast").periodic(2);
        for trigger in [AbilityEffectTrigger::Start].into_iter().chain(triggers) {
            cast = cast.effect_binding(AbilityEffectBinding::new(
                trigger,
                fixture.buff(),
                AbilityEffectTarget::Caster,
            ));
        }
        Harness::new(fixture.runtime(vec![cast]))
    };
    let mut source = setup();
    let actor = source.spawn("actor");
    source.request(actor, "cast");
    source.tick();
    let mut dest = setup();
    let restored = dest.app.world_mut().spawn_empty().id();
    let parts = WorldParts::capture(source.app.world())
        .unwrap()
        .try_map_entities(|_| Ok::<_, ()>(restored))
        .unwrap();
    for trigger in triggers {
        let mut bad = parts.clone();
        bad.entities[0].gameplay.as_mut().unwrap().active[0].bound_effects[0].trigger = trigger;
        assert!(
            matches!(
                bad.restore(dest.app.world_mut()),
                Err(RestoreError::Ability { path, .. }) if path == "binding"
            ),
            "{trigger:?}"
        );
    }
    parts.restore(dest.app.world_mut()).unwrap();
    assert_eq!(dest.attributes(restored).get(fixture.attack()), 15.);
}

#[test]
fn parts_restore_resumes_periodic_costs_on_the_original_cadence() {
    let fixture = Fixture::new();
    let setup = || {
        Harness::new(fixture.runtime(vec![
        GameplayAbilityBuilder::new("channel")
            .periodic(2)
            .cost_at(CostTiming::Periodic, fixture.mana(), 5.)
            .periodic_effect(fixture.buff(), AbilityEffectTarget::Caster),
    ]))
    };
    let mut source = setup();
    let actor = source.spawn("actor");
    source.request(actor, "channel");
    for _ in 0..4 {
        source.tick();
    }
    let mut dest = setup();
    let restored = dest.app.world_mut().spawn_empty().id();
    let parts = WorldParts::capture(source.app.world())
        .unwrap()
        .try_map_entities(|_| Ok::<_, ()>(restored))
        .unwrap();
    let mut bad = parts.clone();
    bad.entities[0].gameplay.as_mut().unwrap().active[0].periodic_next_tick =
        Some(parts.runtime.tick + 2);
    assert!(matches!(
        bad.restore(dest.app.world_mut()),
        Err(RestoreError::Ability { path, .. }) if path == "periodic_next_tick"
    ));
    let mut bad = parts.clone();
    bad.entities[0].effects.as_mut().unwrap().instances[0].start_tick = parts.runtime.tick;
    assert!(matches!(
        bad.restore(dest.app.world_mut()),
        Err(RestoreError::Ability { path, .. }) if path == "binding"
    ));
    parts.restore(dest.app.world_mut()).unwrap();
    assert_eq!(dest.attributes(restored).get(fixture.mana()), 95.);
    assert_eq!(dest.attributes(restored).get(fixture.attack()), 15.);
    for mana in [90., 90., 85.] {
        source.tick();
        dest.tick();
        assert_eq!(dest.attributes(restored).get(fixture.mana()), mana);
        assert_eq!(
            dest.attributes(restored).get(fixture.attack()),
            source.attributes(actor).get(fixture.attack())
        );
    }
}

#[test]
fn death_despawn_and_isolation_cleanup_active_abilities_and_bound_effects() {
    let fixture = Fixture::new();
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("channel")
            .cost(fixture.mana(), 10.0)
            .effect_binding(AbilityEffectBinding::new(
                AbilityEffectTrigger::Execute,
                fixture.target_buff(),
                AbilityEffectTarget::Target,
            )),
    ]);
    let mut h = Harness::new(runtime);

    // Death interrupts and removes the bound target effect.
    let actor = h.spawn("actor");
    let target = h.spawn("actor");
    h.request_target(actor, "channel", target);
    h.tick();
    assert_eq!(h.action(actor).unwrap().phase, AbilityPhase::Executing);
    assert_eq!(h.attributes(target).get(fixture.attack()), 12.0);
    let death_order = h.producer.next_order();
    h.app.world_mut().write_message(ActorMessage {
        target: actor,
        order: death_order,
        event: ActorEvent::Die,
    });
    h.tick();
    assert!(h.action(actor).is_none());
    assert!(h.kinds(actor).iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::Interrupted {
            reason: AbilityInterruptReason::Death,
            ..
        }
    )));
    assert_eq!(h.state(actor).unwrap().active_count(), 0);
    assert!(!h.effects(target).is_some_and(|effects| {
        effects
            .iter()
            .any(|effect| effect.definition == fixture.target_buff())
    }));
    assert_eq!(h.attributes(target).get(fixture.attack()), 10.0);

    // Despawning the caster cleans up target effects through binding tracking
    // and the effect instigator-lost lifecycle.
    let caster = h.spawn("actor");
    let despawn_target = h.spawn("actor");
    h.request_target(caster, "channel", despawn_target);
    h.tick();
    assert_eq!(h.attributes(despawn_target).get(fixture.attack()), 12.0);
    h.app.world_mut().entity_mut(caster).despawn();
    h.tick();
    assert!(!h.effects(despawn_target).is_some_and(|effects| {
        effects
            .iter()
            .any(|effect| effect.definition == fixture.target_buff())
    }));
    assert_eq!(h.attributes(despawn_target).get(fixture.attack()), 10.0);

    // Isolating the caster reports StateLost and cleans up its bound effects.
    let isolated = h.spawn("actor");
    let isolated_target = h.spawn("actor");
    h.request_target(isolated, "channel", isolated_target);
    h.tick();
    assert_eq!(h.attributes(isolated_target).get(fixture.attack()), 12.0);
    let removed = h
        .app
        .world_mut()
        .entity_mut(isolated)
        .take::<ActorInstance>()
        .unwrap();
    h.app.world_mut().entity_mut(isolated).insert(removed);
    h.take_events();
    h.tick();
    assert!(h.kinds(isolated).iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::Interrupted {
            reason: AbilityInterruptReason::StateLost,
            ..
        }
    )));
    assert_eq!(h.state(isolated).unwrap().active_count(), 0);
    assert_eq!(h.attributes(isolated_target).get(fixture.attack()), 10.0);
}

#[test]
fn additional_failure_reasons_target_policies_and_attribute_requirements() {
    let fixture = Fixture::new();
    let mana = fixture.mana();
    let attack = fixture.attack();
    let blocked = fixture.blocked();
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("cast").block_tags(TagQuery::new().with(blocked)),
        GameplayAbilityBuilder::new("instant").requires_target(true),
        GameplayAbilityBuilder::new("alt")
            .requires_target(true)
            .allow_self_target(true)
            .require_alive_target(false)
            .require_attribute_percent(mana, AttributeComparison::AtLeast, 50.0),
        GameplayAbilityBuilder::new("charge")
            .require_attribute(attack, AttributeComparison::GreaterThan, 9.0)
            .require_attribute(attack, AttributeComparison::AtMost, 10.0)
            .require_attribute(mana, AttributeComparison::LessThan, 101.0),
    ]);
    let mut h = Harness::new(runtime);
    let actor = h.spawn("actor");

    let blocked_id = h.runtime().tag_id("State.Blocked").unwrap();
    {
        let mut tags = h.app.world_mut().get_mut::<TagSet>(actor).unwrap();
        tags.grant(SourceToken(1), blocked_id);
    }
    h.request(actor, "cast");
    h.tick();
    assert!(rejected(&h.events, actor, AbilityFailureReason::BlockedTag));

    // Missing/dead/faulted actors.
    let dead = h.spawn("actor");
    let death_order = h.producer.next_order();
    h.app.world_mut().write_message(ActorMessage {
        target: dead,
        order: death_order,
        event: ActorEvent::Die,
    });
    h.tick();
    h.request(dead, "instant");
    h.tick();
    assert!(rejected(
        &h.events,
        dead,
        AbilityFailureReason::ActorUnavailable
    ));
    let missing = h.spawn("actor");
    h.app.world_mut().entity_mut(missing).despawn();
    h.request(missing, "instant");
    h.tick();
    assert!(rejected(
        &h.events,
        missing,
        AbilityFailureReason::ActorUnavailable
    ));
    let faulted = h.spawn("actor");
    let removed = h
        .app
        .world_mut()
        .entity_mut(faulted)
        .take::<ActorInstance>()
        .unwrap();
    h.app.world_mut().entity_mut(faulted).insert(removed);
    h.request(faulted, "instant");
    h.tick();
    assert!(rejected(
        &h.events,
        faulted,
        AbilityFailureReason::ActorUnavailable
    ));

    // Despawned target expires even when requiring a target.
    let attacker = h.spawn("actor");
    let target = h.spawn("actor");
    h.app.world_mut().entity_mut(target).despawn();
    h.request_target(attacker, "instant", target);
    h.tick();
    assert!(rejected(
        &h.events,
        attacker,
        AbilityFailureReason::TargetExpired
    ));

    // Policy allowing self and dead targets, plus percent-of-max attributes.
    let self_target = h.spawn("actor");
    h.request_target(self_target, "alt", self_target);
    h.tick();
    assert!(
        h.kinds(self_target)
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::Started { .. }))
    );
    let dead_target = h.spawn("actor");
    let death_order = h.producer.next_order();
    h.app.world_mut().write_message(ActorMessage {
        target: dead_target,
        order: death_order,
        event: ActorEvent::Die,
    });
    h.tick();
    let actor2 = h.spawn("actor");
    h.request_target(actor2, "alt", dead_target);
    h.tick();
    assert!(
        h.kinds(actor2)
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::Started { .. }))
    );

    let low_mana = h.spawn("actor");
    {
        let mut attrs = h.app.world_mut().get_mut::<AttributeSet>(low_mana).unwrap();
        attrs.set_base(mana, 49.0).unwrap();
        attrs.recalculate();
    }
    let self_low = h.spawn("actor");
    h.request_target(self_low, "alt", self_low);
    h.tick();
    // Wait: self_low starts with full mana; use low_mana actor instead.
    let low_actor = h.spawn("actor");
    {
        let mut attrs = h
            .app
            .world_mut()
            .get_mut::<AttributeSet>(low_actor)
            .unwrap();
        attrs.set_base(mana, 49.0).unwrap();
        attrs.recalculate();
    }
    h.take_events();
    h.request_target(low_actor, "alt", low_actor);
    h.tick();
    assert!(rejected(
        &h.events,
        low_actor,
        AbilityFailureReason::AttributeRequirementNotMet(mana)
    ));
    // 50% exactly satisfies AtLeast.
    let boundary_actor = h.spawn("actor");
    {
        let mut attrs = h
            .app
            .world_mut()
            .get_mut::<AttributeSet>(boundary_actor)
            .unwrap();
        attrs.set_base(mana, 50.0).unwrap();
        attrs.recalculate();
    }
    h.request_target(boundary_actor, "alt", boundary_actor);
    h.tick();
    assert!(
        h.kinds(boundary_actor)
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::Started { .. }))
    );

    // GreaterThan / AtMost / LessThan comparisons are checked together.
    let comp_actor = h.spawn("actor");
    h.request(comp_actor, "charge");
    h.tick();
    assert!(
        h.kinds(comp_actor)
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::Started { .. }))
    );
    let comp_fail = h.spawn("actor");
    {
        let mut attrs = h
            .app
            .world_mut()
            .get_mut::<AttributeSet>(comp_fail)
            .unwrap();
        attrs.set_base(attack, 9.0).unwrap();
        attrs.recalculate();
    }
    h.take_events();
    h.request(comp_fail, "charge");
    h.tick();
    assert!(rejected(
        &h.events,
        comp_fail,
        AbilityFailureReason::AttributeRequirementNotMet(attack)
    ));
    let _ = low_mana;
}

#[test]
fn charge_release_toggle_stop_and_control_bypass_checks() {
    let fixture = Fixture::new();
    let mana = fixture.mana();
    let ready = fixture.ready();
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("charge")
            .require_all_tags(TagQuery::new().with(ready))
            .cost(mana, 15.0)
            .cooldown(4),
        GameplayAbilityBuilder::new("toggle")
            .require_all_tags(TagQuery::new().with(ready))
            .cost(mana, 10.0)
            .cooldown(3),
        GameplayAbilityBuilder::new("instant"),
    ]);
    let mut h = Harness::new(runtime);

    // Charge: release (repeat while Preparing) is a control request that
    // bypasses tag/cost/cooldown validation.
    let charger = h.spawn("actor");
    {
        let mut tags = h.app.world_mut().get_mut::<TagSet>(charger).unwrap();
        tags.grant(SourceToken(1), ready);
    }
    h.request(charger, "charge");
    h.tick();
    assert_eq!(h.action(charger).unwrap().phase, AbilityPhase::Preparing);
    assert_eq!(h.attributes(charger).get(mana), 100.0);
    {
        let mut tags = h.app.world_mut().get_mut::<TagSet>(charger).unwrap();
        tags.remove_source(SourceToken(1));
    }
    h.request(charger, "charge");
    h.tick();
    assert_eq!(h.action(charger).unwrap().phase, AbilityPhase::Executing);
    assert_eq!(h.attributes(charger).get(mana), 85.0);
    for _ in 0..6 {
        if h.action(charger).is_none() {
            break;
        }
        h.tick();
    }
    assert!(h.action(charger).is_none());
    assert!(
        h.kinds(charger)
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::Finished { .. }))
    );

    // Toggle: on and off are control requests; non-repeat abilities are
    // rejected while the toggle is active.
    let toggler = h.spawn("actor");
    {
        let mut tags = h.app.world_mut().get_mut::<TagSet>(toggler).unwrap();
        tags.grant(SourceToken(1), ready);
    }
    h.request(toggler, "toggle");
    h.tick();
    assert_eq!(h.action(toggler).unwrap().phase, AbilityPhase::Executing);
    assert_eq!(h.attributes(toggler).get(mana), 90.0);
    h.request(toggler, "instant");
    h.tick();
    assert!(rejected(
        &h.events,
        toggler,
        AbilityFailureReason::StateNotAllowed
    ));
    {
        let mut tags = h.app.world_mut().get_mut::<TagSet>(toggler).unwrap();
        tags.remove_source(SourceToken(1));
    }
    h.request(toggler, "toggle");
    h.tick();
    assert_eq!(h.action(toggler).unwrap().phase, AbilityPhase::Recovering);
    h.tick();
    assert!(h.action(toggler).is_none());
    assert!(
        h.kinds(toggler)
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::Finished { .. }))
    );
}

#[test]
fn concurrent_identical_effect_bindings_keep_exact_instance_ownership() {
    let fixture = Fixture::new();
    let runtime = fixture.runtime(vec![GameplayAbilityBuilder::new("channel").effect_binding(
        AbilityEffectBinding::new(
            AbilityEffectTrigger::Execute,
            fixture.target_buff(),
            AbilityEffectTarget::Target,
        ),
    )]);
    let mut h = Harness::new(runtime);
    let caster_a = h.spawn("actor");
    let caster_b = h.spawn("actor");
    let target = h.spawn("actor");

    h.request_target(caster_a, "channel", target);
    h.request_target(caster_b, "channel", target);
    h.tick();
    assert_eq!(
        h.effects(target)
            .unwrap()
            .iter()
            .filter(|effect| effect.definition == fixture.target_buff())
            .count(),
        2
    );
    assert_eq!(h.attributes(target).get(fixture.attack()), 14.0);

    let bound_instance = |h: &Harness, caster: Entity| {
        h.state(caster)
            .unwrap()
            .active()
            .unwrap()
            .bound_effects
            .iter()
            .find(|bound| bound.effect == fixture.target_buff())
            .and_then(|bound| bound.instance)
            .unwrap()
    };
    let instance_a = bound_instance(&h, caster_a);
    let instance_b = bound_instance(&h, caster_b);
    assert_ne!(instance_a, instance_b);

    // Stopping caster A removes only A's instance; caster B's effect stays.
    h.request(caster_a, "channel");
    h.tick();
    h.tick();
    assert!(h.action(caster_a).is_none());
    assert_eq!(
        h.effects(target)
            .unwrap()
            .iter()
            .filter(|effect| effect.definition == fixture.target_buff())
            .map(|effect| effect.instance)
            .collect::<Vec<_>>(),
        vec![instance_b]
    );
    assert_eq!(h.attributes(target).get(fixture.attack()), 12.0);

    // Stopping caster B removes the remaining instance.
    h.request(caster_b, "channel");
    h.tick();
    h.tick();
    assert!(h.action(caster_b).is_none());
    assert!(!h.effects(target).is_some_and(|effects| {
        effects
            .iter()
            .any(|effect| effect.definition == fixture.target_buff())
    }));
    assert_eq!(h.attributes(target).get(fixture.attack()), 10.0);

    // Reusing the same skill binds a fresh instance to the new action.
    h.request_target(caster_a, "channel", target);
    h.tick();
    let rebound = h
        .state(caster_a)
        .unwrap()
        .active()
        .unwrap()
        .bound_effects
        .iter()
        .find(|bound| bound.effect == fixture.target_buff())
        .and_then(|bound| bound.instance)
        .unwrap();
    assert_ne!(rebound, instance_a);
    assert_eq!(h.attributes(target).get(fixture.attack()), 12.0);
}

#[test]
fn mana_drained_during_preparation_prevents_execute_success_and_cost() {
    let fixture = Fixture::new();
    let mana = fixture.mana();
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("cast")
            .cost_at(CostTiming::Execute, mana, 20.0)
            .cooldown_at(CooldownStartTiming::Execute, CooldownKind::Independent, 5)
            .effect_binding(AbilityEffectBinding::new(
                AbilityEffectTrigger::Execute,
                fixture.buff(),
                AbilityEffectTarget::Caster,
            )),
    ]);
    let mut h = Harness::new(runtime);
    let actor = h.spawn("actor");
    h.request(actor, "cast");
    h.tick();
    assert_eq!(h.action(actor).unwrap().phase, AbilityPhase::Preparing);

    // Drain the reserved resource while the cast is still preparing.
    {
        let mut attributes = h.app.world_mut().get_mut::<AttributeSet>(actor).unwrap();
        attributes.set_base(mana, 0.0).unwrap();
        attributes.recalculate();
    }
    for _ in 0..8 {
        if h.action(actor).is_none() {
            break;
        }
        h.tick();
    }
    assert!(h.action(actor).is_none());
    assert_eq!(h.attributes(actor).get(mana), 0.0);
    assert_eq!(h.effects(actor).map_or(0, ActiveEffects::len), 0);
    let kinds = h.kinds(actor);
    assert!(kinds.iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::Interrupted {
            reason: AbilityInterruptReason::ResourceDepleted(attribute),
            ..
        } if *attribute == mana
    )));
    assert!(
        !kinds
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::Executed { .. }))
    );
    assert!(
        !kinds
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::CostCommitted { .. }))
    );
    assert!(
        !kinds
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::CooldownStarted { .. }))
    );
    assert!(
        !kinds
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::EffectTriggered { .. }))
    );
    let state = h.state(actor).unwrap();
    assert!(state.is_idle());
    assert_eq!(state.reserved(mana), 0.0);
}

#[test]
fn multiple_resources_must_all_be_available_before_any_cost_is_committed() {
    let fixture = Fixture::new();
    let mana = fixture.mana();
    let health = fixture.health();
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("cast")
            .cost_at(CostTiming::Execute, mana, 20.0)
            .cost_at(CostTiming::Execute, health, 30.0)
            .cooldown_at(CooldownStartTiming::Execute, CooldownKind::Independent, 5)
            .effect_binding(AbilityEffectBinding::new(
                AbilityEffectTrigger::Execute,
                fixture.buff(),
                AbilityEffectTarget::Caster,
            )),
    ]);
    let mut h = Harness::new(runtime);
    let actor = h.spawn("actor");
    h.request(actor, "cast");
    h.tick();
    assert_eq!(h.action(actor).unwrap().phase, AbilityPhase::Preparing);
    {
        let mut attributes = h.app.world_mut().get_mut::<AttributeSet>(actor).unwrap();
        attributes.set_base(health, 10.0).unwrap();
        attributes.recalculate();
    }
    for _ in 0..8 {
        if h.action(actor).is_none() {
            break;
        }
        h.tick();
    }
    assert!(h.action(actor).is_none());
    assert_eq!(h.attributes(actor).get(mana), 100.0);
    assert_eq!(h.attributes(actor).get(health), 10.0);
    let kinds = h.kinds(actor);
    assert!(kinds.iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::Interrupted {
            reason: AbilityInterruptReason::ResourceDepleted(attribute),
            ..
        } if *attribute == health
    )));
    assert!(
        !kinds
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::Executed { .. }))
    );
    assert!(
        !kinds
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::CostCommitted { .. }))
    );
    assert!(
        !kinds
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::CooldownStarted { .. }))
    );
    assert!(
        !kinds
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::EffectTriggered { .. }))
    );
    assert!(h.state(actor).unwrap().is_idle());
}

#[test]
fn multi_resource_commit_failure_leaves_no_partial_write_residue() {
    let fixture = Fixture::new();
    let mana = fixture.mana();
    let health = fixture.health();
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("cast")
            .cost_at(CostTiming::Execute, mana, 20.0)
            .cost_at(CostTiming::Execute, health, 30.0)
            .cooldown_at(CooldownStartTiming::Execute, CooldownKind::Independent, 5)
            .effect_binding(AbilityEffectBinding::new(
                AbilityEffectTrigger::Execute,
                fixture.buff(),
                AbilityEffectTarget::Caster,
            )),
    ]);
    let mut h = Harness::new(runtime);
    let actor = h.spawn("actor");
    h.request(actor, "cast");
    h.tick();
    h.tick();
    assert_eq!(h.action(actor).unwrap().phase, AbilityPhase::Preparing);

    // Keep Health's settled current value stale while its pending base only
    // covers 20. Prevalidation observes the settled value; the atomic batch
    // write rejects the whole commitment and must not touch Mana's base.
    {
        let mut attributes = h.app.world_mut().get_mut::<AttributeSet>(actor).unwrap();
        attributes.consume(health, 80.0).unwrap();
        assert_eq!(attributes.base(health), 20.0);
        assert_eq!(attributes.get(health), 100.0);
    }
    h.tick();
    assert_eq!(h.attributes(actor).get(mana), 100.0);
    assert_eq!(h.attributes(actor).get(health), 20.0);
    assert_eq!(h.attributes(actor).base(mana), 100.0);
    let kinds = h.kinds(actor);
    assert!(kinds.iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::Interrupted {
            reason: AbilityInterruptReason::ResourceDepleted(attribute),
            ..
        } if *attribute == health
    )));
    assert!(
        !kinds
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::Executed { .. }))
    );
    assert!(
        !kinds
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::CostCommitted { .. }))
    );
    assert!(
        !kinds
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::CooldownStarted { .. }))
    );
    assert!(h.state(actor).unwrap().is_idle());
}

#[test]
fn target_destroyed_during_preparation_interrupts_without_execute_cost() {
    let fixture = Fixture::new();
    let mana = fixture.mana();
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("cast")
            .requires_target(true)
            .allow_self_target(false)
            .cost_at(CostTiming::Execute, mana, 20.0)
            .cooldown_at(CooldownStartTiming::Execute, CooldownKind::Independent, 5)
            .effect_binding(AbilityEffectBinding::new(
                AbilityEffectTrigger::Execute,
                fixture.target_buff(),
                AbilityEffectTarget::Target,
            )),
    ]);
    let mut h = Harness::new(runtime);
    let actor = h.spawn("actor");
    let target = h.spawn("actor");
    h.request_target(actor, "cast", target);
    h.tick();
    assert_eq!(h.action(actor).unwrap().phase, AbilityPhase::Preparing);
    h.app.world_mut().entity_mut(target).despawn();
    for _ in 0..8 {
        if h.action(actor).is_none() {
            break;
        }
        h.tick();
    }
    assert!(h.action(actor).is_none());
    assert_eq!(h.attributes(actor).get(mana), 100.0);
    assert_eq!(h.effects(actor).map_or(0, ActiveEffects::len), 0);
    let kinds = h.kinds(actor);
    assert!(kinds.iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::Interrupted {
            reason: AbilityInterruptReason::TargetLost,
            ..
        }
    )));
    assert!(
        !kinds
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::Executed { .. }))
    );
    assert!(
        !kinds
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::CostCommitted { .. }))
    );
    assert!(
        !kinds
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::CooldownStarted { .. }))
    );
    assert!(
        !kinds
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::EffectTriggered { .. }))
    );
    let state = h.state(actor).unwrap();
    assert!(state.is_idle());
    assert_eq!(state.reserved(mana), 0.0);
}

#[test]
fn committed_cast_keeps_costs_and_cooldown_when_target_effect_is_rejected() {
    let fixture = Fixture::new();
    let mana = fixture.mana();
    let attack = fixture.attack();
    let blocked = fixture.blocked();
    let effects = EffectRegistry::builder(&fixture.attributes, &fixture.tags)
        .effect(
            EffectDefinitionBuilder::new("immune_buff")
                .infinite()
                .modifier(EffectModifier {
                    attribute: attack,
                    operation: ModifierOp::Add(3.0),
                    priority: 0,
                })
                .requirements(EffectRequirements {
                    required_tags: TagQuery::new(),
                    blocked_tags: TagQuery::new().with(blocked),
                }),
        )
        .build()
        .unwrap();
    let immune_buff = effects.id("immune_buff").unwrap();
    let runtime = fixture
        .builder_with_effects(
            effects,
            vec![
                GameplayAbilityBuilder::new("cast")
                    .requires_target(true)
                    .allow_self_target(false)
                    .cost_at(CostTiming::Execute, mana, 10.0)
                    .cooldown_at(CooldownStartTiming::Execute, CooldownKind::Independent, 4)
                    .effect_binding(AbilityEffectBinding::new(
                        AbilityEffectTrigger::Execute,
                        immune_buff,
                        AbilityEffectTarget::Target,
                    )),
            ],
        )
        .build()
        .unwrap();
    let mut h = Harness::new(runtime);
    let actor = h.spawn("actor");
    let target = h.spawn("actor");
    h.request_target(actor, "cast", target);
    h.tick();
    assert_eq!(h.action(actor).unwrap().phase, AbilityPhase::Preparing);
    {
        let mut tags = h.app.world_mut().get_mut::<TagSet>(target).unwrap();
        tags.grant(SourceToken(1), blocked);
    }
    h.tick();
    h.tick();
    assert_eq!(h.action(actor).unwrap().phase, AbilityPhase::Executing);
    assert_eq!(h.attributes(actor).get(mana), 90.0);
    assert_eq!(h.attributes(target).get(attack), 10.0);
    assert_eq!(h.state(actor).unwrap().committed(mana), 10.0);
    assert_eq!(h.effects(actor).unwrap().len(), 1);
    assert_eq!(
        h.effects(target)
            .map_or(0, |effects| effects.iter().count()),
        0
    );
    let kinds = h.kinds(actor);
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::Executed { .. }))
    );
    assert!(kinds.iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::CostCommitted { attribute, amount, .. }
            if *attribute == mana && (*amount - 10.0).abs() < 1e-5
    )));
    assert!(kinds.iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::CooldownStarted {
            kind: CooldownKind::Independent,
            ticks: 4,
            ..
        }
    )));
    assert!(kinds.iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::EffectTriggered { effect, target: triggered, .. }
            if *effect == immune_buff && *triggered == target
    )));
    assert!(
        !kinds
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::Interrupted { .. }))
    );
    let effect_events = h
        .app
        .world_mut()
        .resource_mut::<Messages<EffectEvent>>()
        .drain()
        .collect::<Vec<_>>();
    assert!(effect_events.iter().any(|event| {
        event.target == target
            && matches!(
                event.kind,
                EffectEventKind::Rejected(EffectError::RequirementsNotMet)
            )
    }));
}

#[derive(Resource, Default)]
struct FaultBeforeEffectApply {
    actor: Option<Entity>,
}

fn fault_actor_before_effect_apply(world: &mut World) {
    let Some(actor) = world
        .get_resource::<FaultBeforeEffectApply>()
        .and_then(|trigger| trigger.actor)
    else {
        return;
    };
    let executing = world
        .get::<ActorInstance>(actor)
        .and_then(ActorInstance::action)
        .is_some_and(|action| action.phase == AbilityPhase::Executing);
    if !executing {
        return;
    }
    let removed = world.entity_mut(actor).take::<ActorInstance>().unwrap();
    world.entity_mut(actor).insert(removed);
    world.resource_mut::<FaultBeforeEffectApply>().actor = None;
}

#[test]
fn rejected_cooldown_request_reports_internal_error_and_recovers_after_payment() {
    let fixture = Fixture::new();
    let mana = fixture.mana();
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("cast")
            .cost_at(CostTiming::Execute, mana, 10.0)
            .cooldown_at(CooldownStartTiming::Execute, CooldownKind::Independent, 4),
    ]);
    let mut h = Harness::new(runtime);
    h.app.init_resource::<FaultBeforeEffectApply>();
    h.app.add_systems(
        FixedUpdate,
        fault_actor_before_effect_apply
            .after(EffectSet::CollectRequests)
            .before(EffectSet::ApplyEffects),
    );
    let actor = h.spawn("actor");
    h.request(actor, "cast");
    h.tick();
    assert_eq!(h.action(actor).unwrap().phase, AbilityPhase::Preparing);
    h.app
        .world_mut()
        .resource_mut::<FaultBeforeEffectApply>()
        .actor = Some(actor);
    h.tick();
    h.tick();

    assert_eq!(h.attributes(actor).get(mana), 90.0);
    assert_eq!(h.effects(actor).map_or(0, ActiveEffects::len), 0);
    let kinds = h.kinds(actor);
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::Executed { .. }))
    );
    assert!(kinds.iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::CostCommitted { attribute, amount, .. }
            if *attribute == mana && (*amount - 10.0).abs() < 1e-5
    )));
    assert!(
        !kinds
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::CooldownStarted { .. }))
    );
    assert!(kinds.iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::InternalError {
            error: AbilityInternalError::CooldownRejected {
                kind: CooldownKind::Independent,
                error: EffectError::TargetFaulted,
            },
            ..
        }
    )));
    assert!(kinds.iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::Interrupted {
            reason: AbilityInterruptReason::InternalError,
            ..
        }
    )));
    assert!(h.state(actor).unwrap().is_idle());
    let effect_events = h
        .app
        .world_mut()
        .resource_mut::<Messages<EffectEvent>>()
        .drain()
        .collect::<Vec<_>>();
    assert!(effect_events.iter().any(|event| matches!(
        event.kind,
        EffectEventKind::Rejected(EffectError::TargetFaulted)
    )));
}

#[test]
fn execution_excludes_own_started_cooldown_and_blocks_external_cooldown() {
    let fixture = Fixture::new();
    let mana = fixture.mana();
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("cast")
            .cost_at(CostTiming::Execute, mana, 10.0)
            .cooldown_at(CooldownStartTiming::Start, CooldownKind::Independent, 5),
    ]);
    let mut h = Harness::new(runtime);
    let actor = h.spawn("actor");
    h.request(actor, "cast");
    h.tick();
    h.tick();
    h.tick();
    assert_eq!(h.action(actor).unwrap().phase, AbilityPhase::Executing);
    assert_eq!(h.attributes(actor).get(mana), 90.0);
    let kinds = h.kinds(actor);
    assert!(
        kinds
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::Executed { .. }))
    );
    assert_eq!(
        kinds
            .iter()
            .filter(|kind| matches!(kind, GameplayAbilityEventKind::CooldownStarted { .. }))
            .count(),
        1
    );
    assert!(
        !kinds
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::Interrupted { .. }))
    );

    // An external global cooldown applied during preparation blocks execution
    // before Execute costs are committed.
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("cast").cost_at(CostTiming::Execute, mana, 20.0),
        GameplayAbilityBuilder::new("alt").global_cooldown(5),
    ]);
    let mut h = Harness::new(runtime);
    let actor = h.spawn("actor");
    let global_cooldown = h
        .runtime()
        .effect_id("__actor_runtime.ability_gameplay.cooldown.alt.0")
        .unwrap();
    h.request(actor, "cast");
    h.tick();
    assert_eq!(h.action(actor).unwrap().phase, AbilityPhase::Preparing);
    let order = h.producer.next_order();
    h.app.world_mut().write_message(EffectRequest {
        target: actor,
        order,
        command: EffectCommand::Apply {
            effect: global_cooldown,
            instigator: Some(actor),
        },
    });
    h.tick();
    h.tick();
    assert_eq!(h.attributes(actor).get(mana), 100.0);
    let kinds = h.kinds(actor);
    assert!(kinds.iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::Interrupted {
            reason: AbilityInterruptReason::CooldownBlocked(CooldownKind::Global),
            ..
        }
    )));
    assert!(
        !kinds
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::Executed { .. }))
    );
    assert!(
        !kinds
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::CostCommitted { .. }))
    );
    assert!(
        !kinds
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::CooldownStarted { .. }))
    );
    assert!(h.state(actor).unwrap().is_idle());
}

#[test]
fn five_existing_templates_remain_compatible_with_commit_consistency() {
    let fixture = Fixture::new();
    let mana = fixture.mana();
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("instant")
            .cost_at(CostTiming::Execute, mana, 5.0)
            .cooldown(3),
        GameplayAbilityBuilder::new("cast")
            .cost_at(CostTiming::Execute, mana, 5.0)
            .cooldown(3),
        GameplayAbilityBuilder::new("charge")
            .cost_at(CostTiming::Execute, mana, 5.0)
            .cooldown(3),
        GameplayAbilityBuilder::new("channel")
            .cost_at(CostTiming::Execute, mana, 5.0)
            .cooldown(3),
        GameplayAbilityBuilder::new("toggle")
            .cost_at(CostTiming::Execute, mana, 5.0)
            .cooldown(3),
    ]);
    let mut h = Harness::new(runtime);
    for name in ["instant", "cast", "charge", "channel", "toggle"] {
        let actor = h.spawn("actor");
        h.request(actor, name);
        h.tick();
        if name == "charge" {
            assert_eq!(h.action(actor).unwrap().phase, AbilityPhase::Preparing);
            h.request(actor, name);
            h.tick();
        }
        for _ in 0..8 {
            if h.kinds(actor)
                .iter()
                .any(|kind| matches!(kind, GameplayAbilityEventKind::Executed { .. }))
            {
                break;
            }
            h.tick();
        }
        let kinds = h.kinds(actor);
        assert!(
            kinds
                .iter()
                .any(|kind| matches!(kind, GameplayAbilityEventKind::Started { .. })),
            "{name} should start"
        );
        assert!(
            kinds
                .iter()
                .any(|kind| matches!(kind, GameplayAbilityEventKind::Executed { .. })),
            "{name} should execute"
        );
        assert!(
            kinds
                .iter()
                .any(|kind| matches!(kind, GameplayAbilityEventKind::CostCommitted { .. })),
            "{name} should commit cost"
        );
        assert_eq!(
            kinds
                .iter()
                .filter(|kind| matches!(kind, GameplayAbilityEventKind::CooldownStarted { .. }))
                .count(),
            1,
            "{name} should start exactly one cooldown"
        );
        assert_eq!(h.attributes(actor).get(mana), 95.0, "{name} cost once");
        if matches!(name, "channel" | "toggle") {
            h.request(actor, name);
        }
        for _ in 0..12 {
            if h.action(actor).is_none() {
                break;
            }
            h.tick();
        }
        assert!(h.action(actor).is_none(), "{name} should finish");
        assert!(
            h.kinds(actor)
                .iter()
                .any(|kind| matches!(kind, GameplayAbilityEventKind::Finished { .. })),
            "{name} should emit Finished"
        );
        let state = h.state(actor).unwrap();
        assert!(state.is_idle(), "{name} should be idle");
        assert_eq!(
            state.reserved(mana),
            0.0,
            "{name} should release reservations"
        );
    }
}

#[test]
fn raw_requests_cannot_bypass_validation_or_steal_activation_grants() {
    let fixture = Fixture::new();
    let mana = fixture.mana();
    let ready = fixture.ready();
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("instant")
            .require_all_tags(TagQuery::new().with(ready))
            .cost(mana, 10.0)
            .cooldown(5),
        GameplayAbilityBuilder::new("toggle")
            .cost(mana, 10.0)
            .cooldown(3),
    ]);
    let mut h = Harness::new(runtime);
    let actor = h.spawn("actor");
    let instant = h.ability("instant");

    // Direct raw request without a gameplay grant is ignored and does not
    // attach gameplay runtime state.
    let raw_order = h.producer.next_order();
    h.app.world_mut().write_message(ActorMessage {
        target: actor,
        order: raw_order,
        event: ActorEvent::RequestAbility(instant),
    });
    h.tick();
    assert!(h.state(actor).is_none());
    assert!(h.action(actor).is_none());
    assert_eq!(h.attributes(actor).get(mana), 100.0);
    assert!(h.effects(actor).is_none_or(ActiveEffects::is_empty));

    // Even when requirements are satisfied, a raw request still needs the
    // exact authoritative grant emitted by a validated GameplayAbilityRequest.
    {
        let mut tags = h.app.world_mut().get_mut::<TagSet>(actor).unwrap();
        tags.grant(SourceToken(1), ready);
    }
    let raw_order = h.producer.next_order();
    h.app.world_mut().write_message(ActorMessage {
        target: actor,
        order: raw_order,
        event: ActorEvent::RequestAbility(instant),
    });
    h.tick();
    assert!(h.action(actor).is_none());
    assert_eq!(h.attributes(actor).get(mana), 100.0);
    assert!(h.effects(actor).is_none_or(ActiveEffects::is_empty));

    // A raw request that sorts before a valid request cannot consume the valid
    // grant; the exact ordered request starts normally.
    let valid_order = ActorOrder {
        producer: h.producer.id(),
        sequence: 10,
    };
    let ability = h.ability("instant");
    h.app.world_mut().write_message(GameplayAbilityRequest {
        actor,
        ability,
        order: valid_order,
        target: None,
        expires_tick: None,
    });
    h.app.world_mut().write_message(ActorMessage {
        target: actor,
        order: ActorOrder {
            producer: valid_order.producer,
            sequence: valid_order.sequence - 5,
        },
        event: ActorEvent::RequestAbility(ability),
    });
    h.tick();
    assert!(
        h.kinds(actor)
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::Started { .. }))
    );
    assert_eq!(h.attributes(actor).get(mana), 90.0);
    assert_eq!(h.effects(actor).unwrap().len(), 1);

    // A raw message sharing the exact order rejects the whole group with
    // DuplicateOrder and leaves no reservation, cost, cooldown, or effect.
    let collision = h.spawn("actor");
    {
        let mut tags = h.app.world_mut().get_mut::<TagSet>(collision).unwrap();
        tags.grant(SourceToken(1), ready);
    }
    let collision_order = h.producer.next_order();
    h.app.world_mut().write_message(GameplayAbilityRequest {
        actor: collision,
        ability: instant,
        order: collision_order,
        target: None,
        expires_tick: None,
    });
    h.app.world_mut().write_message(ActorMessage {
        target: collision,
        order: collision_order,
        event: ActorEvent::RequestAbility(instant),
    });
    h.tick();
    assert!(rejected(
        &h.events,
        collision,
        AbilityFailureReason::DuplicateOrder
    ));
    assert!(h.action(collision).is_none());
    assert_eq!(h.attributes(collision).get(mana), 100.0);
    assert!(h.effects(collision).is_none_or(ActiveEffects::is_empty));
    if let Some(state) = h.state(collision) {
        assert!(state.is_idle());
        assert_eq!(state.reserved(mana), 0.0);
    }

    // Direct raw repeat requests cannot stop an active toggle; only a
    // validated control request with its own grant may do so.
    let toggler = h.spawn("actor");
    h.request(toggler, "toggle");
    h.tick();
    assert_eq!(h.action(toggler).unwrap().phase, AbilityPhase::Executing);
    assert_eq!(h.attributes(toggler).get(mana), 90.0);
    let toggle = h.ability("toggle");
    let raw_order = h.producer.next_order();
    h.app.world_mut().write_message(ActorMessage {
        target: toggler,
        order: raw_order,
        event: ActorEvent::RequestAbility(toggle),
    });
    h.tick();
    assert_eq!(h.action(toggler).unwrap().phase, AbilityPhase::Executing);
    assert_eq!(h.attributes(toggler).get(mana), 90.0);
    h.request(toggler, "toggle");
    h.tick();
    assert_eq!(h.action(toggler).unwrap().phase, AbilityPhase::Recovering);
    assert_eq!(h.attributes(toggler).get(mana), 90.0);
}

#[test]
fn duplicate_orders_reject_the_whole_group_atomically_in_any_input_order() {
    type Outcome = (Vec<(u64, AbilityId, GameplayAbilityEventKind)>, f32, usize);
    fn run(order: [&str; 2]) -> Outcome {
        let fixture = Fixture::new();
        let mana = fixture.mana();
        let runtime = fixture.runtime(vec![
            GameplayAbilityBuilder::new("instant")
                .cost(mana, 10.0)
                .cooldown(3),
            GameplayAbilityBuilder::new("alt")
                .cost(mana, 10.0)
                .cooldown(3),
        ]);
        let mut h = Harness::new(runtime);
        let actor = h.spawn("actor");
        let duplicate_order = h.producer.next_order();
        // Keep producer sequence advancing so the valid actor request has a
        // distinct order.
        let valid_actor = h.spawn("actor");
        for name in order {
            let ability = h.ability(name);
            h.app.world_mut().write_message(GameplayAbilityRequest {
                actor,
                ability,
                order: duplicate_order,
                target: None,
                expires_tick: None,
            });
        }
        h.request(valid_actor, "instant");
        h.tick();
        let rejected_count = h
            .events
            .iter()
            .filter(|event| {
                event.actor == actor
                    && matches!(
                        event.kind,
                        GameplayAbilityEventKind::Rejected(AbilityFailureReason::DuplicateOrder)
                    )
            })
            .count();
        assert_eq!(rejected_count, 2);
        assert!(
            !h.kinds(actor)
                .iter()
                .any(|kind| matches!(kind, GameplayAbilityEventKind::Started { .. }))
        );
        assert_eq!(h.attributes(actor).get(mana), 100.0);
        assert!(h.effects(actor).is_none_or(ActiveEffects::is_empty));
        if let Some(state) = h.state(actor) {
            assert!(state.is_idle());
            assert_eq!(state.reserved(mana), 0.0);
        }
        assert!(
            h.kinds(valid_actor)
                .iter()
                .any(|kind| matches!(kind, GameplayAbilityEventKind::Started { .. }))
        );
        let events = h
            .events
            .iter()
            .filter(|event| event.actor == actor)
            .map(|event| (event.actor.to_bits(), event.ability, event.kind.clone()))
            .collect();
        (events, h.attributes(valid_actor).get(mana), rejected_count)
    }

    let forward = run(["instant", "alt"]);
    let reversed = run(["alt", "instant"]);
    assert_eq!(forward.0, reversed.0);
    assert_eq!(forward.1, 90.0);
    assert_eq!(reversed.1, 90.0);
    assert_eq!(forward.2, 2);
}

#[test]
fn shared_stacking_remove_on_end_bindings_are_rejected_at_build_time() {
    use actor_runtime::StackingPolicy;
    let fixture = Fixture::new();
    let attack = fixture.attack();
    for stacking in [
        StackingPolicy::Refresh,
        StackingPolicy::Replace,
        StackingPolicy::Stack {
            max_stacks: 3,
            refresh_duration: true,
        },
    ] {
        let effects = EffectRegistry::builder(&fixture.attributes, &fixture.tags)
            .effect(
                EffectDefinitionBuilder::new("shared")
                    .infinite()
                    .stacking(stacking)
                    .modifier(EffectModifier {
                        attribute: attack,
                        operation: ModifierOp::Add(1.0),
                        priority: 0,
                    }),
            )
            .build()
            .unwrap();
        let shared = effects.id("shared").unwrap();
        let error = match fixture
            .builder_with_effects(
                effects.clone(),
                vec![GameplayAbilityBuilder::new("channel").effect_binding(
                    AbilityEffectBinding::new(
                        AbilityEffectTrigger::Execute,
                        shared,
                        AbilityEffectTarget::Target,
                    ),
                )],
            )
            .build()
        {
            Ok(_) => panic!("shared remove_on_end binding should fail validation"),
            Err(error) => error.to_string(),
        };
        assert!(
            error.contains("Independent stacking"),
            "unexpected build error: {error}"
        );
        fixture
            .builder_with_effects(
                effects,
                vec![
                    GameplayAbilityBuilder::new("channel").effect_binding(
                        AbilityEffectBinding::new(
                            AbilityEffectTrigger::Execute,
                            shared,
                            AbilityEffectTarget::Target,
                        )
                        .remove_on_end(false),
                    ),
                ],
            )
            .build()
            .unwrap();
    }
}

#[test]
fn instant_and_rejected_effects_do_not_leave_binding_records() {
    let fixture = Fixture::new();
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("channel")
            .periodic(1)
            .periodic_effect(fixture.restore_mana(), AbilityEffectTarget::Caster),
        GameplayAbilityBuilder::new("cast").effect_binding(AbilityEffectBinding::new(
            AbilityEffectTrigger::Execute,
            fixture.buff(),
            AbilityEffectTarget::Target,
        )),
    ]);
    let mut h = Harness::new(runtime);
    let actor = h.spawn("actor");
    h.request(actor, "channel");
    h.tick();
    assert_eq!(h.action(actor).unwrap().phase, AbilityPhase::Executing);
    // The execute-triggered path has no bindings; each periodic instant
    // result is unbound as soon as its receipt arrives.
    for _ in 0..20 {
        h.tick();
        let state = h.state(actor).unwrap();
        assert_eq!(state.active().unwrap().bound_effects.len(), 0);
    }
    let cancel = h.producer.next_order();
    h.app.world_mut().write_message(ActorMessage {
        target: actor,
        order: cancel,
        event: ActorEvent::CancelAbility,
    });
    h.tick();
    assert!(h.state(actor).unwrap().is_idle());

    // A rejected lifecycle effect leaves no bound record or removal request.
    let blocked = fixture.blocked();
    let actor = h.spawn("actor");
    let target = h.spawn("actor");
    {
        let mut tags = h.app.world_mut().get_mut::<TagSet>(target).unwrap();
        tags.grant(SourceToken(1), blocked);
    }
    let effects = EffectRegistry::builder(&fixture.attributes, &fixture.tags)
        .effect(
            EffectDefinitionBuilder::new("immune")
                .infinite()
                .requirements(EffectRequirements {
                    required_tags: TagQuery::new(),
                    blocked_tags: TagQuery::new().with(blocked),
                }),
        )
        .build()
        .unwrap();
    let immune = effects.id("immune").unwrap();
    let runtime = fixture
        .builder_with_effects(
            effects,
            vec![
                GameplayAbilityBuilder::new("channel").effect_binding(AbilityEffectBinding::new(
                    AbilityEffectTrigger::Execute,
                    immune,
                    AbilityEffectTarget::Target,
                )),
            ],
        )
        .build()
        .unwrap();
    let mut h = Harness::new(runtime);
    let actor2 = h.spawn("actor");
    let target2 = h.spawn("actor");
    {
        let mut tags = h.app.world_mut().get_mut::<TagSet>(target2).unwrap();
        tags.grant(SourceToken(1), blocked);
    }
    let _ = (actor, target);
    h.request_target(actor2, "channel", target2);
    h.tick();
    assert_eq!(h.action(actor2).unwrap().phase, AbilityPhase::Executing);
    let state = h.state(actor2).unwrap();
    assert_eq!(state.active().unwrap().bound_effects.len(), 0);
    assert_eq!(h.effects(target2).map_or(0, ActiveEffects::len), 0);
    // Ending the ability does not emit a stale removal for the rejected effect.
    h.take_events();
    let cancel = h.producer.next_order();
    h.app.world_mut().write_message(ActorMessage {
        target: actor2,
        order: cancel,
        event: ActorEvent::CancelAbility,
    });
    h.tick();
    assert!(h.state(actor2).unwrap().is_idle());
    let requests = h
        .app
        .world_mut()
        .resource_mut::<Messages<EffectRequest>>()
        .drain()
        .collect::<Vec<_>>();
    assert!(
        requests
            .iter()
            .all(|request| !matches!(request.command, EffectCommand::Remove { .. }))
    );
}

#[test]
fn effect_lifecycle_changes_release_bindings_without_touching_new_instances() {
    let fixture = Fixture::new();
    let runtime = fixture.runtime(vec![GameplayAbilityBuilder::new("channel").effect_binding(
        AbilityEffectBinding::new(
            AbilityEffectTrigger::Execute,
            fixture.target_buff(),
            AbilityEffectTarget::Target,
        ),
    )]);
    let mut h = Harness::new(runtime);
    let caster = h.spawn("actor");
    let target = h.spawn("actor");
    h.request_target(caster, "channel", target);
    h.tick();
    assert_eq!(h.attributes(target).get(fixture.attack()), 12.0);
    let old_instance = h
        .state(caster)
        .unwrap()
        .active()
        .unwrap()
        .bound_effects
        .first()
        .unwrap()
        .instance
        .unwrap();

    // External removal releases the owning binding immediately.
    let remove_order = h.producer.next_order();
    h.app.world_mut().write_message(EffectRequest {
        target,
        order: remove_order,
        command: EffectCommand::Remove {
            instance: old_instance,
        },
    });
    h.tick();
    assert_eq!(
        h.state(caster)
            .unwrap()
            .active()
            .unwrap()
            .bound_effects
            .len(),
        0
    );
    assert_eq!(h.attributes(target).get(fixture.attack()), 10.0);

    // A new instance of the same definition is independent of the old cast.
    let apply_order = h.producer.next_order();
    h.app.world_mut().write_message(EffectRequest {
        target,
        order: apply_order,
        command: EffectCommand::Apply {
            effect: fixture.target_buff(),
            instigator: None,
        },
    });
    h.tick();
    let new_instance = h
        .effects(target)
        .unwrap()
        .iter()
        .find(|effect| effect.definition == fixture.target_buff())
        .unwrap()
        .instance;
    assert_ne!(new_instance, old_instance);
    let cancel = h.producer.next_order();
    h.app.world_mut().write_message(ActorMessage {
        target: caster,
        order: cancel,
        event: ActorEvent::CancelAbility,
    });
    h.tick();
    h.tick();
    assert!(h.state(caster).unwrap().is_idle());
    assert_eq!(
        h.effects(target)
            .unwrap()
            .iter()
            .find(|effect| effect.definition == fixture.target_buff())
            .map(|effect| effect.instance),
        Some(new_instance)
    );
    assert_eq!(h.attributes(target).get(fixture.attack()), 12.0);
}

#[test]
fn long_periodic_effects_keep_binding_records_bounded() {
    let fixture = Fixture::new();
    let attack = fixture.attack();
    let mana = fixture.mana();
    let effects = EffectRegistry::builder(&fixture.attributes, &fixture.tags)
        .effect(
            EffectDefinitionBuilder::new("restore_mana")
                .instant()
                .execution(EffectExecution::Restore {
                    attribute: mana,
                    amount: 5.0,
                }),
        )
        .effect(
            EffectDefinitionBuilder::new("short_buff")
                .ticks(2)
                .modifier(EffectModifier {
                    attribute: attack,
                    operation: ModifierOp::Add(1.0),
                    priority: 0,
                }),
        )
        .build()
        .unwrap();
    let restore = effects.id("restore_mana").unwrap();
    let short = effects.id("short_buff").unwrap();
    let runtime = fixture
        .builder_with_effects(
            effects,
            vec![
                GameplayAbilityBuilder::new("channel")
                    .periodic(1)
                    .periodic_effect(restore, AbilityEffectTarget::Caster)
                    .periodic_binding(AbilityEffectBinding::new(
                        AbilityEffectTrigger::Periodic,
                        short,
                        AbilityEffectTarget::Caster,
                    )),
            ],
        )
        .build()
        .unwrap();
    let mut h = Harness::new(runtime);
    let actor = h.spawn("actor");
    h.request(actor, "channel");
    h.tick();
    let mut max_bound = 0;
    for _ in 0..100 {
        h.tick();
        let state = h.state(actor).unwrap();
        let bound = state
            .active()
            .map_or(0, |active| active.bound_effects.len());
        max_bound = max_bound.max(bound);
        assert!(bound <= 4, "binding records grew to {bound}");
    }
    assert!(max_bound >= 1);
    let cancel = h.producer.next_order();
    h.app.world_mut().write_message(ActorMessage {
        target: actor,
        order: cancel,
        event: ActorEvent::CancelAbility,
    });
    for _ in 0..6 {
        h.tick();
        if h.action(actor).is_none() {
            break;
        }
    }
    // A periodic request that raced with the stop tick is removed as soon as
    // its receipt arrives on the following tick.
    h.tick();
    h.tick();
    // Periodic effects still live at the end are removed; expired ones were
    // already unbound.
    assert_eq!(h.effects(actor).map_or(0, ActiveEffects::len), 0);
    assert!(h.state(actor).unwrap().is_idle());
}

#[derive(Component)]
struct TargetMarker;

#[derive(Component)]
struct ApprovedTarget;

fn approved_target_validator(world: &World, _caster: Entity, target: Entity) -> bool {
    world.get::<ApprovedTarget>(target).is_some()
}

fn send_targets(
    h: &mut Harness,
    actor: Entity,
    ability: &str,
    targets: AbilityTargets,
) -> ActorOrder {
    let ability = h.ability(ability);
    let order = h.producer.next_order();
    h.app
        .world_mut()
        .write_message(GameplayAbilityTargetRequest {
            actor,
            ability,
            order,
            targets,
            expires_tick: None,
        });
    order
}

#[test]
fn multi_target_requests_are_deterministic_deduplicated_and_pay_once() {
    let fixture = Fixture::new();
    let mana = fixture.mana();
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("instant")
            .target_kind(AbilityTargetKind::Entities)
            .requires_target(true)
            .max_targets(2)
            .cost(mana, 10.0)
            .cooldown(4)
            .effect_binding(
                AbilityEffectBinding::new(
                    AbilityEffectTrigger::Execute,
                    fixture.target_buff(),
                    AbilityEffectTarget::Target,
                )
                .remove_on_end(false),
            ),
    ]);
    let mut h = Harness::new(runtime);
    let caster = h.spawn("actor");
    let target_a = h.spawn("actor");
    let target_b = h.spawn("actor");
    let target_c = h.spawn("actor");

    // Duplicate and out-of-order targets are deduplicated and sorted by
    // Entity bits before filtering/truncation, and only the first max_targets
    // valid targets receive effects.
    let mut expected = [target_a, target_b, target_c];
    expected.sort_by_key(|entity| entity.to_bits());
    send_targets(
        &mut h,
        caster,
        "instant",
        AbilityTargets::entities([target_c, target_a, target_c, target_b, target_a]),
    );
    h.tick();

    assert_eq!(h.attributes(caster).get(mana), 90.0, "resource paid once");
    let cooldown_effects = h
        .effects(caster)
        .map_or(0, |effects| effects.iter().count());
    assert_eq!(cooldown_effects, 1, "cooldown started once");
    let triggered = h
        .kinds(caster)
        .into_iter()
        .filter_map(|kind| match kind {
            GameplayAbilityEventKind::EffectTriggered { target, .. } => Some(target),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(triggered, expected[..2].to_vec());
    for target in &expected[..2] {
        assert_eq!(h.attributes(*target).get(fixture.attack()), 12.0);
    }
    assert_eq!(h.attributes(expected[2]).get(fixture.attack()), 10.0);
}

#[test]
fn target_invalidation_policies_filter_cancel_or_allow_empty() {
    let fixture = Fixture::new();
    let mana = fixture.mana();

    // SkipInvalid drops dead targets deterministically and still pays once.
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("instant")
            .target_kind(AbilityTargetKind::Entities)
            .requires_target(true)
            .target_invalidation(AbilityTargetInvalidation::SkipInvalid)
            .cost(mana, 10.0)
            .effect_binding(
                AbilityEffectBinding::new(
                    AbilityEffectTrigger::Execute,
                    fixture.target_buff(),
                    AbilityEffectTarget::Target,
                )
                .remove_on_end(false),
            ),
    ]);
    let mut h = Harness::new(runtime);
    let caster = h.spawn("actor");
    let alive = h.spawn("actor");
    let dead = h.spawn("actor");
    let death = h.producer.next_order();
    h.app.world_mut().write_message(ActorMessage {
        target: dead,
        order: death,
        event: ActorEvent::Die,
    });
    h.tick();
    send_targets(
        &mut h,
        caster,
        "instant",
        AbilityTargets::entities([dead, alive]),
    );
    h.tick();
    assert_eq!(h.attributes(caster).get(mana), 90.0);
    assert_eq!(h.attributes(alive).get(fixture.attack()), 12.0);
    assert_eq!(h.attributes(dead).get(fixture.attack()), 10.0);
    assert!(
        h.kinds(caster)
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::Executed { .. }))
    );

    // AllowEmpty lets a required multi-target ability execute with zero valid
    // targets without applying target effects.
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("instant")
            .target_kind(AbilityTargetKind::Entities)
            .requires_target(true)
            .target_invalidation(AbilityTargetInvalidation::AllowEmpty)
            .cost(mana, 10.0)
            .effect_binding(
                AbilityEffectBinding::new(
                    AbilityEffectTrigger::Execute,
                    fixture.target_buff(),
                    AbilityEffectTarget::Target,
                )
                .remove_on_end(false),
            ),
    ]);
    let mut h = Harness::new(runtime);
    let caster = h.spawn("actor");
    let dead = h.spawn("actor");
    let death = h.producer.next_order();
    h.app.world_mut().write_message(ActorMessage {
        target: dead,
        order: death,
        event: ActorEvent::Die,
    });
    h.tick();
    send_targets(&mut h, caster, "instant", AbilityTargets::entities([dead]));
    h.tick();
    assert_eq!(h.attributes(caster).get(mana), 90.0);
    assert_eq!(h.attributes(dead).get(fixture.attack()), 10.0);
    assert!(
        h.kinds(caster)
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::Executed { .. }))
    );

    // Cancel rejects a request with a dead target before reserving anything.
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("instant")
            .target_kind(AbilityTargetKind::Entities)
            .requires_target(true)
            .cost(mana, 10.0),
    ]);
    let mut h = Harness::new(runtime);
    let caster = h.spawn("actor");
    let dead = h.spawn("actor");
    let death = h.producer.next_order();
    h.app.world_mut().write_message(ActorMessage {
        target: dead,
        order: death,
        event: ActorEvent::Die,
    });
    h.tick();
    h.take_events();
    send_targets(&mut h, caster, "instant", AbilityTargets::entities([dead]));
    h.tick();
    assert!(rejected(
        &h.events,
        caster,
        AbilityFailureReason::TargetExpired
    ));
    assert_eq!(h.attributes(caster).get(mana), 100.0);
    assert!(h.state(caster).is_none_or(GameplayAbilityState::is_idle));
}

#[test]
fn target_revalidation_during_preparation_and_reuse_safety() {
    let fixture = Fixture::new();
    let mana = fixture.mana();
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("cast")
            .target_kind(AbilityTargetKind::Entities)
            .requires_target(true)
            .target_invalidation(AbilityTargetInvalidation::SkipInvalid)
            .cost(mana, 10.0)
            .effect_binding(
                AbilityEffectBinding::new(
                    AbilityEffectTrigger::Execute,
                    fixture.target_buff(),
                    AbilityEffectTarget::Target,
                )
                .remove_on_end(false),
            ),
    ]);
    let mut h = Harness::new(runtime);
    let caster = h.spawn("actor");
    let lost = h.spawn("actor");
    let survivor = h.spawn("actor");
    send_targets(
        &mut h,
        caster,
        "cast",
        AbilityTargets::entities([lost, survivor]),
    );
    h.tick();
    assert_eq!(h.action(caster).unwrap().phase, AbilityPhase::Preparing);
    h.app.world_mut().entity_mut(lost).despawn();
    // Spawn a new entity that could occupy a recycled index; generational
    // entity identity must keep the old target separate.
    let replacement = h.spawn("actor");
    for _ in 0..8 {
        if h.action(caster).is_none() {
            break;
        }
        h.tick();
    }
    assert_eq!(h.attributes(caster).get(mana), 90.0);
    assert_eq!(h.attributes(survivor).get(fixture.attack()), 12.0);
    assert_eq!(h.attributes(replacement).get(fixture.attack()), 10.0);
    assert!(
        !h.kinds(caster)
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::Interrupted { .. }))
    );

    // Cancel policy interrupts execution when a target is lost during cast
    // preparation and commits no Execute cost.
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("cast")
            .target_kind(AbilityTargetKind::Entities)
            .requires_target(true)
            .cost(mana, 10.0)
            .effect_binding(
                AbilityEffectBinding::new(
                    AbilityEffectTrigger::Execute,
                    fixture.target_buff(),
                    AbilityEffectTarget::Target,
                )
                .remove_on_end(false),
            ),
    ]);
    let mut h = Harness::new(runtime);
    let caster = h.spawn("actor");
    let lost = h.spawn("actor");
    send_targets(&mut h, caster, "cast", AbilityTargets::entities([lost]));
    h.tick();
    h.app.world_mut().entity_mut(lost).despawn();
    for _ in 0..8 {
        if h.action(caster).is_none() {
            break;
        }
        h.tick();
    }
    assert_eq!(h.attributes(caster).get(mana), 100.0);
    assert!(h.kinds(caster).iter().any(|kind| matches!(
        kind,
        GameplayAbilityEventKind::Interrupted {
            reason: AbilityInterruptReason::TargetLost,
            ..
        }
    )));
}

#[test]
fn self_position_and_direction_targets_support_filters_and_validation() {
    let fixture = Fixture::new();

    // SelfTarget preserves the single-target convenience path.
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("instant")
            .target_kind(AbilityTargetKind::SelfTarget)
            .effect_binding(
                AbilityEffectBinding::new(
                    AbilityEffectTrigger::Execute,
                    fixture.buff(),
                    AbilityEffectTarget::Target,
                )
                .remove_on_end(false),
            ),
    ]);
    let mut h = Harness::new(runtime);
    let caster = h.spawn("actor");
    h.request(caster, "instant");
    h.tick();
    assert_eq!(h.attributes(caster).get(fixture.attack()), 15.0);

    // Position data is stored on the active instance; non-finite values are
    // rejected deterministically.
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("channel")
            .target_kind(AbilityTargetKind::Position)
            .target_invalidation(AbilityTargetInvalidation::AllowEmpty)
            .effect_binding(
                AbilityEffectBinding::new(
                    AbilityEffectTrigger::Execute,
                    fixture.buff(),
                    AbilityEffectTarget::Caster,
                )
                .remove_on_end(false),
            ),
    ]);
    let mut h = Harness::new(runtime);
    let caster = h.spawn("actor");
    send_targets(
        &mut h,
        caster,
        "channel",
        AbilityTargets::position([1.0, 2.5, -3.0]),
    );
    h.tick();
    assert_eq!(h.action(caster).unwrap().phase, AbilityPhase::Executing);
    let active = h.state(caster).unwrap().active().unwrap();
    assert_eq!(active.position, Some([1.0, 2.5, -3.0]));
    assert!(active.targets.is_empty());

    let bad = h.spawn("actor");
    send_targets(
        &mut h,
        bad,
        "channel",
        AbilityTargets::position([f32::NAN, 0.0, 0.0]),
    );
    h.tick();
    assert!(rejected(
        &h.events,
        bad,
        AbilityFailureReason::InvalidTarget
    ));

    // Direction requires a finite non-zero vector.
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("channel").target_kind(AbilityTargetKind::Direction),
    ]);
    let mut h = Harness::new(runtime);
    let caster = h.spawn("actor");
    send_targets(
        &mut h,
        caster,
        "channel",
        AbilityTargets::direction([0.0, 1.0, 0.0]),
    );
    h.tick();
    assert_eq!(
        h.state(caster).unwrap().active().unwrap().direction,
        Some([0.0, 1.0, 0.0])
    );
    let zero = h.spawn("actor");
    send_targets(
        &mut h,
        zero,
        "channel",
        AbilityTargets::direction([0.0, 0.0, 0.0]),
    );
    h.tick();
    assert!(rejected(
        &h.events,
        zero,
        AbilityFailureReason::InvalidTarget
    ));

    // Components, target tags, and custom validators compose deterministically.
    let fixture = Fixture::new();
    let ready = fixture.ready();
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("instant")
            .target_kind(AbilityTargetKind::Entities)
            .target_invalidation(AbilityTargetInvalidation::SkipInvalid)
            .require_target_component::<TargetMarker>()
            .require_target_tags(TagQuery::new().with(ready))
            .target_validator(approved_target_validator)
            .effect_binding(
                AbilityEffectBinding::new(
                    AbilityEffectTrigger::Execute,
                    fixture.target_buff(),
                    AbilityEffectTarget::Target,
                )
                .remove_on_end(false),
            ),
    ]);
    let mut h = Harness::new(runtime);
    let caster = h.spawn("actor");
    let valid = h.spawn("actor");
    let missing_component = h.spawn("actor");
    let missing_validator = h.spawn("actor");
    h.app.world_mut().entity_mut(valid).insert(TargetMarker);
    h.app.world_mut().entity_mut(valid).insert(ApprovedTarget);
    h.app
        .world_mut()
        .entity_mut(missing_validator)
        .insert(TargetMarker);
    h.app
        .world_mut()
        .entity_mut(missing_component)
        .insert(ApprovedTarget);
    for entity in [valid, missing_component, missing_validator] {
        let mut tags = h.app.world_mut().get_mut::<TagSet>(entity).unwrap();
        tags.grant(SourceToken(1), ready);
    }
    send_targets(
        &mut h,
        caster,
        "instant",
        AbilityTargets::entities([missing_component, valid, missing_validator]),
    );
    h.tick();
    assert_eq!(h.attributes(valid).get(fixture.attack()), 12.0);
    assert_eq!(h.attributes(missing_component).get(fixture.attack()), 10.0);
    assert_eq!(h.attributes(missing_validator).get(fixture.attack()), 10.0);
}

#[test]
fn invalid_targeting_combinations_are_rejected_at_build_time() {
    let fixture = Fixture::new();
    let cases = vec![
        (
            GameplayAbilityBuilder::new("instant")
                .target_kind(AbilityTargetKind::SelfTarget)
                .target_invalidation(AbilityTargetInvalidation::SkipInvalid),
            "SelfTarget only supports",
        ),
        (
            GameplayAbilityBuilder::new("instant")
                .target_kind(AbilityTargetKind::Entity)
                .max_targets(2),
            "at most one target",
        ),
        (
            GameplayAbilityBuilder::new("instant")
                .target_kind(AbilityTargetKind::Entities)
                .min_targets(3)
                .max_targets(2),
            "max_targets must be greater",
        ),
        (
            GameplayAbilityBuilder::new("instant")
                .target_kind(AbilityTargetKind::Position)
                .min_targets(1),
            "Position target kind does not use entity",
        ),
        (
            GameplayAbilityBuilder::new("instant")
                .target_kind(AbilityTargetKind::Direction)
                .target_invalidation(AbilityTargetInvalidation::KeepPosition),
            "Direction target kind supports",
        ),
        (
            GameplayAbilityBuilder::new("instant")
                .target_kind(AbilityTargetKind::Entity)
                .target_invalidation(AbilityTargetInvalidation::KeepPosition),
            "KeepPosition is only valid",
        ),
    ];
    for (builder, expected) in cases {
        let error = match fixture.builder(vec![builder]).build() {
            Ok(_) => panic!("expected build failure for {expected:?}"),
            Err(error) => error.to_string(),
        };
        assert!(
            error.contains(expected),
            "expected {expected:?} in {error:?}"
        );
    }
}

#[test]
fn ability_queries_are_read_only_and_match_actual_runtime_state() {
    let fixture = Fixture::new();
    let mana = fixture.mana();
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("instant")
            .cost(mana, 10.0)
            .cooldown(5),
        GameplayAbilityBuilder::new("channel")
            .cost(mana, 10.0)
            .effect_binding(AbilityEffectBinding::new(
                AbilityEffectTrigger::Execute,
                fixture.buff(),
                AbilityEffectTarget::Caster,
            )),
        GameplayAbilityBuilder::new("charge").cost(mana, 10.0),
    ]);
    let mut h = Harness::new(runtime);
    let actor = h.spawn("actor");
    let instant = h.ability("instant");
    let channel = h.ability("channel");
    let charge = h.ability("charge");

    // Before casting: availability succeeds, resources are projected without
    // reserving anything, and no cooldown is active.
    {
        let world = h.app.world();
        let query = GameplayAbilityQuery::new(world);
        assert_eq!(query.can_cast(actor, instant, None), Ok(()));
        let resources = query.resources(actor, instant);
        assert_eq!(resources.len(), 1);
        assert_eq!(resources[0].attribute, mana);
        assert_eq!(resources[0].expected_cost, 10.0);
        assert_eq!(resources[0].current, 100.0);
        assert_eq!(resources[0].reserved, 0.0);
        assert_eq!(resources[0].available, 100.0);
        assert!(resources[0].sufficient);
        let cooldown = query.cooldowns().status(actor, instant);
        assert!(!cooldown.on_cooldown);
        assert_eq!(cooldown.completion_ratio, 1.0);
        assert_eq!(
            query.cooldowns().earliest_usable_tick(actor, instant),
            world.resource::<ActorEffects>().tick()
        );
    }
    assert!(
        h.state(actor).is_none(),
        "queries must not lazily attach gameplay state"
    );

    let order = h.request(actor, "instant");
    assert!(order.sequence == 0);
    h.tick();
    let tick = h.app.world().resource::<ActorEffects>().tick();
    {
        let world = h.app.world();
        let query = GameplayAbilityQuery::new(world);
        assert_eq!(
            query.can_cast(actor, instant, None),
            Err(AbilityFailureReason::OnCooldown(CooldownKind::Independent))
        );
        let cooldown = query.cooldowns();
        assert_eq!(cooldown.independent_remaining(actor, instant), 5);
        assert_eq!(
            cooldown.remaining_for_key(actor, ResolvedCooldownKey::Ability(instant)),
            5
        );
        let status = cooldown.status(actor, instant);
        assert!(status.on_cooldown);
        assert_eq!(status.independent_remaining, 5);
        assert_eq!(status.total_remaining, 5);
        assert_eq!(status.total_ticks, 5);
        assert_eq!(status.completion_ratio, 0.0);
        assert_eq!(status.earliest_usable_tick, tick + 5);
        let resources = query.resources(actor, instant);
        assert_eq!(resources[0].current, 90.0);
        assert_eq!(resources[0].reserved, 0.0);
        assert!(resources[0].sufficient);
        assert!(query.active_abilities(actor).is_empty());
    }

    // Active status exposes phase, elapsed time, charge progress, targets and
    // bound effect instances without mutating anything.
    let channel_actor = h.spawn("actor");
    h.request(channel_actor, "channel");
    h.tick();
    let first_tick = h.app.world().resource::<ActorEffects>().tick();
    for _ in 0..2 {
        h.tick();
    }
    {
        let world = h.app.world();
        let query = GameplayAbilityQuery::new(world);
        let status = query.status(channel_actor, channel).unwrap();
        assert_eq!(status.phase, AbilityPhase::Executing);
        assert_eq!(status.started_tick, first_tick);
        assert_eq!(status.elapsed_ticks, 2);
        assert!(status.executed_tick.is_some());
        assert_eq!(
            status.action,
            query.active_for(channel_actor, channel).unwrap().action
        );
        assert_eq!(query.active_abilities(channel_actor).len(), 1);
        let bound = query.bound_effect_instances(channel_actor, channel);
        assert_eq!(bound.len(), 1);
        assert_eq!(status.bound_effects.len(), 1);
        assert_eq!(query.resources(channel_actor, channel)[0].available, 90.0);
    }
    let events_before = h.events.len();
    {
        let world = h.app.world();
        let query = GameplayAbilityQuery::new(world);
        let _ = query.can_cast(channel_actor, charge, None);
        let _ = query.resources(channel_actor, charge);
        let _ = query.status(channel_actor, channel);
    }
    assert_eq!(
        h.events.len(),
        events_before,
        "read-only queries must not emit gameplay events"
    );

    let charger = h.spawn("actor");
    h.request(charger, "charge");
    h.tick();
    h.tick();
    {
        let world = h.app.world();
        let query = GameplayAbilityQuery::new(world);
        let status = query.status(charger, charge).unwrap();
        assert_eq!(status.phase, AbilityPhase::Preparing);
        assert_eq!(status.charged_ticks, Some(1));
        assert_eq!(status.elapsed_ticks, 1);
        assert_eq!(query.resources(charger, charge)[0].reserved, 10.0);
    }
}

#[test]
fn cooldown_queries_and_deterministic_controls_cover_all_types() {
    let fixture = Fixture::new();
    let mana = fixture.mana();
    let shared = fixture.shared();
    let category = fixture.category();
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("instant")
            .cost(mana, 10.0)
            .cooldown(10)
            .shared_cooldown(shared, 8)
            .category_cooldown(category, 12)
            .global_cooldown(30),
        GameplayAbilityBuilder::new("alt").shared_cooldown(shared, 8),
        GameplayAbilityBuilder::new("cast").category_cooldown(category, 12),
    ]);
    let mut h = Harness::new(runtime);
    let actor = h.spawn("actor");
    let instant = h.ability("instant");
    let alt = h.ability("alt");
    let cast = h.ability("cast");

    h.request(actor, "instant");
    h.tick();
    {
        let world = h.app.world();
        let cooldown = GameplayAbilityQuery::new(world).cooldowns();
        assert_eq!(cooldown.independent_remaining(actor, instant), 10);
        assert_eq!(cooldown.shared_remaining(actor, shared), 8);
        assert_eq!(cooldown.category_remaining(actor, category), 12);
        assert_eq!(cooldown.global_remaining(actor), 30);
        assert!(cooldown.is_on_cooldown(actor, alt));
        assert!(cooldown.is_on_cooldown(actor, cast));
        let status = cooldown.status(actor, instant);
        assert_eq!(status.independent_remaining, 10);
        assert_eq!(status.shared_remaining, 8);
        assert_eq!(status.category_remaining, 12);
        assert_eq!(status.global_remaining, 30);
        assert_eq!(status.total_remaining, 30);
        assert_eq!(
            status.earliest_usable_tick,
            world.resource::<ActorEffects>().tick() + 30
        );
        let entries = cooldown.entries(actor, instant);
        assert_eq!(entries.len(), 4);
        assert!(entries.iter().all(|entry| entry.remaining_ticks > 0));
    }

    let command = |h: &mut Harness, command: CooldownCommand| {
        let order = h.producer.next_order();
        h.app.world_mut().write_message(GameplayCooldownRequest {
            actor,
            order,
            command,
        });
    };

    // Shorten the independent cooldown.
    command(
        &mut h,
        CooldownCommand::AdjustRemaining {
            target: CooldownTarget::Ability(instant),
            delta: -4,
        },
    );
    h.tick();
    {
        let world = h.app.world();
        let cooldown = GameplayAbilityQuery::new(world).cooldowns();
        // One tick elapsed (remaining 9) then -4 => 5 remaining.
        assert_eq!(cooldown.independent_remaining(actor, instant), 5);
    }
    // Set a new remaining duration and then extend it.
    command(
        &mut h,
        CooldownCommand::SetRemaining {
            target: CooldownTarget::Ability(instant),
            ticks: 20,
        },
    );
    h.tick();
    command(
        &mut h,
        CooldownCommand::AdjustRemaining {
            target: CooldownTarget::Ability(instant),
            delta: 5,
        },
    );
    h.tick();
    {
        let world = h.app.world();
        let cooldown = GameplayAbilityQuery::new(world).cooldowns();
        // 20 set, then one tick passes before +5 => 24 remaining.
        assert_eq!(cooldown.independent_remaining(actor, instant), 24);
    }
    // Reset shared group removes the shared cooldown for every ability, while
    // category/global/independent entries remain.
    command(
        &mut h,
        CooldownCommand::Reset {
            target: CooldownTarget::Shared(shared),
        },
    );
    h.tick();
    {
        let world = h.app.world();
        let cooldown = GameplayAbilityQuery::new(world).cooldowns();
        assert_eq!(cooldown.shared_remaining(actor, shared), 0);
        assert!(cooldown.category_remaining(actor, category) > 0);
        assert!(cooldown.global_remaining(actor) > 0);
        assert!(cooldown.independent_remaining(actor, instant) > 0);
    }
    // Batch category modification affects every category cooldown key.
    command(
        &mut h,
        CooldownCommand::SetRemaining {
            target: CooldownTarget::Category(category),
            ticks: 2,
        },
    );
    h.tick();
    command(
        &mut h,
        CooldownCommand::Reset {
            target: CooldownTarget::Category(category),
        },
    );
    h.tick();
    command(
        &mut h,
        CooldownCommand::Reset {
            target: CooldownTarget::Global,
        },
    );
    h.tick();
    command(
        &mut h,
        CooldownCommand::Reset {
            target: CooldownTarget::Ability(instant),
        },
    );
    h.tick();
    {
        let world = h.app.world();
        let cooldown = GameplayAbilityQuery::new(world).cooldowns();
        assert_eq!(cooldown.category_remaining(actor, category), 0);
        assert_eq!(cooldown.global_remaining(actor), 0);
        assert_eq!(cooldown.independent_remaining(actor, instant), 0);
        assert!(!cooldown.is_on_cooldown(actor, instant));
    }
    h.request(actor, "instant");
    h.tick();
    assert!(
        h.kinds(actor)
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::Started { .. }))
    );
    assert!(
        h.kinds(actor)
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::CooldownChanged { .. }))
    );
    assert!(
        h.kinds(actor)
            .iter()
            .any(|kind| matches!(kind, GameplayAbilityEventKind::CooldownStarted { .. }))
    );
}

#[test]
fn randomized_gameplay_operations_preserve_runtime_invariants() {
    let seed: u64 = 0x5eed_1234_abcd_0001;
    let fixture = Fixture::new();
    let mana = fixture.mana();
    let health = fixture.health();
    let ready = fixture.ready();
    let shared = fixture.shared();
    let category = fixture.category();
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("instant")
            .cost(mana, 5.0)
            .cooldown_at(CooldownStartTiming::Execute, CooldownKind::Independent, 6)
            .effect_binding(
                AbilityEffectBinding::new(
                    AbilityEffectTrigger::Execute,
                    fixture.target_buff(),
                    AbilityEffectTarget::Target,
                )
                .remove_on_end(false),
            ),
        GameplayAbilityBuilder::new("cast")
            .require_all_tags(TagQuery::new().with(ready))
            .cost_at(CostTiming::Start, mana, 3.0)
            .cost_at(CostTiming::Execute, mana, 4.0)
            .cooldown_at(CooldownStartTiming::Start, CooldownKind::Shared(shared), 5)
            .effect_binding(
                AbilityEffectBinding::new(
                    AbilityEffectTrigger::Execute,
                    fixture.buff(),
                    AbilityEffectTarget::Caster,
                )
                .remove_on_end(false),
            ),
        GameplayAbilityBuilder::new("charge")
            .cost(mana, 6.0)
            .effect_binding(
                AbilityEffectBinding::new(
                    AbilityEffectTrigger::Interrupt,
                    fixture.target_buff(),
                    AbilityEffectTarget::Caster,
                )
                .remove_on_end(false),
            ),
        GameplayAbilityBuilder::new("channel")
            .cost_at(CostTiming::Periodic, mana, 1.0)
            .periodic(1)
            .cooldown_at(
                CooldownStartTiming::Execute,
                CooldownKind::Category(category),
                4,
            )
            .periodic_effect(fixture.restore_mana(), AbilityEffectTarget::Caster),
        GameplayAbilityBuilder::new("toggle")
            .cost(mana, 2.0)
            .cooldown_at(CooldownStartTiming::Execute, CooldownKind::Global, 3)
            .effect_binding(
                AbilityEffectBinding::new(
                    AbilityEffectTrigger::Start,
                    fixture.buff(),
                    AbilityEffectTarget::Caster,
                )
                .remove_on_end(true),
            ),
    ]);
    let mut h = Harness::new(runtime);
    let mut actors = (0..6).map(|_| h.spawn("actor")).collect::<Vec<_>>();
    let abilities = ["instant", "cast", "charge", "channel", "toggle"];
    let instant_ability = h.ability("instant");
    let mut state = seed;
    let mut next = || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        state >> 33
    };

    for step in 0..80u64 {
        let actor = actors[(next() as usize) % actors.len()];
        let target = actors[(next() as usize) % actors.len()];
        match next() % 12 {
            0..=3 => {
                let name = abilities[(next() as usize) % abilities.len()];
                let ability = h.ability(name);
                let order = h.producer.next_order();
                if next().is_multiple_of(2) {
                    h.request_target(actor, name, target);
                } else {
                    h.app.world_mut().write_message(GameplayAbilityRequest {
                        actor,
                        ability,
                        order,
                        target: None,
                        expires_tick: None,
                    });
                }
            }
            4 => {
                let order = h.producer.next_order();
                h.app.world_mut().write_message(ActorMessage {
                    target: actor,
                    order,
                    event: ActorEvent::CancelAbility,
                });
            }
            5 => {
                let order = h.producer.next_order();
                h.app.world_mut().write_message(GameplayCooldownRequest {
                    actor,
                    order,
                    command: CooldownCommand::Reset {
                        target: CooldownTarget::Category(category),
                    },
                });
            }
            6 => {
                let order = h.producer.next_order();
                h.app.world_mut().write_message(GameplayCooldownRequest {
                    actor,
                    order,
                    command: CooldownCommand::AdjustRemaining {
                        target: CooldownTarget::Ability(instant_ability),
                        delta: if next().is_multiple_of(2) { -2 } else { 3 },
                    },
                });
            }
            7 => {
                if let Some(mut attrs) = h.app.world_mut().get_mut::<AttributeSet>(actor) {
                    let value = (next() % 50) as f32 + 30.0;
                    attrs.set_base(mana, value).unwrap();
                    attrs.recalculate();
                }
            }
            8 => {
                let mut tags = h.app.world_mut().get_mut::<TagSet>(actor).unwrap();
                tags.grant(SourceToken(1), ready);
            }
            9 => {
                let mut tags = h.app.world_mut().get_mut::<TagSet>(actor).unwrap();
                tags.remove_source(SourceToken(1));
            }
            10 => {
                let order = h.producer.next_order();
                h.app.world_mut().write_message(EffectRequest {
                    target,
                    order,
                    command: EffectCommand::Apply {
                        effect: fixture.target_buff(),
                        instigator: Some(actor),
                    },
                });
            }
            _ => {
                let fresh = h.spawn("actor");
                let slot = (next() as usize) % actors.len();
                actors[slot] = fresh;
            }
        }
        h.tick();
        h.take_events();
        for &current in &actors {
            let Some(state) = h.state(current) else {
                continue;
            };
            // Unique action identities and phase/target consistency.
            let mut seen = std::collections::HashSet::new();
            for active in state.active_abilities() {
                assert!(
                    seen.insert(active.action),
                    "seed={seed} step={step}: duplicate active action"
                );
                let intent = h.action(current);
                assert_eq!(
                    intent.map(|intent| intent.instance),
                    Some(active.action),
                    "seed={seed} step={step}: active runtime out of sync with state machine"
                );
                assert_eq!(intent.map(|intent| intent.ability), Some(active.ability));
                if state.is_idle() {
                    assert_eq!(state.reserved(mana), 0.0);
                    assert_eq!(state.reserved(health), 0.0);
                    for attr in [mana, health] {
                        assert_eq!(active.reserved(attr), 0.0);
                    }
                }
                for bound in active.bound_effects.iter() {
                    if let Some(instance) = bound.instance {
                        assert!(
                            h.app
                                .world()
                                .get::<ActiveEffects>(bound.target)
                                .is_some_and(|effects| effects.get(instance).is_some()),
                            "seed={seed} step={step}: bound effect missing from target"
                        );
                        let has_record = h
                            .state(current)
                            .unwrap()
                            .active_by_action(active.action)
                            .unwrap()
                            .bound_effects
                            .iter()
                            .any(|candidate| candidate.instance == Some(instance));
                        assert!(has_record);
                    }
                }
            }
            // Cooldown query entries must correspond to live cooldown effects.
            let query = GameplayAbilityQuery::new(h.app.world());
            let cooldowns = query.cooldowns();
            let active_cooldown_effects = h.effects(current).map_or(0, |effects| {
                effects
                    .iter()
                    .filter(|effect| {
                        h.runtime()
                            .effect_registry()
                            .name(effect.definition)
                            .is_some_and(|name| {
                                name.starts_with("__actor_runtime.ability_gameplay.cooldown.")
                            })
                    })
                    .count()
            });
            let mut queried = 0;
            for ability_name in abilities {
                let ability = h.runtime().ability_id(ability_name).unwrap();
                queried = queried.max(
                    cooldowns
                        .entries(current, ability)
                        .iter()
                        .filter(|entry| entry.remaining_ticks > 0)
                        .count(),
                );
            }
            assert!(
                queried <= active_cooldown_effects.max(1),
                "seed={seed} step={step}: cooldown query out of sync ({queried} vs {active_cooldown_effects})"
            );
        }
    }
}

type GameplaySnapshot = (
    Vec<(u64, AbilityId, GameplayAbilityEventKind)>,
    Vec<(f32, f32, f32, usize, usize)>,
    Vec<(Option<AbilityPhase>, usize, u64)>,
);

fn randomized_gameplay_snapshot(mode: ActorDispatchMode) -> GameplaySnapshot {
    type Snapshot = (
        Vec<(u64, AbilityId, GameplayAbilityEventKind)>,
        Vec<(f32, f32, f32, usize, usize)>,
        Vec<(Option<AbilityPhase>, usize, u64)>,
    );

    fn run(mode: ActorDispatchMode) -> Snapshot {
        let fixture = Fixture::new();
        let mana = fixture.mana();
        let health = fixture.health();
        let ready = fixture.ready();
        let runtime = fixture.runtime(vec![
            GameplayAbilityBuilder::new("instant")
                .cost(mana, 4.0)
                .cooldown(5)
                .effect_binding(
                    AbilityEffectBinding::new(
                        AbilityEffectTrigger::Execute,
                        fixture.target_buff(),
                        AbilityEffectTarget::Target,
                    )
                    .remove_on_end(false),
                ),
            GameplayAbilityBuilder::new("cast")
                .require_all_tags(TagQuery::new().with(ready))
                .cost_at(CostTiming::Start, mana, 2.0)
                .cost_at(CostTiming::Execute, mana, 3.0)
                .cooldown_at(
                    CooldownStartTiming::Execute,
                    CooldownKind::Category(fixture.category()),
                    4,
                ),
            GameplayAbilityBuilder::new("charge")
                .cost(mana, 5.0)
                .effect_binding(AbilityEffectBinding::new(
                    AbilityEffectTrigger::Interrupt,
                    fixture.target_buff(),
                    AbilityEffectTarget::Caster,
                )),
            GameplayAbilityBuilder::new("channel")
                .periodic(2)
                .cost_at(CostTiming::Periodic, mana, 1.0)
                .periodic_effect(fixture.restore_mana(), AbilityEffectTarget::Caster),
            GameplayAbilityBuilder::new("toggle")
                .cost(mana, 2.0)
                .effect_binding(AbilityEffectBinding::new(
                    AbilityEffectTrigger::Start,
                    fixture.buff(),
                    AbilityEffectTarget::Caster,
                )),
        ]);
        let mut h = Harness::new(runtime);
        h.app.insert_resource(mode);
        let actors = (0..8).map(|_| h.spawn("actor")).collect::<Vec<_>>();
        for &actor in &actors {
            let mut tags = h.app.world_mut().get_mut::<TagSet>(actor).unwrap();
            tags.grant(SourceToken(1), ready);
        }
        let abilities = ["instant", "cast", "charge", "channel", "toggle"];
        let instant_ability = h.ability("instant");
        let mut state: u64 = 0xfeed_beef_1234_5678;
        let mut next = || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            state >> 33
        };
        for tick in 0..48u64 {
            for (index, &actor) in actors.iter().enumerate() {
                let selector = (next() + index as u64 + tick) % 10;
                match selector {
                    0..=3 => {
                        let name = abilities[(next() as usize) % abilities.len()];
                        let _ = h.producer.next_order();
                        h.request_target(actor, name, actors[(index + 1) % actors.len()]);
                    }
                    4 => {
                        h.request(actor, "instant");
                    }
                    5 => {
                        let order = h.producer.next_order();
                        h.app.world_mut().write_message(ActorMessage {
                            target: actor,
                            order,
                            event: ActorEvent::CancelAbility,
                        });
                    }
                    6 => {
                        let order = h.producer.next_order();
                        h.app.world_mut().write_message(GameplayCooldownRequest {
                            actor,
                            order,
                            command: CooldownCommand::SetRemaining {
                                target: CooldownTarget::Ability(instant_ability),
                                ticks: 3,
                            },
                        });
                    }
                    7 => {
                        let order = h.producer.next_order();
                        h.app.world_mut().write_message(EffectRequest {
                            target: actors[(index + 2) % actors.len()],
                            order,
                            command: EffectCommand::Apply {
                                effect: fixture.target_buff(),
                                instigator: Some(actor),
                            },
                        });
                    }
                    8 => {
                        let mut tags = h.app.world_mut().get_mut::<TagSet>(actor).unwrap();
                        if next().is_multiple_of(2) {
                            tags.grant(SourceToken(1), ready);
                        } else {
                            tags.remove_source(SourceToken(1));
                        }
                    }
                    _ => {
                        if let Some(mut attrs) = h.app.world_mut().get_mut::<AttributeSet>(actor) {
                            attrs.set_base(mana, 40.0 + (next() % 50) as f32).unwrap();
                            attrs.recalculate();
                        }
                    }
                }
            }
            h.tick();
            h.take_events();
        }
        let events = h
            .events
            .iter()
            .map(|event| (event.actor.to_bits(), event.ability, event.kind.clone()))
            .collect();
        let values = actors
            .iter()
            .map(|&actor| {
                let state = h.state(actor);
                (
                    h.attributes(actor).get(mana),
                    h.attributes(actor).get(health),
                    h.attributes(actor).get(fixture.attack()),
                    state.map_or(0, GameplayAbilityState::active_count),
                    h.effects(actor).map_or(0, ActiveEffects::len),
                )
            })
            .collect();
        let cooldowns = actors
            .iter()
            .map(|&actor| {
                let query = GameplayAbilityQuery::new(h.app.world());
                let status = query.cooldowns().status(actor, h.ability("instant"));
                (
                    h.action(actor).map(|action| action.phase),
                    query.active_abilities(actor).len(),
                    status.total_remaining,
                )
            })
            .collect();
        (events, values, cooldowns)
    }

    run(mode)
}

#[cfg(all(feature = "parallel-dispatch", not(target_arch = "wasm32")))]
#[test]
fn randomized_serial_and_parallel_gameplay_differential() {
    let serial = randomized_gameplay_snapshot(ActorDispatchMode::Serial);
    let parallel = randomized_gameplay_snapshot(ActorDispatchMode::Parallel { min_actors: 2 });
    assert_eq!(serial.0, parallel.0);
    assert_eq!(serial.1, parallel.1);
    assert_eq!(serial.2, parallel.2);
}

#[test]
fn randomized_gameplay_is_deterministic_across_hash_map_seeds() {
    let baseline = randomized_gameplay_snapshot(ActorDispatchMode::Serial);
    for run in 1..12 {
        let repeated = randomized_gameplay_snapshot(ActorDispatchMode::Serial);
        assert_eq!(repeated.0, baseline.0, "run {run}: event sequence changed");
        assert_eq!(repeated.1, baseline.1, "run {run}: actor state changed");
        assert_eq!(repeated.2, baseline.2, "run {run}: cooldown status changed");
    }
}

#[test]
fn long_mixed_gameplay_load_keeps_state_and_indexes_bounded() {
    let fixture = Fixture::new();
    let mana = fixture.mana();
    let ready = fixture.ready();
    let shared = fixture.shared();
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("instant")
            .cost(mana, 3.0)
            .cooldown_at(CooldownStartTiming::Execute, CooldownKind::Independent, 4)
            .effect_binding(
                AbilityEffectBinding::new(
                    AbilityEffectTrigger::Execute,
                    fixture.target_buff(),
                    AbilityEffectTarget::Target,
                )
                .remove_on_end(false),
            ),
        GameplayAbilityBuilder::new("cast")
            .require_all_tags(TagQuery::new().with(ready))
            .cost_at(CostTiming::Start, mana, 2.0)
            .cooldown_at(CooldownStartTiming::Start, CooldownKind::Shared(shared), 5)
            .effect_binding(
                AbilityEffectBinding::new(
                    AbilityEffectTrigger::Execute,
                    fixture.buff(),
                    AbilityEffectTarget::Caster,
                )
                .remove_on_end(true),
            ),
        GameplayAbilityBuilder::new("channel")
            .periodic(2)
            .cost_at(CostTiming::Periodic, mana, 1.0)
            .periodic_effect(fixture.restore_mana(), AbilityEffectTarget::Caster),
        GameplayAbilityBuilder::new("toggle")
            .cost(mana, 2.0)
            .effect_binding(
                AbilityEffectBinding::new(
                    AbilityEffectTrigger::Start,
                    fixture.buff(),
                    AbilityEffectTarget::Caster,
                )
                .remove_on_end(true),
            ),
    ]);
    let mut h = Harness::new(runtime);
    let mut actors = (0..24).map(|_| h.spawn("actor")).collect::<Vec<_>>();
    let names = ["instant", "cast", "channel", "toggle"];
    let instant = h.ability("instant");
    let mut state = 0x5eed_0000_1234_5678u64;
    let mut next = || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        state >> 33
    };
    for step in 0..1_500u64 {
        for index in 0..actors.len() {
            let actor = actors[index];
            let target = actors[(next() as usize) % actors.len()];
            match next() % 100 {
                0..=17 => {
                    let name = names[(next() as usize) % names.len()];
                    h.request_target(actor, name, target);
                }
                18..=22 => {
                    let order = h.producer.next_order();
                    h.app.world_mut().write_message(ActorMessage {
                        target: actor,
                        order,
                        event: ActorEvent::CancelAbility,
                    });
                }
                23 => {
                    let order = h.producer.next_order();
                    h.app.world_mut().write_message(GameplayCooldownRequest {
                        actor,
                        order,
                        command: CooldownCommand::Reset {
                            target: CooldownTarget::Ability(instant),
                        },
                    });
                }
                24 => {
                    let mut tags = h.app.world_mut().get_mut::<TagSet>(actor).unwrap();
                    if next().is_multiple_of(2) {
                        tags.grant(SourceToken(1), ready);
                    } else {
                        tags.remove_source(SourceToken(1));
                    }
                }
                25..=27 => {
                    let order = h.producer.next_order();
                    h.app.world_mut().write_message(EffectRequest {
                        target,
                        order,
                        command: EffectCommand::Apply {
                            effect: fixture.target_buff(),
                            instigator: Some(actor),
                        },
                    });
                }
                28..=36 => {
                    if let Some(instance) = h
                        .effects(target)
                        .and_then(|effects| effects.iter().next())
                        .map(|effect| effect.instance)
                    {
                        let order = h.producer.next_order();
                        h.app.world_mut().write_message(EffectRequest {
                            target,
                            order,
                            command: EffectCommand::Remove { instance },
                        });
                    }
                }
                _ => {}
            }
            if let Some(mut attrs) = h.app.world_mut().get_mut::<AttributeSet>(actor)
                && attrs.get(mana) < 20.0
            {
                attrs.set_base(mana, 80.0).unwrap();
                attrs.recalculate();
            }
        }
        if step % 300 == 299 {
            let slot = (next() as usize) % actors.len();
            let old = actors[slot];
            h.app.world_mut().despawn(old);
            actors[slot] = h.spawn("actor");
        }
        h.tick();
        h.take_events();
        if step % 100 == 99 {
            for &actor in &actors {
                let active = h.state(actor).map_or(0, GameplayAbilityState::active_count);
                assert!(active <= 1, "step {step}: active casts leaked ({active})");
                let effects = h.effects(actor).map_or(0, ActiveEffects::len);
                assert!(
                    effects <= 32,
                    "step {step}: target effects grew without bound ({effects})"
                );
                if let Some(intent) = h.action(actor) {
                    let state = h
                        .state(actor)
                        .expect("action intent requires gameplay state");
                    assert_eq!(
                        state.active_count(),
                        1,
                        "step {step}: state machine/state mismatch"
                    );
                    assert!(
                        state.active_by_action(intent.instance).is_some(),
                        "step {step}: action instance missing from gameplay state"
                    );
                }
            }
        }
    }
}

#[test]
fn interrupt_trigger_is_independent_and_target_despawn_releases_bindings() {
    let fixture = Fixture::new();
    let runtime = fixture.runtime(vec![
        GameplayAbilityBuilder::new("channel")
            .effect_binding(
                AbilityEffectBinding::new(
                    AbilityEffectTrigger::Interrupt,
                    fixture.mark(),
                    AbilityEffectTarget::Caster,
                )
                .remove_on_end(false),
            )
            .effect_binding(
                AbilityEffectBinding::new(
                    AbilityEffectTrigger::End,
                    fixture.buff(),
                    AbilityEffectTarget::Caster,
                )
                .remove_on_end(false),
            ),
    ]);
    let mut h = Harness::new(runtime);
    let interrupted = h.spawn("actor");
    h.request(interrupted, "channel");
    h.tick();
    let cancel = h.producer.next_order();
    h.app.world_mut().write_message(ActorMessage {
        target: interrupted,
        order: cancel,
        event: ActorEvent::CancelAbility,
    });
    h.tick();
    assert!(h.tags(interrupted).has(fixture.marked()));
    assert_eq!(
        h.attributes(interrupted).get(fixture.attack()),
        10.0,
        "End trigger must not fire on interruption"
    );
    let interrupt_count = h
        .kinds(interrupted)
        .into_iter()
        .filter(|kind| {
            matches!(
                kind,
                GameplayAbilityEventKind::EffectTriggered { effect, .. } if *effect == fixture.mark()
            )
        })
        .count();
    assert_eq!(interrupt_count, 1);
    // A second cancel/tick must not repeat the Interrupt trigger.
    let second = h.spawn("actor");
    h.request(second, "channel");
    h.tick();
    let normal = h.producer.next_order();
    h.app.world_mut().write_message(ActorMessage {
        target: second,
        order: normal,
        event: ActorEvent::CancelAbility,
    });
    h.tick();
    let second_interrupts = h
        .kinds(second)
        .into_iter()
        .filter(|kind| {
            matches!(
                kind,
                GameplayAbilityEventKind::EffectTriggered { effect, .. } if *effect == fixture.mark()
            )
        })
        .count();
    assert_eq!(second_interrupts, 1);
    assert_eq!(h.attributes(second).get(fixture.attack()), 10.0);

    // A bound target effect is released when its target despawns without
    // waiting for ability end.
    let fixture = Fixture::new();
    let runtime = fixture.runtime(vec![GameplayAbilityBuilder::new("channel").effect_binding(
        AbilityEffectBinding::new(
            AbilityEffectTrigger::Execute,
            fixture.target_buff(),
            AbilityEffectTarget::Target,
        ),
    )]);
    let mut h = Harness::new(runtime);
    let caster = h.spawn("actor");
    let target = h.spawn("actor");
    h.request_target(caster, "channel", target);
    h.tick();
    assert_eq!(
        h.state(caster)
            .unwrap()
            .active()
            .unwrap()
            .bound_effects
            .len(),
        1
    );
    h.app.world_mut().entity_mut(target).despawn();
    h.tick();
    assert_eq!(
        h.state(caster)
            .unwrap()
            .active()
            .unwrap()
            .bound_effects
            .len(),
        0
    );
    assert_eq!(h.state(caster).unwrap().active_count(), 1);
}
