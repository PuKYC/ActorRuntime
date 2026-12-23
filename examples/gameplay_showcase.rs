//! Runnable data-driven gameplay ability showcase with five concrete skills:
//! Fireball (Cast + damage + periodic burn), Sprint (Instant + stamina +
//! temporary movement modifier), Sustained Heal (Channel + periodic cost/target
//! healing), Block (Toggle + persistent attribute contribution), and Charged
//! Attack (Charge + release + Interrupt trigger).
//!
//! Run with:
//! `cargo run --locked --example gameplay_showcase --features ability-gameplay`

use std::time::Duration;

use actor_runtime::{ArchetypeId, prelude::*};
use bevy::prelude::*;

const STEP: Duration = Duration::from_millis(10);

fn tick(app: &mut App) {
    app.world_mut().run_schedule(FixedUpdate);
}

fn request(app: &mut App, actor: Entity, ability: AbilityId, target: Option<Entity>) -> ActorOrder {
    let order = app
        .world_mut()
        .resource_mut::<GameplayProducer>()
        .next()
        .expect("producer initialized");
    let targets = match target {
        Some(target) => AbilityTargets::Entity(target),
        None => AbilityTargets::None,
    };
    app.world_mut()
        .write_message(GameplayAbilityTargetRequest::new(
            actor, ability, order, targets,
        ));
    order
}

fn request_legacy(
    app: &mut App,
    actor: Entity,
    ability: AbilityId,
    target: Option<Entity>,
) -> ActorOrder {
    let order = app
        .world_mut()
        .resource_mut::<GameplayProducer>()
        .next()
        .expect("producer initialized");
    app.world_mut().write_message(GameplayAbilityRequest {
        actor,
        ability,
        order,
        target,
        expires_tick: None,
    });
    order
}

fn cancel(app: &mut App, actor: Entity) {
    let order = app
        .world_mut()
        .resource_mut::<GameplayProducer>()
        .next()
        .expect("producer initialized");
    app.world_mut().write_message(ActorMessage {
        target: actor,
        order,
        event: ActorEvent::CancelAbility,
    });
}

#[derive(Resource, Default)]
struct GameplayProducer(Option<ActorProducer>);

impl GameplayProducer {
    fn next(&mut self) -> Option<ActorOrder> {
        self.0.as_mut().map(ActorProducer::next_order)
    }
}

