use actor_runtime::prelude::*;
use std::time::Duration;

pub fn build_runtime() -> ActorRuntime {
    let attributes = AttributeRegistry::builder()
        .attribute(AttributeBuilder::stat("MaxMana", 1_000_000.0).min(0.0))
        .attribute(
            AttributeBuilder::resource("Mana", 1_000_000.0)
                .min(0.0)
                .max_attribute("MaxMana"),
        )
        .attribute(AttributeBuilder::resource("Health", 1_000_000.0).min(0.0))
        .attribute(AttributeBuilder::resource("Stamina", 1_000_000.0).min(0.0))
        .attribute(AttributeBuilder::stat("Attack", 10.0).min(0.0))
        .build()
        .unwrap();
    let tags = TagRegistry::builder()
        .tag("Cooldown.Group")
        .build()
        .unwrap();
    let mana = attributes.id("Mana").unwrap();
    let health = attributes.id("Health").unwrap();
    let attack = attributes.id("Attack").unwrap();
    let effects = EffectRegistry::builder(&attributes, &tags)
        .effect(EffectDefinitionBuilder::new("restore").instant().execution(
            EffectExecution::Restore {
                attribute: mana,
                amount: 1.0,
            },
        ))
        .effect(
            EffectDefinitionBuilder::new("buff")
                .infinite()
                .modifier(EffectModifier {
                    attribute: attack,
                    operation: ModifierOp::Add(1.0),
                    priority: 0,
                }),
        )
        .effect(EffectDefinitionBuilder::new("heal").instant().execution(
            EffectExecution::Restore {
                attribute: health,
                amount: 1.0,
            },
        ))
        .build()
        .unwrap();
    let restore = effects.id("restore").unwrap();
    let buff = effects.id("buff").unwrap();
    let heal = effects.id("heal").unwrap();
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
    let long_cast = AbilitySpec {
        template: AbilityTemplate::Cast,
        preparation: Duration::from_secs(1_000),
        execution: Duration::from_secs(1_000),
        recovery: Duration::from_secs(1_000),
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
        .ability(AbilityBuilder::new("instant", instant))
        .ability(AbilityBuilder::new("cooldown", instant))
        .ability(AbilityBuilder::new("short_cd", instant))
        .ability(AbilityBuilder::new("cast", cast))
        .ability(AbilityBuilder::new("channel", channel))
        .ability(AbilityBuilder::new("channel_bind", channel))
        .ability(AbilityBuilder::new("toggle", toggle))
        .ability(AbilityBuilder::new("long_cast", long_cast))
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
        .gameplay_ability(GameplayAbilityBuilder::new("instant").cost(mana, 1.0))
        .gameplay_ability(
            GameplayAbilityBuilder::new("cooldown")
                .cost(mana, 1.0)
                .cooldown(100_000),
        )
        .gameplay_ability(
            GameplayAbilityBuilder::new("short_cd")
                .cost(mana, 1.0)
                .cooldown(12),
        )
        .gameplay_ability(
            GameplayAbilityBuilder::new("cast")
                .cost(mana, 1.0)
                .cooldown(5),
        )
        .gameplay_ability(GameplayAbilityBuilder::new("long_cast").cost(mana, 1.0))
        .gameplay_ability(
            GameplayAbilityBuilder::new("channel")
                .cost_at(CostTiming::Periodic, mana, 0.0)
                .periodic(1)
                .periodic_effect(restore, AbilityEffectTarget::Caster),
        )
        .gameplay_ability(GameplayAbilityBuilder::new("toggle").effect_binding(
            AbilityEffectBinding::new(
                AbilityEffectTrigger::Start,
                buff,
                AbilityEffectTarget::Caster,
            ),
        ))
        .gameplay_ability(
            GameplayAbilityBuilder::new("channel_bind")
                .periodic(1)
                .periodic_effect(heal, AbilityEffectTarget::Caster),
        )
        .build()
        .unwrap()
}
