//! Bevy plugin and deterministic runtime systems for gameplay abilities.

use std::collections::BTreeMap;

use bevy::{ecs::message::Messages, prelude::*};

use crate::{
    AbilityTemplate, ActiveEffects, ActorEffect, ActorEffects, ActorEvent, ActorInstance,
    ActorMessage, ActorOrder, ActorProducer, ActorRuntime, ActorSet, AttributeId, AttributeSet,
    EffectCommand, EffectId, EffectInstanceId, EffectPlugin, EffectReceiptOutcome, EffectRequest,
    EffectSet, ExtensionIdAllocator, TagSet,
};

use super::{
    definition::{
        AbilityCost, AbilityEffectBinding, AbilityEffectTarget, AbilityEffectTrigger,
        AbilityRequirements, AbilityTargetPolicy, CooldownKind, CooldownStartTiming, CostTiming,
        GameplayAbilityDefinition,
    },
    registry::{CooldownRule, GameplayAbilityRegistry, ResolvedCooldownKey},
    state::{
        AbilityFailureReason, AbilityInterruptReason, ActiveAbilityRuntime, BoundEffectRuntime,
        GameplayAbilityEvent, GameplayAbilityEventKind, GameplayAbilityProducer,
        GameplayAbilityRequest, GameplayAbilityScratch, GameplayAbilityState, GameplayBindingIndex,
        PendingActivation, PendingEffectBinding, ReservedCost, TrackedBinding,
    },
};

/// Installs the optional gameplay ability runtime and its effect integration.
///
/// Adding this plugin also adds [`EffectPlugin`] when it is not present, since
/// cooldowns, lifecycle effects, and gameplay attribute settlement are built on
/// the effects module. The plugin reads the [`GameplayAbilityRegistry`] from
/// the compiled [`ActorRuntime`] and keeps the gameplay state completely
/// separate from the core ability state machine.
pub struct GameplayAbilityPlugin;

impl Plugin for GameplayAbilityPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<EffectPlugin>() {
            app.add_plugins(EffectPlugin);
        }
        let registry = app
            .world()
            .resource::<ActorRuntime>()
            .gameplay_ability_registry()
            .clone();
        app.insert_resource(registry);
        app.init_resource::<GameplayAbilityScratch>();
        app.init_resource::<GameplayBindingIndex>();
        app.init_resource::<GameplayAbilityProducer>();
        if !app.world().contains_resource::<ExtensionIdAllocator>() {
            app.init_resource::<ExtensionIdAllocator>();
        }
        if app
            .world()
            .resource::<GameplayAbilityProducer>()
            .0
            .is_none()
        {
            let id = app
                .world_mut()
                .resource_mut::<ExtensionIdAllocator>()
                .allocate_producer();
            app.world_mut().resource_mut::<GameplayAbilityProducer>().0 =
                Some(ActorProducer::new(id));
        }
        app.add_message::<GameplayAbilityRequest>();
        app.add_message::<GameplayAbilityEvent>();
        app.add_systems(FixedUpdate, collect_requests.in_set(ActorSet::Collect))
            .add_systems(
                FixedUpdate,
                sync_actions
                    .in_set(ActorSet::ApplyEffects)
                    .before(EffectSet::CollectRequests),
            )
            .add_systems(FixedUpdate, capture_effects.in_set(ActorSet::PostEffects));
    }
}

fn emit_event(
    world: &mut World,
    actor: Entity,
    ability: crate::AbilityId,
    order: Option<ActorOrder>,
    kind: GameplayAbilityEventKind,
) {
    let _ = world.write_message(GameplayAbilityEvent {
        actor,
        ability,
        order,
        kind,
    });
}

fn emit_committed(
    world: &mut World,
    actor: Entity,
    ability: crate::AbilityId,
    action: crate::ActionInstanceId,
    costs: &[(AttributeId, f32)],
) {
    for &(attribute, amount) in costs {
        emit_event(
            world,
            actor,
            ability,
            None,
            GameplayAbilityEventKind::CostCommitted {
                action,
                attribute,
                amount,
            },
        );
    }
}

fn next_order(world: &mut World) -> ActorOrder {
    world
        .resource_mut::<GameplayAbilityProducer>()
        .0
        .as_mut()
        .expect("GameplayAbilityPlugin initializes the gameplay producer")
        .next_order()
}

fn current_tick(world: &World) -> u64 {
    world
        .get_resource::<ActorEffects>()
        .map_or(0, |effects| effects.tick())
}

fn cooldown_identity_for_effect(
    runtime: &ActorRuntime,
    registry: &GameplayAbilityRegistry,
    effect_id: EffectId,
) -> Option<(ResolvedCooldownKey, CooldownKind)> {
    registry.all_cooldown_rules().iter().find_map(|rule| {
        (runtime.effect_id(&rule.effect_name) == Some(effect_id)).then_some((rule.key, rule.kind))
    })
}

fn active_cooldowns(
    world: &World,
    actor: Entity,
    state: Option<&GameplayAbilityState>,
    runtime: &ActorRuntime,
    now: u64,
) -> Vec<(ResolvedCooldownKey, CooldownKind)> {
    let registry = runtime.gameplay_ability_registry();
    let mut keys = Vec::new();
    if let Some(effects) = world.get::<ActiveEffects>(actor) {
        for effect in effects.iter() {
            if effect.expire_tick.is_some_and(|expire| expire <= now) {
                continue;
            }
            if let Some(identity) =
                cooldown_identity_for_effect(runtime, registry, effect.definition)
            {
                keys.push(identity);
            }
        }
    }
    if let Some(state) = state {
        for pending in state.pending.iter() {
            for rule in registry.cooldown_rules(pending.ability) {
                if rule.start_timing != CooldownStartTiming::End {
                    keys.push((rule.key, rule.kind));
                }
            }
        }
    }
    keys.sort();
    keys.dedup();
    keys
}

