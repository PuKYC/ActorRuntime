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
        AbilityFailureReason, AbilityInternalError, AbilityInterruptReason, ActiveAbilityRuntime,
        BoundEffectRuntime, GameplayAbilityEvent, GameplayAbilityEventKind,
        GameplayAbilityProducer, GameplayAbilityRequest, GameplayAbilityScratch,
        GameplayAbilityState, GameplayBindingIndex, PendingActivation, PendingCooldown,
        PendingEffectBinding, ReservedCost, TrackedBinding,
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

fn active_cooldown_entries(
    world: &World,
    actor: Entity,
    state: Option<&GameplayAbilityState>,
    runtime: &ActorRuntime,
    now: u64,
) -> Vec<(ResolvedCooldownKey, CooldownKind, Option<EffectInstanceId>)> {
    let registry = runtime.gameplay_ability_registry();
    let mut entries = Vec::new();
    if let Some(effects) = world.get::<ActiveEffects>(actor) {
        for effect in effects.iter() {
            if effect.expire_tick.is_some_and(|expire| expire <= now) {
                continue;
            }
            if let Some((key, kind)) =
                cooldown_identity_for_effect(runtime, registry, effect.definition)
            {
                entries.push((key, kind, Some(effect.instance)));
            }
        }
    }
    if let Some(state) = state {
        for pending in state.pending.iter() {
            for rule in registry.cooldown_rules(pending.ability) {
                if rule.start_timing != CooldownStartTiming::End {
                    entries.push((rule.key, rule.kind, None));
                }
            }
        }
    }
    entries
}

fn active_cooldowns(
    world: &World,
    actor: Entity,
    state: Option<&GameplayAbilityState>,
    runtime: &ActorRuntime,
    now: u64,
) -> Vec<(ResolvedCooldownKey, CooldownKind)> {
    let mut keys: Vec<_> = active_cooldown_entries(world, actor, state, runtime, now)
        .into_iter()
        .map(|(key, kind, _)| (key, kind))
        .collect();
    keys.sort();
    keys.dedup();
    keys
}

fn check_active_cooldowns(
    runtime: &ActorRuntime,
    ability: crate::AbilityId,
    active: &[(ResolvedCooldownKey, CooldownKind)],
) -> Result<(), AbilityFailureReason> {
    let registry = runtime.gameplay_ability_registry();
    if active.is_empty() {
        return Ok(());
    }
    if active
        .iter()
        .any(|(key, _)| *key == ResolvedCooldownKey::Global)
    {
        return Err(AbilityFailureReason::GlobalCooldown);
    }
    for rule in registry.cooldown_rules(ability) {
        if active.iter().any(|(key, _)| *key == rule.key) {
            return Err(AbilityFailureReason::OnCooldown(rule.kind));
        }
    }
    Ok(())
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
    validate_target_policy(
        world,
        runtime,
        request.actor,
        request.target,
        definition.target,
    )
}