fn build_runtime() -> ActorRuntime {
    let attributes = AttributeRegistry::builder()
        .attribute(AttributeBuilder::stat("MaxMana", 100.0).min(0.0))
        .attribute(
            AttributeBuilder::resource("Mana", 100.0)
                .min(0.0)
                .max_attribute("MaxMana"),
        )
        .attribute(AttributeBuilder::stat("MaxHealth", 100.0).min(0.0))
        .attribute(
            AttributeBuilder::resource("Health", 100.0)
                .min(0.0)
                .max_attribute("MaxHealth"),
        )
        .attribute(AttributeBuilder::stat("MaxStamina", 100.0).min(0.0))
        .attribute(
            AttributeBuilder::resource("Stamina", 100.0)
                .min(0.0)
                .max_attribute("MaxStamina"),
        )
        .attribute(AttributeBuilder::stat("MoveSpeed", 10.0).min(0.0))
        .attribute(AttributeBuilder::stat("Attack", 10.0).min(0.0))
        .build()
        .unwrap();
    let tags = TagRegistry::builder()
        .tag("Cooldown.Fire")
        .tag("State.Blocking")
        .tag("State.Interrupted")
        .build()
        .unwrap();
    let mana = attributes.id("Mana").unwrap();
    let health = attributes.id("Health").unwrap();
    let stamina = attributes.id("Stamina").unwrap();
    let move_speed = attributes.id("MoveSpeed").unwrap();
    let attack = attributes.id("Attack").unwrap();
    let fire_group = tags.id("Cooldown.Fire").unwrap();
    let blocking = tags.id("State.Blocking").unwrap();
    let interrupted = tags.id("State.Interrupted").unwrap();

    let effects = EffectRegistry::builder(&attributes, &tags)
        .effect(
            EffectDefinitionBuilder::new("fireball_damage")
                .instant()
                .execution(EffectExecution::Consume {
                    attribute: health,
                    amount: 20.0,
                }),
        )
        .effect(
            EffectDefinitionBuilder::new("burn")
                .ticks(30)
                .period(PeriodPolicy {
                    ticks: 10,
                    execute_on_apply: false,
                    failure_policy: PeriodFailurePolicy::Remove,
                })
                .stacking(StackingPolicy::Independent)
                .execution(EffectExecution::Consume {
                    attribute: health,
                    amount: 3.0,
                })
                .effect_tag(fire_group),
        )
        .effect(
            EffectDefinitionBuilder::new("sprint_buff")
                .ticks(20)
                .stacking(StackingPolicy::Independent)
                .modifier(EffectModifier {
                    attribute: move_speed,
                    operation: ModifierOp::Add(5.0),
                    priority: 0,
                }),
        )
        .effect(EffectDefinitionBuilder::new("heal").instant().execution(
            EffectExecution::Restore {
                attribute: health,
                amount: 15.0,
            },
        ))
        .effect(
            EffectDefinitionBuilder::new("block_guard")
                .infinite()
                .stacking(StackingPolicy::Independent)
                .granted_tag(blocking)
                .modifier(EffectModifier {
                    attribute: attack,
                    operation: ModifierOp::Add(5.0),
                    priority: 0,
                }),
        )
        .effect(
            EffectDefinitionBuilder::new("charged_damage")
                .instant()
                .execution(EffectExecution::Consume {
                    attribute: health,
                    amount: 35.0,
                }),
        )
        .effect(
            EffectDefinitionBuilder::new("interrupt_mark")
                .infinite()
                .granted_tag(interrupted),
        )
        .build()
        .unwrap();

    let fireball_damage = effects.id("fireball_damage").unwrap();
    let burn = effects.id("burn").unwrap();
    let sprint_buff = effects.id("sprint_buff").unwrap();
    let heal = effects.id("heal").unwrap();
    let block_guard = effects.id("block_guard").unwrap();
    let charged_damage = effects.id("charged_damage").unwrap();
    let interrupt_mark = effects.id("interrupt_mark").unwrap();

    let cast = AbilitySpec {
        template: AbilityTemplate::Cast,
        preparation: Duration::from_millis(20),
        execution: Duration::from_millis(20),
        recovery: Duration::from_millis(10),
    };
    let instant = AbilitySpec {
        template: AbilityTemplate::Instant,
        preparation: Duration::ZERO,
        execution: Duration::ZERO,
        recovery: Duration::ZERO,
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
    let charge = AbilitySpec {
        template: AbilityTemplate::Charge,
        preparation: Duration::from_millis(30),
        execution: Duration::from_millis(20),
        recovery: Duration::from_millis(10),
    };

    ActorBuilder::new("actor")
        .attributes(attributes)
        .tags(tags)
        .effects(effects)
        .event("ability.request")
        .event("ability.phase")
        .event("ability.finish")
        .event("actor.die")
        .event("actor.revive")
        .ability(AbilityBuilder::new("fireball", cast))
        .ability(AbilityBuilder::new("sprint", instant))
        .ability(AbilityBuilder::new("heal", channel))
        .ability(AbilityBuilder::new("block", toggle))
        .ability(AbilityBuilder::new("charged_attack", charge))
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
            TransitionBuilder::event("die", "actor.alive", "actor.die").target("actor.dead"),
        )
        .transition(
            TransitionBuilder::event("revive", "actor.dead", "actor.revive").target("actor.alive"),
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
        .gameplay_ability(
            GameplayAbilityBuilder::new("fireball")
                .requires_target(true)
                .allow_self_target(false)
                .cost(mana, 20.0)
                .shared_cooldown(fire_group, 40)
                .effect_binding(
                    AbilityEffectBinding::new(
                        AbilityEffectTrigger::Execute,
                        fireball_damage,
                        AbilityEffectTarget::Target,
                    )
                    .remove_on_end(false),
                )
                .effect_binding(
                    AbilityEffectBinding::new(
                        AbilityEffectTrigger::Execute,
                        burn,
                        AbilityEffectTarget::Target,
                    )
                    .remove_on_end(false),
                ),
        )
        .gameplay_ability(
            GameplayAbilityBuilder::new("sprint")
                .cost(stamina, 15.0)
                .cooldown(20)
                .effect_binding(
                    AbilityEffectBinding::new(
                        AbilityEffectTrigger::Execute,
                        sprint_buff,
                        AbilityEffectTarget::Caster,
                    )
                    .remove_on_end(false),
                ),
        )
        .gameplay_ability(
            GameplayAbilityBuilder::new("heal")
                .requires_target(true)
                .allow_self_target(true)
                .periodic(5)
                .cost_at(CostTiming::Periodic, mana, 5.0)
                .periodic_effect(heal, AbilityEffectTarget::Target),
        )
        .gameplay_ability(
            GameplayAbilityBuilder::new("block")
                .cost(mana, 10.0)
                .cooldown(10)
                .effect_binding(AbilityEffectBinding::new(
                    AbilityEffectTrigger::Start,
                    block_guard,
                    AbilityEffectTarget::Caster,
                )),
        )
        .gameplay_ability(
            GameplayAbilityBuilder::new("charged_attack")
                .requires_target(true)
                .allow_self_target(false)
                .cost(stamina, 20.0)
                .cooldown(30)
                .effect_binding(
                    AbilityEffectBinding::new(
                        AbilityEffectTrigger::Execute,
                        charged_damage,
                        AbilityEffectTarget::Target,
                    )
                    .remove_on_end(false),
                )
                .effect_binding(
                    AbilityEffectBinding::new(
                        AbilityEffectTrigger::Interrupt,
                        interrupt_mark,
                        AbilityEffectTarget::Caster,
                    )
                    .remove_on_end(false),
                ),
        )
        .build()
        .unwrap()
}

fn spawn(app: &mut App, archetype: ArchetypeId) -> Entity {
    let runtime = app.world().resource::<ActorRuntime>();
    let attributes = AttributeSet::new(runtime.attribute_registry());
    let tags = TagSet::new(runtime.tag_registry());
    let entity = spawn_actor(app.world_mut(), archetype).unwrap();
    app.world_mut()
        .entity_mut(entity)
        .insert((attributes, tags));
    entity
}

fn main() {
    let mut app = App::new();
    app.insert_resource(build_runtime())
        .insert_resource(RuntimeSettings {
            fixed_timestep: STEP,
            ..Default::default()
        })
        .insert_resource(GameplayProducer(Some(ActorProducer::new(99))))
        .add_plugins((ActorRuntimePlugin, GameplayAbilityPlugin));

    let archetype = app
        .world()
        .resource::<ActorRuntime>()
        .archetype_id("actor")
        .unwrap();
    let player = spawn(&mut app, archetype);
    let target = spawn(&mut app, archetype);
    let (fireball, sprint, heal_ability, block_ability, charged_ability) = {
        let runtime = app.world().resource::<ActorRuntime>();
        (
            runtime.ability_id("fireball").unwrap(),
            runtime.ability_id("sprint").unwrap(),
            runtime.ability_id("heal").unwrap(),
            runtime.ability_id("block").unwrap(),
            runtime.ability_id("charged_attack").unwrap(),
        )
    };
    let (mana, health, stamina, move_speed, attack) = {
        let runtime = app.world().resource::<ActorRuntime>();
        (
            runtime.attribute_id("Mana").unwrap(),
            runtime.attribute_id("Health").unwrap(),
            runtime.attribute_id("Stamina").unwrap(),
            runtime.attribute_id("MoveSpeed").unwrap(),
            runtime.attribute_id("Attack").unwrap(),
        )
    };
    let (blocking, interrupted) = {
        let runtime = app.world().resource::<ActorRuntime>();
        (
            runtime.tag_id("State.Blocking").unwrap(),
            runtime.tag_id("State.Interrupted").unwrap(),
        )
    };

    // 1. Fireball: Cast, shared cooldown, instant damage and a removable burn.
    request_legacy(&mut app, player, fireball, Some(target));
    for _ in 0..8 {
        tick(&mut app);
    }
    assert_eq!(
        app.world().get::<AttributeSet>(player).unwrap().get(mana),
        80.0
    );
    assert_eq!(
        app.world().get::<AttributeSet>(target).unwrap().get(health),
        80.0
    );
    assert!(
        app.world()
            .get::<ActiveEffects>(target)
            .is_some_and(|effects| !effects.is_empty()),
        "burn should be active on the target"
    );
    println!("fireball: mana=80 target_health=80 and burn active");

    // 2. Sprint: Instant stamina cost and temporary movement modifier.
    request_legacy(&mut app, player, sprint, None);
    tick(&mut app);
    tick(&mut app);
    assert_eq!(
        app.world()
            .get::<AttributeSet>(player)
            .unwrap()
            .get(stamina),
        85.0
    );
    assert_eq!(
        app.world()
            .get::<AttributeSet>(player)
            .unwrap()
            .get(move_speed),
        15.0
    );
    for _ in 0..24 {
        tick(&mut app);
        if app
            .world()
            .get::<AttributeSet>(player)
            .unwrap()
            .get(move_speed)
            == 10.0
        {
            break;
        }
    }
    assert_eq!(
        app.world()
            .get::<AttributeSet>(player)
            .unwrap()
            .get(move_speed),
        10.0
    );
    println!("sprint: stamina=85, MoveSpeed 10 -> 15 -> 10 after expiry");

    // 3. Sustained heal: Channel with periodic cost paid before each heal.
    let healed = spawn(&mut app, archetype);
    app.world_mut()
        .get_mut::<AttributeSet>(healed)
        .unwrap()
        .set_base(health, 50.0)
        .unwrap();
    app.world_mut()
        .get_mut::<AttributeSet>(healed)
        .unwrap()
        .recalculate();
    request(&mut app, player, heal_ability, Some(healed));
    tick(&mut app);
    for _ in 0..8 {
        tick(&mut app);
    }
    assert!(
        app.world().get::<AttributeSet>(healed).unwrap().get(health) > 50.0,
        "periodic heal should restore health"
    );
    assert_eq!(
        app.world().get::<AttributeSet>(player).unwrap().get(mana),
        75.0
    );
    request_legacy(&mut app, player, heal_ability, Some(healed));
    for _ in 0..4 {
        tick(&mut app);
    }
    println!("heal: periodic cost and target healing exercised");

    // 4. Block: Toggle contribution is granted on start and revoked on close.
    request_legacy(&mut app, player, block_ability, None);
    tick(&mut app);
    tick(&mut app);
    assert!(app.world().get::<TagSet>(player).unwrap().has(blocking));
    assert_eq!(
        app.world().get::<AttributeSet>(player).unwrap().get(attack),
        15.0
    );
    request_legacy(&mut app, player, block_ability, None);
    for _ in 0..4 {
        tick(&mut app);
    }
    assert!(!app.world().get::<TagSet>(player).unwrap().has(blocking));
    assert_eq!(
        app.world().get::<AttributeSet>(player).unwrap().get(attack),
        10.0
    );
    println!("block: Attack 10 -> 15 -> 10, State.Blocking auto-revoked on toggle off");

    // 5. Charged attack release and Interrupt trigger.
    let second_target = spawn(&mut app, archetype);
    request_legacy(&mut app, player, charged_ability, Some(second_target));
    tick(&mut app);
    tick(&mut app);
    request_legacy(&mut app, player, charged_ability, Some(second_target));
    for _ in 0..8 {
        tick(&mut app);
    }
    assert_eq!(
        app.world()
            .get::<AttributeSet>(second_target)
            .unwrap()
            .get(health),
        65.0
    );
    println!("charged_attack: release dealt 35 damage after charge");

    let interrupted_actor = spawn(&mut app, archetype);
    let third_target = spawn(&mut app, archetype);
    request_legacy(
        &mut app,
        interrupted_actor,
        charged_ability,
        Some(third_target),
    );
    tick(&mut app);
    cancel(&mut app, interrupted_actor);
    tick(&mut app);
    tick(&mut app);
    assert!(
        app.world()
            .get::<TagSet>(interrupted_actor)
            .unwrap()
            .has(interrupted)
    );
    println!("charged_attack: interrupt fired independent Interrupt trigger");
    println!("gameplay showcase completed");
}