enum ValidatedRequest {
    Control,
    Pending {
        target: Option<Entity>,
        costs: Vec<ReservedCost>,
    },
}

fn validate_request(
    world: &World,
    request: &GameplayAbilityRequest,
    now: u64,
) -> Result<ValidatedRequest, AbilityFailureReason> {
    let runtime = world
        .get_resource::<ActorRuntime>()
        .ok_or(AbilityFailureReason::ActorUnavailable)?;
    let Some(definition) = runtime.gameplay_ability(request.ability) else {
        return Err(AbilityFailureReason::UnknownAbility);
    };
    let Some(instance) = world.get::<ActorInstance>(request.actor) else {
        return Err(AbilityFailureReason::ActorUnavailable);
    };
    if instance.fault().is_some() || instance.is_dead(runtime) {
        return Err(AbilityFailureReason::ActorUnavailable);
    }
    if let Some(required) = runtime.ability_requires(request.ability)
        && required
            .iter()
            .any(|&capability| !instance.has_capability(capability))
    {
        return Err(AbilityFailureReason::AbilityNotGranted);
    }
    if request.expires_tick.is_some_and(|deadline| now >= deadline) {
        return Err(AbilityFailureReason::RequestExpired);
    }

    if let Some(intent) = instance.action() {
        if intent.ability == request.ability && runtime.ability_repeat_allowed(request.ability) {
            return Ok(ValidatedRequest::Control);
        }
        return Err(AbilityFailureReason::StateNotAllowed);
    }
    if world
        .get::<GameplayAbilityState>(request.actor)
        .is_some_and(|state| !state.pending.is_empty())
    {
        return Err(AbilityFailureReason::StateNotAllowed);
    }

    validate_target(world, runtime, request, definition)?;
    validate_tags(world, request.actor, definition)?;
    validate_attributes(world, runtime, request.actor, &definition.requirements)?;
    validate_cooldowns(world, runtime, request, now)?;
    let costs = check_and_reserve_costs(world, request.actor, definition)?;

    Ok(ValidatedRequest::Pending {
        target: request.target,
        costs,
    })
}

fn validate_target(
    world: &World,
    runtime: &ActorRuntime,
    request: &GameplayAbilityRequest,
    definition: &GameplayAbilityDefinition,
) -> Result<(), AbilityFailureReason> {
    let policy: AbilityTargetPolicy = definition.target;
    if policy.required && request.target.is_none() {
        return Err(AbilityFailureReason::InvalidTarget);
    }
    let Some(target) = request.target else {
        return Ok(());
    };
    if !policy.allow_self && target == request.actor {
        return Err(AbilityFailureReason::InvalidTarget);
    }
    if world.get_entity(target).is_err() {
        return Err(AbilityFailureReason::TargetExpired);
    }
    if policy.require_alive
        && let Some(instance) = world.get::<ActorInstance>(target)
        && (instance.fault().is_some() || instance.is_dead(runtime))
    {
        return Err(AbilityFailureReason::TargetExpired);
    }
    Ok(())
}

fn validate_tags(
    world: &World,
    actor: Entity,
    definition: &GameplayAbilityDefinition,
) -> Result<(), AbilityFailureReason> {
    let requirements = &definition.requirements.tags;
    if requirements.is_empty() {
        return Ok(());
    }
    let tags = world.get::<TagSet>(actor);
    if !requirements.required_all.is_empty()
        && !tags.is_some_and(|tags| tags.has_all(&requirements.required_all))
    {
        return Err(AbilityFailureReason::MissingRequiredTag);
    }
    if !requirements.required_any.is_empty()
        && !tags.is_some_and(|tags| tags.has_any(&requirements.required_any))
    {
        return Err(AbilityFailureReason::MissingRequiredTag);
    }
    if !requirements.blocked.is_empty()
        && tags.is_some_and(|tags| !tags.has_none(&requirements.blocked))
    {
        return Err(AbilityFailureReason::BlockedTag);
    }
    Ok(())
}

fn validate_attributes(
    world: &World,
    runtime: &ActorRuntime,
    actor: Entity,
    requirements: &AbilityRequirements,
) -> Result<(), AbilityFailureReason> {
    let attributes = world.get::<AttributeSet>(actor);
    for requirement in requirements.attributes.iter() {
        let Some(attributes) = attributes else {
            return Err(AbilityFailureReason::AttributeRequirementNotMet(
                requirement.attribute,
            ));
        };
        let Some(value) = attributes.value(requirement.attribute) else {
            return Err(AbilityFailureReason::AttributeRequirementNotMet(
                requirement.attribute,
            ));
        };
        let threshold = if requirement.percent_of_max {
            let Some(attribute_definition) =
                runtime.attribute_registry().get(requirement.attribute)
            else {
                return Err(AbilityFailureReason::AttributeRequirementNotMet(
                    requirement.attribute,
                ));
            };
            let maximum = if let Some(max_attribute) = attribute_definition.max_attribute {
                attributes
                    .value(max_attribute)
                    .map_or(attribute_definition.default_value, |value| value.current)
            } else {
                attribute_definition
                    .max
                    .unwrap_or(attribute_definition.default_value)
            };
            maximum * requirement.value / 100.0
        } else {
            requirement.value
        };
        if !requirement.comparison.test(value.current, threshold) {
            return Err(AbilityFailureReason::AttributeRequirementNotMet(
                requirement.attribute,
            ));
        }
    }
    Ok(())
}