fn validate_target_policy(
    world: &World,
    runtime: &ActorRuntime,
    actor: Entity,
    target: Option<Entity>,
    policy: AbilityTargetPolicy,
) -> Result<(), AbilityFailureReason> {
    if policy.required && target.is_none() {
        return Err(AbilityFailureReason::InvalidTarget);
    }
    let Some(target) = target else {
        return Ok(());
    };
    if !policy.allow_self && target == actor {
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
    let state = world.get::<GameplayAbilityState>(request.actor);
    let active = active_cooldowns(world, request.actor, state, runtime, now);
    check_active_cooldowns(runtime, request.ability, &active)
}

fn validate_action_cooldowns(
    world: &World,
    actor: Entity,
    ability: crate::AbilityId,
    action: crate::ActionInstanceId,
    now: u64,
) -> Result<(), AbilityFailureReason> {
    let Some(runtime) = world.get_resource::<ActorRuntime>() else {
        return Ok(());
    };
    let state = world.get::<GameplayAbilityState>(actor);
    let excluded: Vec<EffectInstanceId> = state
        .and_then(|state| state.active_by_action(action))
        .map(|active| active.cooldown_instances.clone())
        .unwrap_or_default();
    let mut active: Vec<(ResolvedCooldownKey, CooldownKind)> =
        active_cooldown_entries(world, actor, state, runtime, now)
            .into_iter()
            .filter(|(_, _, instance)| {
                instance.is_none_or(|instance| !excluded.contains(&instance))
            })
            .map(|(key, kind, _)| (key, kind))
            .collect();
    active.sort();
    active.dedup();
    check_active_cooldowns(runtime, ability, &active)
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
    scratch.pending_cooldowns.clear();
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
                let batch: Vec<(AttributeId, f32)> = totals
                    .iter()
                    .map(|(&attribute, &total)| (attribute, total))
                    .collect();
                let failed = match world.get_mut::<AttributeSet>(actor) {
                    Some(mut attributes) => match attributes.try_consume_batch(&batch) {
                        Ok(()) => None,
                        Err(crate::AttributeError::InsufficientResource(attribute)) => {
                            Some(attribute)
                        }
                        Err(_) => totals.keys().next().copied(),
                    },
                    None => totals.keys().next().copied(),
                };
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

fn action_instance_owns_slot(
    world: &World,
    actor: Entity,
    action: crate::ActionInstanceId,
    effects: &[(Entity, ActorEffect)],
    index: usize,
) -> bool {
    let Some(instance) = world.get::<ActorInstance>(actor) else {
        return false;
    };
    if let Some(current) = instance.action() {
        return current.instance == action;
    }
    // Zero-duration actions can emit ActionStarted, ActionExecuted, and
    // ActionStopped within one ActorEffects batch. The final ActorInstance
    // already has no action while the executing notification is still valid.
    effects[index + 1..].iter().any(|(target, effect)| {
        *target == actor
            && matches!(
                effect,
                ActorEffect::ActionStopped(stopped) if stopped.instance == action
            )
    })
}

fn action_instance_is_current(
    world: &World,
    actor: Entity,
    action: crate::ActionInstanceId,
    effects: &[(Entity, ActorEffect)],
    index: usize,
) -> bool {
    let Some(instance) = world.get::<ActorInstance>(actor) else {
        return false;
    };
    if instance.fault().is_some() {
        return false;
    }
    if let Some(runtime) = world.get_resource::<ActorRuntime>()
        && instance.is_dead(runtime)
    {
        return false;
    }
    action_instance_owns_slot(world, actor, action, effects, index)
}

fn handle_action_executed(
    world: &mut World,
    actor: Entity,
    now: u64,
    intent: crate::ActionIntent,
    effects: &[(Entity, ActorEffect)],
    index: usize,
) {
    let action = intent.instance;
    // 1. Find the active runtime for this action instance. Missing instances
    // are stale notifications or were already interrupted.
    let (ability, target) = match world
        .get::<GameplayAbilityState>(actor)
        .and_then(|state| state.active_by_action(action))
    {
        Some(active) => {
            if active.executed_tick.is_some() {
                return;
            }
            (active.ability, active.target)
        }
        None => return,
    };

    // 2. Validate that the action instance is still live.
    if !action_instance_is_current(world, actor, action, effects, index) {
        return;
    }

    // 3. Revalidate target policy before committing Execute costs.
    {
        let Some(runtime) = world.get_resource::<ActorRuntime>() else {
            return;
        };
        let Some(definition) = runtime.gameplay_ability(ability) else {
            interrupt_active(
                world,
                actor,
                action,
                AbilityInterruptReason::InternalError,
                now,
            );
            return;
        };
        if validate_target_policy(world, runtime, actor, target, definition.target).is_err() {
            interrupt_active(
                world,
                actor,
                action,
                AbilityInterruptReason::TargetLost,
                now,
            );
            return;
        }
    }

    // 4. Final resource validation and applicable cooldown validation before
    // any commit. The cast's own confirmed cooldowns are excluded.
    if let Err(attribute) = validate_costs(world, actor, action, CostTiming::Execute) {
        interrupt_active(
            world,
            actor,
            action,
            AbilityInterruptReason::ResourceDepleted(attribute),
            now,
        );
        return;
    }
    if let Err(reason) = validate_action_cooldowns(world, actor, ability, action, now) {
        let kind = match reason {
            AbilityFailureReason::OnCooldown(kind) => kind,
            AbilityFailureReason::GlobalCooldown => CooldownKind::Global,
            _ => CooldownKind::Independent,
        };
        interrupt_active(
            world,
            actor,
            action,
            AbilityInterruptReason::CooldownBlocked(kind),
            now,
        );
        return;
    }

    // 5. Commit Execute costs atomically. No success notification is emitted
    // before this succeeds.
    let costs = match commit_costs(world, actor, action, CostTiming::Execute) {
        Ok(costs) => costs,
        Err(attribute) => {
            interrupt_active(
                world,
                actor,
                action,
                AbilityInterruptReason::ResourceDepleted(attribute),
                now,
            );
            return;
        }
    };
    emit_committed(world, actor, ability, action, &costs);

    // 6. Create cooldown requests, then execution effect requests.
    if !start_cooldowns(
        world,
        actor,
        action,
        ability,
        CooldownStartTiming::Execute,
        now,
    ) {
        interrupt_active(
            world,
            actor,
            action,
            AbilityInterruptReason::InternalError,
            now,
        );
        return;
    }
    trigger_bindings(
        world,
        actor,
        action,
        ability,
        AbilityEffectTrigger::Execute,
        now,
    );

    // 7. Record successful execution, publish Executed, then start periodic
    // scheduling.
    let interval = world
        .get_resource::<ActorRuntime>()
        .and_then(|runtime| runtime.gameplay_ability(ability))
        .and_then(|definition| definition.periodic.as_ref())
        .map(|periodic| periodic.interval_ticks);
    {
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
        active.executed_tick = Some(now);
        active.phase = intent.phase;
    }
    emit_event(
        world,
        actor,
        ability,
        None,
        GameplayAbilityEventKind::Executed { action },
    );
    if let Some(interval) = interval
        && let Some(mut state) = world.get_mut::<GameplayAbilityState>(actor)
        && let Some(active) = state
            .active
            .iter_mut()
            .find(|active| active.action == action)
    {
        active.periodic_next_tick = Some(now + interval);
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
                // Ignore duplicate notifications for an instance that already
                // started and stale notifications for an instance that no
                // longer owns the actor's action slot.
                if world
                    .get::<GameplayAbilityState>(actor)
                    .is_some_and(|state| state.active_by_action(intent.instance).is_some())
                    || !action_instance_owns_slot(world, actor, intent.instance, &effects, index)
                {
                    continue;
                }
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
                    started_cooldown_rules: Vec::new(),
                    cooldown_instances: Vec::new(),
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
                if !start_cooldowns(
                    world,
                    actor,
                    intent.instance,
                    pending.ability,
                    CooldownStartTiming::Start,
                    now,
                ) {
                    interrupt_active(
                        world,
                        actor,
                        intent.instance,
                        AbilityInterruptReason::InternalError,
                        now,
                    );
                    continue;
                }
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
                handle_action_executed(world, actor, now, intent, &effects, index);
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
                if !start_cooldowns(
                    world,
                    actor,
                    intent.instance,
                    ability,
                    CooldownStartTiming::End,
                    now,
                ) {
                    finalize_interrupted_active(
                        world,
                        actor,
                        intent.instance,
                        ability,
                        AbilityInterruptReason::InternalError,
                        now,
                    );
                    continue;
                }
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

fn pending_costs_for(
    world: &World,
    actor: Entity,
    action: crate::ActionInstanceId,
    timing: CostTiming,
) -> Vec<(AttributeId, f32)> {
    let Some(state) = world.get::<GameplayAbilityState>(actor) else {
        return Vec::new();
    };
    let Some(active) = state.active_by_action(action) else {
        return Vec::new();
    };
    active
        .costs
        .iter()
        .filter(|cost| !cost.committed && !cost.released && cost.timing == timing)
        .map(|cost| (cost.attribute, cost.amount))
        .collect()
}

fn aggregate_cost_totals(costs: &[(AttributeId, f32)]) -> BTreeMap<AttributeId, f32> {
    let mut totals = BTreeMap::new();
    for &(attribute, amount) in costs {
        *totals.entry(attribute).or_insert(0.0) += amount;
    }
    totals
}

fn validate_cost_totals(
    world: &World,
    actor: Entity,
    totals: &BTreeMap<AttributeId, f32>,
) -> Result<(), AttributeId> {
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
    Ok(())
}

fn validate_costs(
    world: &World,
    actor: Entity,
    action: crate::ActionInstanceId,
    timing: CostTiming,
) -> Result<Vec<(AttributeId, f32)>, AttributeId> {
    let costs = pending_costs_for(world, actor, action, timing);
    if costs.is_empty() {
        return Ok(costs);
    }
    let totals = aggregate_cost_totals(&costs);
    validate_cost_totals(world, actor, &totals)?;
    Ok(costs)
}

fn commit_costs(
    world: &mut World,
    actor: Entity,
    action: crate::ActionInstanceId,
    timing: CostTiming,
) -> Result<Vec<(AttributeId, f32)>, AttributeId> {
    let costs = validate_costs(world, actor, action, timing)?;
    if costs.is_empty() {
        return Ok(Vec::new());
    }
    let totals = aggregate_cost_totals(&costs);
    let batch: Vec<(AttributeId, f32)> = totals
        .iter()
        .map(|(&attribute, &total)| (attribute, total))
        .collect();
    let failed = match world.get_mut::<AttributeSet>(actor) {
        Some(mut attributes) => match attributes.try_consume_batch(&batch) {
            Ok(()) => None,
            Err(crate::AttributeError::InsufficientResource(attribute)) => Some(attribute),
            Err(_) => totals.keys().next().copied(),
        },
        None => totals.keys().next().copied(),
    };
    if let Some(attribute) = failed {
        return Err(attribute);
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
) -> bool {
    let rules: Vec<(usize, CooldownRule)> = world
        .get_resource::<ActorRuntime>()
        .map(|runtime| {
            let registry = runtime.gameplay_ability_registry();
            registry
                .cooldown_rule_indices(ability)
                .iter()
                .filter_map(|&index| {
                    let rule = registry.cooldown_rule(index)?;
                    (rule.start_timing == timing).then_some((index, rule.clone()))
                })
                .collect()
        })
        .unwrap_or_default();
    for (rule_index, rule) in rules {
        let already_started = world
            .get::<GameplayAbilityState>(actor)
            .and_then(|state| state.active_by_action(action))
            .is_some_and(|active| active.started_cooldown_rules.contains(&rule_index));
        if already_started {
            continue;
        }
        let Some(effect) = world
            .get_resource::<ActorRuntime>()
            .and_then(|runtime| runtime.effect_id(&rule.effect_name))
        else {
            emit_event(
                world,
                actor,
                ability,
                None,
                GameplayAbilityEventKind::InternalError {
                    action,
                    error: AbilityInternalError::CooldownEffectMissing { kind: rule.kind },
                },
            );
            return false;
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
        if let Some(mut state) = world.get_mut::<GameplayAbilityState>(actor)
            && let Some(active) = state
                .active
                .iter_mut()
                .find(|active| active.action == action)
            && !active.started_cooldown_rules.contains(&rule_index)
        {
            active.started_cooldown_rules.push(rule_index);
        }
        for instance in existing {
            let order = next_order(world);
            let _ = world.write_message(EffectRequest {
                target: actor,
                order,
                command: EffectCommand::Remove { instance },
            });
        }
        let order = next_order(world);
        world
            .resource_mut::<GameplayAbilityScratch>()
            .pending_cooldowns
            .insert(
                (actor.to_bits(), order),
                PendingCooldown {
                    actor,
                    action,
                    ability,
                    kind: rule.kind,
                    ticks: rule.ticks,
                },
            );
        let _ = world.write_message(EffectRequest {
            target: actor,
            order,
            command: EffectCommand::Apply {
                effect,
                instigator: Some(actor),
            },
        });
    }
    true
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
    let now = current_tick(world);
    let mut removals: Vec<(Entity, EffectInstanceId)> = Vec::new();
    let mut recoveries: Vec<(Entity, crate::ActionInstanceId)> = Vec::new();
    for receipt in receipts {
        let key = (receipt.target.to_bits(), receipt.order);
        if let Some(cooldown) = scratch.pending_cooldowns.remove(&key) {
            match receipt.outcome {
                EffectReceiptOutcome::Applied { .. } => {
                    if let Some(instance) = receipt.instance
                        && let Some(mut state) =
                            world.get_mut::<GameplayAbilityState>(cooldown.actor)
                        && let Some(active) = state
                            .active
                            .iter_mut()
                            .find(|active| active.action == cooldown.action)
                        && !active.cooldown_instances.contains(&instance)
                    {
                        active.cooldown_instances.push(instance);
                    }
                    emit_event(
                        world,
                        cooldown.actor,
                        cooldown.ability,
                        None,
                        GameplayAbilityEventKind::CooldownStarted {
                            action: cooldown.action,
                            kind: cooldown.kind,
                            ticks: cooldown.ticks,
                        },
                    );
                }
                EffectReceiptOutcome::Rejected(error) => {
                    emit_event(
                        world,
                        cooldown.actor,
                        cooldown.ability,
                        None,
                        GameplayAbilityEventKind::InternalError {
                            action: cooldown.action,
                            error: AbilityInternalError::CooldownRejected {
                                kind: cooldown.kind,
                                error,
                            },
                        },
                    );
                    recoveries.push((cooldown.actor, cooldown.action));
                }
                EffectReceiptOutcome::Removed { .. }
                | EffectReceiptOutcome::Dispelled { .. }
                | EffectReceiptOutcome::Cleared { .. } => {}
            }
            continue;
        }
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
    for (actor, action) in recoveries {
        let still_active = world
            .get::<GameplayAbilityState>(actor)
            .and_then(|state| state.active_by_action(action))
            .is_some();
        if still_active {
            interrupt_active(
                world,
                actor,
                action,
                AbilityInterruptReason::InternalError,
                now,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bevy::prelude::*;

    use crate::prelude::*;

    use super::{handle_action_executed, sync_actions};

    fn test_runtime() -> (ActorRuntime, AttributeId) {
        let attributes = AttributeRegistry::builder()
            .attribute(AttributeBuilder::resource("Mana", 100.0).min(0.0))
            .attribute(AttributeBuilder::stat("Attack", 10.0).min(0.0))
            .build()
            .unwrap();
        let tags = TagRegistry::builder().tag("State.Ready").build().unwrap();
        let mana = attributes.id("Mana").unwrap();
        let attack = attributes.id("Attack").unwrap();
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
            .build()
            .unwrap();
        let buff = effects.id("buff").unwrap();
        let cast = AbilitySpec {
            template: AbilityTemplate::Cast,
            preparation: Duration::from_millis(20),
            execution: Duration::from_millis(20),
            recovery: Duration::from_millis(10),
        };
        let runtime = ActorBuilder::new("actor")
            .attributes(attributes)
            .tags(tags)
            .effects(effects)
            .event("ability.request")
            .event("ability.phase")
            .event("ability.finish")
            .event("actor.die")
            .event("actor.revive")
            .ability(AbilityBuilder::new("cast", cast))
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
            .archetype(ArchetypeBuilder::new("actor").grant_states(["actor.action.executing"]))
            .gameplay_ability(
                GameplayAbilityBuilder::new("cast")
                    .cost_at(CostTiming::Execute, mana, 20.0)
                    .cooldown_at(CooldownStartTiming::Execute, CooldownKind::Independent, 4)
                    .effect_binding(AbilityEffectBinding::new(
                        AbilityEffectTrigger::Execute,
                        buff,
                        AbilityEffectTarget::Caster,
                    )),
            )
            .build()
            .unwrap();
        (runtime, mana)
    }

    fn test_app() -> (App, ActorId, AttributeId) {
        let (runtime, mana) = test_runtime();
        let mut app = App::new();
        app.insert_resource(runtime)
            .insert_resource(RuntimeSettings {
                fixed_timestep: Duration::from_millis(10),
                ..Default::default()
            })
            .add_plugins((ActorRuntimePlugin, GameplayAbilityPlugin));
        let runtime = app.world().resource::<ActorRuntime>();
        let archetype = runtime.archetype_id("actor").unwrap();
        let attributes = AttributeSet::new(runtime.attribute_registry());
        let tags = TagSet::new(runtime.tag_registry());
        let actor = spawn_actor(app.world_mut(), archetype).unwrap();
        app.world_mut().entity_mut(actor).insert((attributes, tags));
        (app, actor, mana)
    }

    type ActorId = Entity;

    fn request(app: &mut App, actor: Entity) {
        let ability = app
            .world()
            .resource::<ActorRuntime>()
            .ability_id("cast")
            .unwrap();
        let order = ActorOrder {
            producer: 99,
            sequence: 1,
        };
        app.world_mut().write_message(GameplayAbilityRequest {
            actor,
            ability,
            order,
            target: None,
            expires_tick: None,
        });
    }

    fn drain_gameplay_events(world: &mut World) -> Vec<GameplayAbilityEvent> {
        world
            .resource_mut::<Messages<GameplayAbilityEvent>>()
            .drain()
            .collect()
    }

    fn drain_effect_requests(world: &mut World) -> Vec<EffectRequest> {
        world
            .resource_mut::<Messages<EffectRequest>>()
            .drain()
            .collect()
    }

    #[test]
    fn duplicate_action_executed_commits_costs_cooldown_and_effects_once() {
        let (mut app, actor, mana) = test_app();
        request(&mut app, actor);
        app.world_mut().run_schedule(FixedUpdate);
        let action = app
            .world()
            .get::<ActorInstance>(actor)
            .and_then(ActorInstance::action)
            .unwrap();
        let executed = ActionIntent {
            phase: AbilityPhase::Executing,
            ..action
        };
        let now = app.world().resource::<ActorEffects>().tick();
        drain_gameplay_events(app.world_mut());
        drain_effect_requests(app.world_mut());

        handle_action_executed(app.world_mut(), actor, now, executed, &[], 0);
        assert_eq!(
            app.world().get::<AttributeSet>(actor).unwrap().base(mana),
            80.0
        );
        let events = drain_gameplay_events(app.world_mut());
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event.kind, GameplayAbilityEventKind::Executed { .. }))
                .count(),
            1
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(
                    event.kind,
                    GameplayAbilityEventKind::CostCommitted { .. }
                ))
                .count(),
            1
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(
                    event.kind,
                    GameplayAbilityEventKind::EffectTriggered { .. }
                ))
                .count(),
            1
        );
        assert_eq!(drain_effect_requests(app.world_mut()).len(), 2);

        // Replaying the same notification is a no-op for resources, requests,
        // and observable success events.
        handle_action_executed(app.world_mut(), actor, now, executed, &[], 0);
        assert_eq!(
            app.world().get::<AttributeSet>(actor).unwrap().base(mana),
            80.0
        );
        assert!(drain_gameplay_events(app.world_mut()).is_empty());
        assert!(drain_effect_requests(app.world_mut()).is_empty());
        let state = app.world().get::<GameplayAbilityState>(actor).unwrap();
        assert_eq!(
            state
                .active_by_action(action.instance)
                .and_then(|active| active.executed_tick),
            Some(now)
        );
    }

    #[test]
    fn stale_action_notifications_do_not_reactivate_or_affect_current_instance() {
        let (mut app, actor, mana) = test_app();
        request(&mut app, actor);
        app.world_mut().run_schedule(FixedUpdate);
        let old = app
            .world()
            .get::<ActorInstance>(actor)
            .and_then(ActorInstance::action)
            .unwrap();
        app.world_mut().write_message(ActorMessage {
            target: actor,
            order: ActorOrder {
                producer: 99,
                sequence: 2,
            },
            event: ActorEvent::CancelAbility,
        });
        app.world_mut().run_schedule(FixedUpdate);
        assert!(
            app.world()
                .get::<ActorInstance>(actor)
                .unwrap()
                .action()
                .is_none()
        );
        assert!(
            app.world()
                .get::<GameplayAbilityState>(actor)
                .unwrap()
                .is_idle()
        );

        request(&mut app, actor);
        app.world_mut().run_schedule(FixedUpdate);
        let current = app
            .world()
            .get::<ActorInstance>(actor)
            .and_then(ActorInstance::action)
            .unwrap();
        assert_ne!(current.instance, old.instance);
        let now = app.world().resource::<ActorEffects>().tick();
        drain_gameplay_events(app.world_mut());
        drain_effect_requests(app.world_mut());

        let stale_executed = ActionIntent {
            phase: AbilityPhase::Executing,
            ..old
        };
        handle_action_executed(app.world_mut(), actor, now, stale_executed, &[], 0);
        assert_eq!(
            app.world().get::<AttributeSet>(actor).unwrap().get(mana),
            100.0
        );
        assert!(drain_gameplay_events(app.world_mut()).is_empty());
        assert!(drain_effect_requests(app.world_mut()).is_empty());
        let state = app.world().get::<GameplayAbilityState>(actor).unwrap();
        let active = state.active_by_action(current.instance).unwrap();
        assert_eq!(active.executed_tick, None);

        // A stale ActionStarted notification is ignored as well.
        let stale_started = ActionIntent {
            phase: AbilityPhase::Preparing,
            ..old
        };
        app.world_mut().resource_mut::<ActorEffects>().effects =
            vec![(actor, ActorEffect::ActionStarted(stale_started))];
        sync_actions(app.world_mut());
        let state = app.world().get::<GameplayAbilityState>(actor).unwrap();
        assert_eq!(state.active_count(), 1);
        assert!(state.active_by_action(current.instance).is_some());
        assert!(state.active_by_action(old.instance).is_none());
        assert_eq!(
            app.world().get::<AttributeSet>(actor).unwrap().get(mana),
            100.0
        );
        assert!(drain_gameplay_events(app.world_mut()).is_empty());
        assert!(drain_effect_requests(app.world_mut()).is_empty());
    }
}