fn validate_cooldowns(
    world: &World,
    runtime: &ActorRuntime,
    request: &GameplayAbilityRequest,
    now: u64,
) -> Result<(), AbilityFailureReason> {
    let registry = runtime.gameplay_ability_registry();
    let state = world.get::<GameplayAbilityState>(request.actor);
    let active = active_cooldowns(world, request.actor, state, runtime, now);
    if active.is_empty() {
        return Ok(());
    }
    if active
        .iter()
        .any(|(key, _)| *key == ResolvedCooldownKey::Global)
    {
        return Err(AbilityFailureReason::GlobalCooldown);
    }
    for rule in registry.cooldown_rules(request.ability) {
        if active.iter().any(|(key, _)| *key == rule.key) {
            return Err(AbilityFailureReason::OnCooldown(rule.kind));
        }
    }
    Ok(())
}

fn aggregate_costs<'a>(
    costs: impl Iterator<Item = &'a AbilityCost>,
    timing: Option<CostTiming>,
) -> BTreeMap<AttributeId, f32> {
    let mut totals = BTreeMap::new();
    for cost in costs {
        if timing.is_some_and(|expected| cost.timing != expected) {
            continue;
        }
        *totals.entry(cost.attribute).or_insert(0.0) += cost.amount;
    }
    totals
}

fn check_and_reserve_costs(
    world: &World,
    actor: Entity,
    definition: &GameplayAbilityDefinition,
) -> Result<Vec<ReservedCost>, AbilityFailureReason> {
    let attributes = world.get::<AttributeSet>(actor);
    let state = world.get::<GameplayAbilityState>(actor);
    let totals = aggregate_costs(
        definition
            .costs
            .iter()
            .filter(|cost| cost.timing != CostTiming::Periodic),
        None,
    );
    for (&attribute, &total) in &totals {
        let Some(attributes) = attributes else {
            return Err(AbilityFailureReason::ResourceInsufficient(attribute));
        };
        let Some(value) = attributes.value(attribute) else {
            return Err(AbilityFailureReason::ResourceInsufficient(attribute));
        };
        let (reserved, spent) = state.map_or((0.0, 0.0), |state| {
            (state.reserved(attribute), state.spent_this_tick(attribute))
        });
        if value.current - reserved - spent + 1e-5 < total {
            return Err(AbilityFailureReason::ResourceInsufficient(attribute));
        }
    }
    Ok(definition
        .costs
        .iter()
        .filter(|cost| cost.timing != CostTiming::Periodic)
        .map(|cost| ReservedCost {
            attribute: cost.attribute,
            amount: cost.amount,
            timing: cost.timing,
            committed: false,
            released: false,
        })
        .collect())
}

fn collect_requests(world: &mut World) {
    let now = current_tick(world);
    let mut scratch = world
        .remove_resource::<GameplayAbilityScratch>()
        .unwrap_or_default();
    let requests = {
        let Some(messages) = world.get_resource::<Messages<GameplayAbilityRequest>>() else {
            world.insert_resource(scratch);
            return;
        };
        scratch
            .request_cursor
            .read(messages)
            .cloned()
            .collect::<Vec<_>>()
    };
    scratch.requests.clear();
    scratch.pending_bindings.clear();
    world.insert_resource(scratch);

    for entity in actors_with_state(world) {
        if let Some(mut state) = world.get_mut::<GameplayAbilityState>(entity) {
            state.clear_spent_this_tick();
        }
    }

    process_periodic(world, now);

    let mut requests = requests;
    requests.sort_by(|a, b| {
        (a.actor.to_bits(), a.order)
            .cmp(&(b.actor.to_bits(), b.order))
            .then_with(|| a.ability.index().cmp(&b.ability.index()))
    });
    let mut last: Option<(Entity, ActorOrder)> = None;
    for request in requests {
        if last == Some((request.actor, request.order)) {
            emit_event(
                world,
                request.actor,
                request.ability,
                Some(request.order),
                GameplayAbilityEventKind::Rejected(AbilityFailureReason::DuplicateOrder),
            );
            continue;
        }
        last = Some((request.actor, request.order));
        match validate_request(world, &request, now) {
            Err(reason) => emit_event(
                world,
                request.actor,
                request.ability,
                Some(request.order),
                GameplayAbilityEventKind::Rejected(reason),
            ),
            Ok(ValidatedRequest::Control) => {
                let _ = world.write_message(ActorMessage {
                    target: request.actor,
                    order: request.order,
                    event: ActorEvent::RequestAbility(request.ability),
                });
            }
            Ok(ValidatedRequest::Pending { target, costs }) => {
                if world.get::<GameplayAbilityState>(request.actor).is_none() {
                    world
                        .entity_mut(request.actor)
                        .insert(GameplayAbilityState::default());
                }
                if let Some(mut state) = world.get_mut::<GameplayAbilityState>(request.actor) {
                    state.pending.push(PendingActivation {
                        ability: request.ability,
                        target,
                        order: request.order,
                        costs,
                    });
                }
                let _ = world.write_message(ActorMessage {
                    target: request.actor,
                    order: request.order,
                    event: ActorEvent::RequestAbility(request.ability),
                });
            }
        }
    }
}

fn actors_with_state(world: &mut World) -> Vec<Entity> {
    let mut entities = {
        let mut query = world.query_filtered::<Entity, With<GameplayAbilityState>>();
        query.iter(world).collect::<Vec<_>>()
    };
    entities.sort_by_key(|entity| entity.to_bits());
    entities
}

fn process_periodic(world: &mut World, now: u64) {
    for actor in actors_with_state(world) {
        let due = {
            let Some(state) = world.get::<GameplayAbilityState>(actor) else {
                continue;
            };
            let runtime = world.get_resource::<ActorRuntime>();
            state
                .active
                .iter()
                .filter(|active| active.periodic_next_tick.is_some_and(|next| next <= now))
                .filter_map(|active| {
                    let runtime = runtime?;
                    let definition = runtime.gameplay_ability(active.ability)?;
                    definition
                        .periodic
                        .as_ref()
                        .map(|periodic| (active.action, active.ability, periodic.interval_ticks))
                })
                .collect::<Vec<_>>()
        };
        for (action, ability, interval) in due {
            let Some(definition_costs) = world
                .get_resource::<ActorRuntime>()
                .and_then(|runtime| runtime.gameplay_ability(ability))
                .map(|definition| definition.costs.to_vec())
            else {
                continue;
            };

            let periodic_costs: Vec<(AttributeId, f32)> = definition_costs
                .iter()
                .filter(|cost| cost.timing == CostTiming::Periodic)
                .map(|cost| (cost.attribute, cost.amount))
                .collect();
            let totals = aggregate_costs(
                definition_costs
                    .iter()
                    .filter(|cost| cost.timing == CostTiming::Periodic),
                Some(CostTiming::Periodic),
            );
            let mut failure = None;
            for (&attribute, &total) in &totals {
                let Some(attributes) = world.get::<AttributeSet>(actor) else {
                    failure = Some(attribute);
                    break;
                };
                let Some(value) = attributes.value(attribute) else {
                    failure = Some(attribute);
                    break;
                };
                let (reserved, spent) = world
                    .get::<GameplayAbilityState>(actor)
                    .map_or((0.0, 0.0), |state| {
                        (state.reserved(attribute), state.spent_this_tick(attribute))
                    });
                if value.current - reserved - spent + 1e-5 < total {
                    failure = Some(attribute);
                    break;
                }
            }
            if let Some(attribute) = failure {
                interrupt_active(
                    world,
                    actor,
                    action,
                    AbilityInterruptReason::ResourceDepleted(attribute),
                    now,
                );
                continue;
            }
            if !totals.is_empty() {
                let Some(mut attributes) = world.get_mut::<AttributeSet>(actor) else {
                    let attribute = totals.keys().next().copied().unwrap();
                    interrupt_active(
                        world,
                        actor,
                        action,
                        AbilityInterruptReason::ResourceDepleted(attribute),
                        now,
                    );
                    continue;
                };
                let mut failed = None;
                for (&attribute, &total) in &totals {
                    if attributes.consume(attribute, total).is_err() {
                        failed = Some(attribute);
                        break;
                    }
                }
                if let Some(attribute) = failed {
                    interrupt_active(
                        world,
                        actor,
                        action,
                        AbilityInterruptReason::ResourceDepleted(attribute),
                        now,
                    );
                    continue;
                }
                if let Some(mut state) = world.get_mut::<GameplayAbilityState>(actor) {
                    for (&attribute, &total) in &totals {
                        state.record_spent_this_tick(attribute, total);
                    }
                    if let Some(active) = state.active.iter_mut().find(|a| a.action == action) {
                        active.periodic_next_tick = Some(now + interval);
                    }
                }
                emit_committed(world, actor, ability, action, &periodic_costs);
            } else if let Some(mut state) = world.get_mut::<GameplayAbilityState>(actor)
                && let Some(active) = state.active.iter_mut().find(|a| a.action == action)
            {
                active.periodic_next_tick = Some(now + interval);
            }

            trigger_bindings(
                world,
                actor,
                action,
                ability,
                AbilityEffectTrigger::Periodic,
                now,
            );
        }
    }
}

fn cleanup_orphaned_bindings(world: &mut World) {
    let mut tracked = {
        let mut index = world.resource_mut::<GameplayBindingIndex>();
        std::mem::take(&mut index.bindings)
    };
    tracked.sort_by_key(|binding| {
        (
            binding.actor.to_bits(),
            binding.action.0,
            binding.bound_index,
            binding.target.to_bits(),
        )
    });
    let mut keep = Vec::new();
    for binding in tracked {
        let still_active = world
            .get::<GameplayAbilityState>(binding.actor)
            .and_then(|state| state.active_by_action(binding.action))
            .and_then(|active| active.bound_effects.get(binding.bound_index))
            .is_some_and(|bound| {
                bound.effect == binding.effect
                    && bound.target == binding.target
                    && bound.remove_on_end
            });
        if still_active {
            keep.push(binding);
            continue;
        }
        if let Some(instance) = binding.instance {
            if world.get_entity(binding.target).is_ok() {
                let order = next_order(world);
                let _ = world.write_message(EffectRequest {
                    target: binding.target,
                    order,
                    command: EffectCommand::Remove { instance },
                });
            }
        } else {
            let mut scratch = world.resource_mut::<GameplayAbilityScratch>();
            if let Some(pending) = scratch
                .pending_bindings
                .get_mut(&(binding.target.to_bits(), binding.order))
                .filter(|pending| {
                    pending.actor == binding.actor
                        && pending.action == binding.action
                        && pending.bound_index == binding.bound_index
                        && pending.effect == binding.effect
                        && pending.target == binding.target
                })
            {
                pending.remove_when_applied = true;
            }
        }
    }
    world.resource_mut::<GameplayBindingIndex>().bindings = keep;
}

fn reconcile_active_actions(world: &mut World, now: u64) {
    for actor in actors_with_state(world) {
        let active: Vec<(crate::ActionInstanceId, crate::AbilityId)> = world
            .get::<GameplayAbilityState>(actor)
            .map(|state| {
                state
                    .active
                    .iter()
                    .map(|active| (active.action, active.ability))
                    .collect()
            })
            .unwrap_or_default();
        for (action, ability) in active {
            let reason = match world.get::<ActorInstance>(actor) {
                None => Some(AbilityInterruptReason::Death),
                Some(instance) => {
                    let dead = world
                        .get_resource::<ActorRuntime>()
                        .is_some_and(|runtime| instance.is_dead(runtime));
                    if dead {
                        Some(AbilityInterruptReason::Death)
                    } else if instance.fault().is_some()
                        || instance.action().map(|intent| intent.instance) != Some(action)
                    {
                        Some(AbilityInterruptReason::StateLost)
                    } else {
                        None
                    }
                }
            };
            if let Some(reason) = reason {
                finalize_interrupted_active(world, actor, action, ability, reason, now);
            }
        }
    }
}

fn sync_actions(world: &mut World) {
    let Some((now, effects)) = world
        .get_resource::<ActorEffects>()
        .map(|actor_effects| (actor_effects.tick(), actor_effects.effects().to_vec()))
    else {
        return;
    };

    let total_effects = effects.len();
    for (index, (actor, effect)) in effects.iter().copied().enumerate() {
        match effect {
            ActorEffect::ActionStarted(intent) => {
                let pending = world
                    .get_mut::<GameplayAbilityState>(actor)
                    .and_then(|mut state| {
                        let index = state
                            .pending
                            .iter()
                            .position(|pending| pending.ability == intent.ability)?;
                        Some(state.pending.remove(index))
                    });
                let Some(pending) = pending else {
                    continue;
                };
                let active = ActiveAbilityRuntime {
                    action: intent.instance,
                    ability: pending.ability,
                    target: pending.target,
                    phase: intent.phase,
                    started_tick: now,
                    executed_tick: None,
                    costs: pending.costs.into_boxed_slice(),
                    periodic_next_tick: None,
                    bound_effects: Box::default(),
                };
                if let Some(mut state) = world.get_mut::<GameplayAbilityState>(actor) {
                    state.active.push(active);
                }
                emit_event(
                    world,
                    actor,
                    pending.ability,
                    Some(pending.order),
                    GameplayAbilityEventKind::Started {
                        action: intent.instance,
                    },
                );
                match commit_costs(world, actor, intent.instance, CostTiming::Start) {
                    Ok(costs) => {
                        emit_committed(world, actor, pending.ability, intent.instance, &costs);
                    }
                    Err(attribute) => {
                        interrupt_active(
                            world,
                            actor,
                            intent.instance,
                            AbilityInterruptReason::ResourceDepleted(attribute),
                            now,
                        );
                        continue;
                    }
                }
                start_cooldowns(
                    world,
                    actor,
                    intent.instance,
                    pending.ability,
                    CooldownStartTiming::Start,
                    now,
                );
                trigger_bindings(
                    world,
                    actor,
                    intent.instance,
                    pending.ability,
                    AbilityEffectTrigger::Start,
                    now,
                );
            }
            ActorEffect::ActionPhaseChanged(intent) => {
                let Some(ability) =
                    world
                        .get_mut::<GameplayAbilityState>(actor)
                        .and_then(|mut state| {
                            let active = state
                                .active
                                .iter_mut()
                                .find(|active| active.action == intent.instance)?;
                            active.phase = intent.phase;
                            Some(active.ability)
                        })
                else {
                    continue;
                };
                emit_event(
                    world,
                    actor,
                    ability,
                    None,
                    GameplayAbilityEventKind::PhaseChanged {
                        action: intent.instance,
                        phase: intent.phase,
                    },
                );
                if intent.phase == crate::AbilityPhase::Recovering {
                    trigger_bindings(
                        world,
                        actor,
                        intent.instance,
                        ability,
                        AbilityEffectTrigger::Recover,
                        now,
                    );
                }
            }
            ActorEffect::ActionExecuted(intent) => {
                let ability = {
                    let Some(mut state) = world.get_mut::<GameplayAbilityState>(actor) else {
                        continue;
                    };
                    let Some(active) = state
                        .active
                        .iter_mut()
                        .find(|active| active.action == intent.instance)
                    else {
                        continue;
                    };
                    if active.executed_tick.is_some() {
                        continue;
                    }
                    active.executed_tick = Some(now);
                    active.phase = intent.phase;
                    active.ability
                };
                emit_event(
                    world,
                    actor,
                    ability,
                    None,
                    GameplayAbilityEventKind::Executed {
                        action: intent.instance,
                    },
                );
                match commit_costs(world, actor, intent.instance, CostTiming::Execute) {
                    Ok(costs) => {
                        emit_committed(world, actor, ability, intent.instance, &costs);
                    }
                    Err(attribute) => {
                        interrupt_active(
                            world,
                            actor,
                            intent.instance,
                            AbilityInterruptReason::ResourceDepleted(attribute),
                            now,
                        );
                        continue;
                    }
                }
                start_cooldowns(
                    world,
                    actor,
                    intent.instance,
                    ability,
                    CooldownStartTiming::Execute,
                    now,
                );
                trigger_bindings(
                    world,
                    actor,
                    intent.instance,
                    ability,
                    AbilityEffectTrigger::Execute,
                    now,
                );
                let interval = world
                    .get_resource::<ActorRuntime>()
                    .and_then(|runtime| runtime.gameplay_ability(ability))
                    .and_then(|definition| definition.periodic.as_ref())
                    .map(|periodic| periodic.interval_ticks);
                if let Some(interval) = interval
                    && let Some(mut state) = world.get_mut::<GameplayAbilityState>(actor)
                    && let Some(active) = state
                        .active
                        .iter_mut()
                        .find(|active| active.action == intent.instance)
                {
                    active.periodic_next_tick = Some(now + interval);
                }
            }
            ActorEffect::ActionStopped(intent) => {
                let Some(active) = world
                    .get::<GameplayAbilityState>(actor)
                    .and_then(|state| state.active_by_action(intent.instance))
                    .cloned()
                else {
                    continue;
                };
                let ability = active.ability;
                let pending_reason =
                    world
                        .get_mut::<GameplayAbilityState>(actor)
                        .and_then(|mut state| {
                            let index = state
                                .pending_stops
                                .iter()
                                .position(|stop| stop.action == intent.instance)?;
                            Some(state.pending_stops.remove(index).reason)
                        });
                let dead = match world.get::<ActorInstance>(actor) {
                    None => true,
                    Some(instance) => world
                        .get_resource::<ActorRuntime>()
                        .is_none_or(|runtime| instance.is_dead(runtime)),
                };
                let replaced = !dead && index + 1 < total_effects && {
                    let later = &effects[index + 1..total_effects];
                    later.iter().any(|(next_actor, next_effect)| {
                        *next_actor == actor && matches!(next_effect, ActorEffect::ActionStarted(_))
                    })
                };
                let normal_finish = {
                    let template = world
                        .get_resource::<ActorRuntime>()
                        .and_then(|runtime| runtime.ability_spec(ability))
                        .map(|spec| spec.template);
                    intent.phase == crate::AbilityPhase::Recovering
                        || template == Some(AbilityTemplate::Instant)
                };
                let fallback_reason = if dead {
                    Some(AbilityInterruptReason::Death)
                } else if replaced {
                    Some(AbilityInterruptReason::Replaced)
                } else if normal_finish {
                    None
                } else {
                    Some(AbilityInterruptReason::Cancelled)
                };
                let interrupt_reason = pending_reason.or(fallback_reason);
                if let Some(reason) = interrupt_reason {
                    finalize_interrupted_active(
                        world,
                        actor,
                        intent.instance,
                        ability,
                        reason,
                        now,
                    );
                    continue;
                }
                match commit_costs(world, actor, intent.instance, CostTiming::End) {
                    Ok(costs) => {
                        emit_committed(world, actor, ability, intent.instance, &costs);
                    }
                    Err(attribute) => {
                        finalize_interrupted_active(
                            world,
                            actor,
                            intent.instance,
                            ability,
                            AbilityInterruptReason::ResourceDepleted(attribute),
                            now,
                        );
                        continue;
                    }
                }
                start_cooldowns(
                    world,
                    actor,
                    intent.instance,
                    ability,
                    CooldownStartTiming::End,
                    now,
                );
                trigger_bindings(
                    world,
                    actor,
                    intent.instance,
                    ability,
                    AbilityEffectTrigger::End,
                    now,
                );
                trigger_bindings(
                    world,
                    actor,
                    intent.instance,
                    ability,
                    AbilityEffectTrigger::Stop,
                    now,
                );
                cleanup_bound_effects(world, actor, intent.instance);
                if let Some(mut state) = world.get_mut::<GameplayAbilityState>(actor) {
                    state.remove_active(intent.instance);
                }
                emit_event(
                    world,
                    actor,
                    ability,
                    None,
                    GameplayAbilityEventKind::Finished {
                        action: intent.instance,
                    },
                );
            }
            ActorEffect::Movement(_) | ActorEffect::Signal(_) => {}
        }
    }

    reconcile_active_actions(world, now);
    cleanup_orphaned_bindings(world);

    // Any activation that never produced ActionStarted was rejected by the
    // state machine (or suppressed by a duplicate order). Release it without
    // charging resources and report a structured failure.
    for actor in actors_with_state(world) {
        let pending = world
            .get_mut::<GameplayAbilityState>(actor)
            .map(|mut state| std::mem::take(&mut state.pending))
            .unwrap_or_default();
        for pending in pending {
            emit_event(
                world,
                actor,
                pending.ability,
                Some(pending.order),
                GameplayAbilityEventKind::Rejected(AbilityFailureReason::StateNotAllowed),
            );
        }
    }
}

fn commit_costs(
    world: &mut World,
    actor: Entity,
    action: crate::ActionInstanceId,
    timing: CostTiming,
) -> Result<Vec<(AttributeId, f32)>, AttributeId> {
    let costs: Vec<(AttributeId, f32)> = {
        let Some(state) = world.get::<GameplayAbilityState>(actor) else {
            return Ok(Vec::new());
        };
        let Some(active) = state.active_by_action(action) else {
            return Ok(Vec::new());
        };
        active
            .costs
            .iter()
            .filter(|cost| !cost.committed && !cost.released && cost.timing == timing)
            .map(|cost| (cost.attribute, cost.amount))
            .collect()
    };
    if costs.is_empty() {
        return Ok(Vec::new());
    }
    let mut totals: BTreeMap<AttributeId, f32> = BTreeMap::new();
    for &(attribute, amount) in &costs {
        *totals.entry(attribute).or_insert(0.0) += amount;
    }
    for &attribute in totals.keys() {
        let Some(attributes) = world.get::<AttributeSet>(actor) else {
            return Err(attribute);
        };
        let Some(value) = attributes.value(attribute) else {
            return Err(attribute);
        };
        let (reserved, spent) = world
            .get::<GameplayAbilityState>(actor)
            .map_or((0.0, 0.0), |state| {
                (state.reserved(attribute), state.spent_this_tick(attribute))
            });
        if value.current - spent + 1e-5 < reserved {
            return Err(attribute);
        }
    }
    {
        let Some(mut attributes) = world.get_mut::<AttributeSet>(actor) else {
            return Err(*totals.keys().next().unwrap());
        };
        for (&attribute, &total) in &totals {
            attributes
                .consume(attribute, total)
                .map_err(|_| attribute)?;
        }
    }
    if let Some(mut state) = world.get_mut::<GameplayAbilityState>(actor) {
        for (&attribute, &total) in &totals {
            state.record_spent_this_tick(attribute, total);
        }
        if let Some(active) = state.active.iter_mut().find(|a| a.action == action) {
            for cost in active.costs.iter_mut() {
                if !cost.committed && !cost.released && cost.timing == timing {
                    cost.committed = true;
                }
            }
        }
    }
    Ok(costs)
}

fn start_cooldowns(
    world: &mut World,
    actor: Entity,
    action: crate::ActionInstanceId,
    ability: crate::AbilityId,
    timing: CooldownStartTiming,
    now: u64,
) {
    let rules: Vec<CooldownRule> = world
        .get_resource::<ActorRuntime>()
        .map(|runtime| {
            runtime
                .gameplay_ability_registry()
                .cooldown_rules(ability)
                .filter(|rule| rule.start_timing == timing)
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    for rule in rules {
        let Some(effect) = world
            .get_resource::<ActorRuntime>()
            .and_then(|runtime| runtime.effect_id(&rule.effect_name))
        else {
            continue;
        };
        let existing: Vec<EffectInstanceId> = {
            let runtime = world.resource::<ActorRuntime>();
            let registry = runtime.gameplay_ability_registry();
            world
                .get::<ActiveEffects>(actor)
                .map_or_else(Vec::new, |effects| {
                    effects
                        .iter()
                        .filter(|effect| effect.expire_tick.is_none_or(|expire| expire > now))
                        .filter(|effect| {
                            cooldown_identity_for_effect(runtime, registry, effect.definition)
                                .is_some_and(|(key, _)| key == rule.key)
                        })
                        .map(|effect| effect.instance)
                        .collect()
                })
        };
        for instance in existing {
            let order = next_order(world);
            let _ = world.write_message(EffectRequest {
                target: actor,
                order,
                command: EffectCommand::Remove { instance },
            });
        }
        let order = next_order(world);
        let _ = world.write_message(EffectRequest {
            target: actor,
            order,
            command: EffectCommand::Apply {
                effect,
                instigator: Some(actor),
            },
        });
        emit_event(
            world,
            actor,
            ability,
            None,
            GameplayAbilityEventKind::CooldownStarted {
                action,
                kind: rule.kind,
                ticks: rule.ticks,
            },
        );
    }
}

fn trigger_bindings(
    world: &mut World,
    actor: Entity,
    action: crate::ActionInstanceId,
    ability: crate::AbilityId,
    trigger: AbilityEffectTrigger,
    now: u64,
) {
    let active = world
        .get::<GameplayAbilityState>(actor)
        .and_then(|state| state.active_by_action(action))
        .cloned();
    let Some(active) = active else {
        return;
    };
    let bindings: Vec<AbilityEffectBinding> = world
        .get_resource::<ActorRuntime>()
        .and_then(|runtime| runtime.gameplay_ability(ability))
        .map(|definition| {
            let mut bindings = definition
                .effects
                .iter()
                .copied()
                .filter(|binding| binding.trigger == trigger)
                .collect::<Vec<_>>();
            if trigger == AbilityEffectTrigger::Periodic
                && let Some(periodic) = &definition.periodic
            {
                bindings.extend(periodic.effects.iter().copied());
            }
            bindings
        })
        .unwrap_or_default();
    for binding in bindings {
        apply_binding(world, actor, action, ability, active.target, binding, now);
    }
}

fn apply_binding(
    world: &mut World,
    actor: Entity,
    action: crate::ActionInstanceId,
    ability: crate::AbilityId,
    active_target: Option<Entity>,
    binding: AbilityEffectBinding,
    _now: u64,
) {
    let target = match binding.target {
        AbilityEffectTarget::Caster => actor,
        AbilityEffectTarget::Target => match active_target {
            Some(target) => target,
            None => return,
        },
    };
    let bound_index = {
        let Some(mut state) = world.get_mut::<GameplayAbilityState>(actor) else {
            return;
        };
        let Some(active) = state
            .active
            .iter_mut()
            .find(|active| active.action == action)
        else {
            return;
        };
        let index = active.bound_effects.len();
        let mut bound = active.bound_effects.to_vec();
        bound.push(BoundEffectRuntime {
            effect: binding.effect,
            target,
            trigger: binding.trigger,
            remove_on_end: binding.remove_on_end,
            applied: false,
            instance: None,
        });
        active.bound_effects = bound.into_boxed_slice();
        index
    };
    let order = next_order(world);
    {
        let mut scratch = world.resource_mut::<GameplayAbilityScratch>();
        scratch.pending_bindings.insert(
            (target.to_bits(), order),
            PendingEffectBinding {
                actor,
                action,
                target,
                effect: binding.effect,
                bound_index,
                remove_when_applied: false,
            },
        );
    }
    if binding.remove_on_end {
        world
            .resource_mut::<GameplayBindingIndex>()
            .track(TrackedBinding {
                actor,
                action,
                bound_index,
                target,
                effect: binding.effect,
                order,
                instance: None,
            });
    }
    let _ = world.write_message(EffectRequest {
        target,
        order,
        command: EffectCommand::Apply {
            effect: binding.effect,
            instigator: Some(actor),
        },
    });
    emit_event(
        world,
        actor,
        ability,
        None,
        GameplayAbilityEventKind::EffectTriggered {
            action,
            effect: binding.effect,
            target,
        },
    );
}

fn cleanup_bound_effects(world: &mut World, actor: Entity, action: crate::ActionInstanceId) {
    let active = world
        .get::<GameplayAbilityState>(actor)
        .and_then(|state| state.active_by_action(action))
        .cloned();
    let Some(active) = active else {
        return;
    };
    for (bound_index, bound) in active.bound_effects.iter().enumerate() {
        if !bound.remove_on_end {
            continue;
        }
        if let Some(instance) = bound.instance {
            let order = next_order(world);
            let _ = world.write_message(EffectRequest {
                target: bound.target,
                order,
                command: EffectCommand::Remove { instance },
            });
        } else {
            let mut scratch = world.resource_mut::<GameplayAbilityScratch>();
            if let Some(pending) = scratch.pending_bindings.values_mut().find(|pending| {
                pending.actor == actor
                    && pending.action == action
                    && pending.bound_index == bound_index
                    && pending.effect == bound.effect
                    && pending.target == bound.target
            }) {
                pending.remove_when_applied = true;
            }
        }
    }
    world
        .resource_mut::<GameplayBindingIndex>()
        .remove_action(actor, action);
}

fn finalize_interrupted_active(
    world: &mut World,
    actor: Entity,
    action: crate::ActionInstanceId,
    ability: crate::AbilityId,
    reason: AbilityInterruptReason,
    now: u64,
) {
    trigger_bindings(
        world,
        actor,
        action,
        ability,
        AbilityEffectTrigger::Stop,
        now,
    );
    cleanup_bound_effects(world, actor, action);
    if let Some(mut state) = world.get_mut::<GameplayAbilityState>(actor) {
        state.remove_active(action);
        state.pending_stops.retain(|stop| stop.action != action);
    }
    emit_event(
        world,
        actor,
        ability,
        None,
        GameplayAbilityEventKind::Interrupted { action, reason },
    );
}

fn interrupt_active(
    world: &mut World,
    actor: Entity,
    action: crate::ActionInstanceId,
    reason: AbilityInterruptReason,
    now: u64,
) {
    let Some(active) = world
        .get::<GameplayAbilityState>(actor)
        .and_then(|state| state.active_by_action(action))
    else {
        return;
    };
    let ability = active.ability;
    let still_current = world
        .get::<ActorInstance>(actor)
        .and_then(|instance| instance.action())
        .is_some_and(|intent| intent.instance == action);
    finalize_interrupted_active(world, actor, action, ability, reason, now);
    if still_current {
        let order = next_order(world);
        let _ = world.write_message(ActorMessage {
            target: actor,
            order,
            event: ActorEvent::CancelAbility,
        });
    }
}

fn capture_effects(world: &mut World) {
    let mut scratch = world
        .remove_resource::<GameplayAbilityScratch>()
        .unwrap_or_default();
    let receipts: Vec<crate::EffectReceipt> = {
        if world
            .get_resource::<Messages<crate::EffectReceipt>>()
            .is_none()
        {
            world.insert_resource(scratch);
            return;
        }
        let messages = world.resource::<Messages<crate::EffectReceipt>>();
        scratch.receipt_cursor.read(messages).cloned().collect()
    };
    let mut removals: Vec<(Entity, EffectInstanceId)> = Vec::new();
    for receipt in receipts {
        let key = (receipt.target.to_bits(), receipt.order);
        let Some(binding) = scratch.pending_bindings.remove(&key) else {
            continue;
        };
        match receipt.outcome {
            EffectReceiptOutcome::Applied { .. } => {
                let instance = receipt.instance;
                if let Some(instance) = instance {
                    world
                        .resource_mut::<GameplayBindingIndex>()
                        .record_instance(
                            binding.actor,
                            binding.action,
                            binding.bound_index,
                            instance,
                        );
                }
                if let Some(mut state) = world.get_mut::<GameplayAbilityState>(binding.actor)
                    && let Some(active) = state
                        .active
                        .iter_mut()
                        .find(|active| active.action == binding.action)
                    && let Some(bound) = active.bound_effects.get_mut(binding.bound_index)
                {
                    bound.applied = true;
                    bound.instance = instance;
                }
                if binding.remove_when_applied
                    && let Some(instance) = instance
                {
                    removals.push((binding.target, instance));
                }
            }
            EffectReceiptOutcome::Rejected(_) => {
                world.resource_mut::<GameplayBindingIndex>().remove_binding(
                    binding.actor,
                    binding.action,
                    binding.bound_index,
                );
            }
            EffectReceiptOutcome::Removed { .. }
            | EffectReceiptOutcome::Dispelled { .. }
            | EffectReceiptOutcome::Cleared { .. } => {}
        }
    }
    for (target, instance) in removals {
        let order = next_order(world);
        let _ = world.write_message(EffectRequest {
            target,
            order,
            command: EffectCommand::Remove { instance },
        });
    }
    world.insert_resource(scratch);
}
