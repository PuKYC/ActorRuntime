//! Bevy plugin and deterministic runtime systems for gameplay abilities.

use std::collections::HashMap;

use smallvec::SmallVec;

use bevy::{
    ecs::{lifecycle::HookContext, message::Messages, world::DeferredWorld},
    prelude::*,
};

use crate::{
    AbilityTemplate, ActiveEffects, ActorEffect, ActorEffects, ActorEvent, ActorInstance,
    ActorMessage, ActorOrder, ActorProducer, ActorRuntime, ActorSet, AttributeId, AttributeSet,
    EffectCommand, EffectId, EffectInstanceId, EffectPlugin, EffectReceiptOutcome, EffectRequest,
    EffectSet, ExtensionIdAllocator, TagSet,
    dispatcher::lifecycle::{AbilityActivationGrant, AbilityActivationKind},
};

use super::{
    cooldown::{
        CooldownCommand, CooldownRecord, CooldownTarget, GameplayCooldownIndex,
        GameplayCooldownRequest,
    },
    definition::{
        AbilityCost, AbilityEffectBinding, AbilityEffectTarget, AbilityEffectTrigger,
        AbilityRequirements, CooldownKind, CooldownStartTiming, CostTiming,
        GameplayAbilityDefinition,
    },
    registry::{CooldownRule, GameplayAbilityRegistry, ResolvedCooldownKey},
    state::{
        AbilityFailureReason, AbilityInternalError, AbilityInterruptReason, ActiveAbilityRuntime,
        BoundEffectRuntime, GameplayAbilityEvent, GameplayAbilityEventKind,
        GameplayAbilityProducer, GameplayAbilityRequest, GameplayAbilityScratch,
        GameplayAbilityState, GameplayAbilityTargetRequest, GameplayActivityIndex,
        GameplayBindingIndex, IncomingRequest, PendingActivation, PendingCooldown,
        PendingEffectBinding, ReservedCost, TrackedBinding,
    },
    targeting::{
        AbilityTargeting, AbilityTargets, ResolvedTargets, resolve_targets, revalidate_targets,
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
        app.init_resource::<GameplayCooldownIndex>();
        app.init_resource::<GameplayActivityIndex>();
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
        app.add_message::<GameplayAbilityTargetRequest>();
        app.add_message::<GameplayCooldownRequest>();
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

fn cooldown_rule_for_effect(
    registry: &GameplayAbilityRegistry,
    effect_id: EffectId,
) -> Option<&CooldownRule> {
    registry.cooldown_rule_for_effect(effect_id)
}

fn cooldown_identity_for_effect(
    registry: &GameplayAbilityRegistry,
    effect_id: EffectId,
) -> Option<(ResolvedCooldownKey, CooldownKind)> {
    cooldown_rule_for_effect(registry, effect_id).map(|rule| (rule.key, rule.kind))
}

fn active_cooldown_entries(
    world: &World,
    actor: Entity,
    state: Option<&GameplayAbilityState>,
    runtime: &ActorRuntime,
    now: u64,
) -> SmallVec<[(ResolvedCooldownKey, CooldownKind, Option<EffectInstanceId>); 4]> {
    let registry = runtime.gameplay_ability_registry();
    let mut entries = SmallVec::new();
    if let Some(index) = world.get_resource::<GameplayCooldownIndex>() {
        if let Some(records) = index.actor_records(actor) {
            for &(key, record) in records {
                if record.expire_tick.is_some_and(|expire| expire <= now) {
                    continue;
                }
                entries.push((key, record.kind, Some(record.instance)));
            }
        }
    } else if let Some(effects) = world.get::<ActiveEffects>(actor) {
        for effect in effects.iter() {
            if effect.expire_tick.is_some_and(|expire| expire <= now) {
                continue;
            }
            if let Some((key, kind)) = cooldown_identity_for_effect(registry, effect.definition) {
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
) -> SmallVec<[(ResolvedCooldownKey, CooldownKind); 4]> {
    let mut keys: SmallVec<[(ResolvedCooldownKey, CooldownKind); 4]> =
        active_cooldown_entries(world, actor, state, runtime, now)
            .into_iter()
            .map(|(key, kind, _)| (key, kind))
            .collect();
    keys.sort_unstable();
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

fn compare_targets(left: &AbilityTargets, right: &AbilityTargets) -> std::cmp::Ordering {
    fn rank(targets: &AbilityTargets) -> u8 {
        match targets {
            AbilityTargets::None => 0,
            AbilityTargets::SelfTarget => 1,
            AbilityTargets::Entity(_) => 2,
            AbilityTargets::Entities(_) => 3,
            AbilityTargets::Position(_) => 4,
            AbilityTargets::Direction(_) => 5,
        }
    }
    match (left, right) {
        (AbilityTargets::Entity(left), AbilityTargets::Entity(right)) => {
            left.to_bits().cmp(&right.to_bits())
        }
        (AbilityTargets::Entities(left), AbilityTargets::Entities(right)) => left
            .iter()
            .map(|entity| entity.to_bits())
            .cmp(right.iter().map(|entity| entity.to_bits())),
        (AbilityTargets::Position(left), AbilityTargets::Position(right)) => left
            .iter()
            .map(|value| value.to_bits())
            .cmp(right.iter().map(|value| value.to_bits())),
        (AbilityTargets::Direction(left), AbilityTargets::Direction(right)) => left
            .iter()
            .map(|value| value.to_bits())
            .cmp(right.iter().map(|value| value.to_bits())),
        _ => rank(left).cmp(&rank(right)),
    }
}

fn compiled_targeting(runtime: &ActorRuntime, ability: crate::AbilityId) -> AbilityTargeting {
    runtime
        .gameplay_ability_registry()
        .targeting(ability)
        .cloned()
        .unwrap_or_else(|| {
            let policy = runtime
                .gameplay_ability(ability)
                .map(|definition| definition.target)
                .unwrap_or_default();
            AbilityTargeting {
                required: policy.required,
                allow_self: policy.allow_self,
                require_alive: policy.require_alive,
                max_targets: Some(1),
                ..AbilityTargeting::default()
            }
        })
}

enum ValidatedRequest {
    Control,
    Pending {
        targets: ResolvedTargets,
        costs: SmallVec<[ReservedCost; 4]>,
    },
}

fn validate_request(
    world: &World,
    request: &IncomingRequest,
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

    let targeting = runtime
        .gameplay_ability_registry()
        .targeting(request.ability)
        .cloned()
        .unwrap_or_else(|| compiled_targeting(runtime, request.ability));
    let targets = resolve_targets(world, runtime, request.actor, &targeting, &request.targets)?;
    validate_tags(world, request.actor, definition)?;
    validate_attributes(world, runtime, request.actor, &definition.requirements)?;
    validate_cooldowns(world, runtime, request, now)?;
    let costs = check_and_reserve_costs(world, request.actor, definition)?;

    Ok(ValidatedRequest::Pending { targets, costs })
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
    request: &IncomingRequest,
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
    let excluded: &[EffectInstanceId] = state
        .and_then(|state| state.active_by_action(action))
        .map_or(&[], |active| active.cooldown_instances.as_slice());
    let mut active: SmallVec<[(ResolvedCooldownKey, CooldownKind); 4]> =
        active_cooldown_entries(world, actor, state, runtime, now)
            .into_iter()
            .filter(|(_, _, instance)| {
                instance.is_none_or(|instance| !excluded.contains(&instance))
            })
            .map(|(key, kind, _)| (key, kind))
            .collect();
    active.sort_unstable();
    active.dedup();
    check_active_cooldowns(runtime, ability, &active)
}

fn aggregate_costs<'a>(
    costs: impl Iterator<Item = &'a AbilityCost>,
    timing: Option<CostTiming>,
) -> SmallVec<[(AttributeId, f32); 4]> {
    let mut totals: SmallVec<[(AttributeId, f32); 4]> = SmallVec::new();
    for cost in costs {
        if timing.is_some_and(|expected| cost.timing != expected) {
            continue;
        }
        if let Some((_, total)) = totals
            .iter_mut()
            .find(|(attribute, _)| *attribute == cost.attribute)
        {
            *total += cost.amount;
        } else {
            totals.push((cost.attribute, cost.amount));
        }
    }
    totals.sort_unstable_by_key(|(attribute, _)| *attribute);
    totals
}

fn check_and_reserve_costs(
    world: &World,
    actor: Entity,
    definition: &GameplayAbilityDefinition,
) -> Result<SmallVec<[ReservedCost; 4]>, AbilityFailureReason> {
    let attributes = world.get::<AttributeSet>(actor);
    let state = world.get::<GameplayAbilityState>(actor);
    let totals = aggregate_costs(
        definition
            .costs
            .iter()
            .filter(|cost| cost.timing != CostTiming::Periodic),
        None,
    );
    for &(attribute, total) in &totals {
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
    let (
        mut request_cursor,
        mut target_request_cursor,
        mut cooldown_request_cursor,
        mut requests,
        mut cooldown_requests,
        mut spent_actors,
    ) = {
        let mut scratch = world.resource_mut::<GameplayAbilityScratch>();
        (
            std::mem::take(&mut scratch.request_cursor),
            std::mem::take(&mut scratch.target_request_cursor),
            std::mem::take(&mut scratch.cooldown_request_cursor),
            std::mem::take(&mut scratch.requests),
            std::mem::take(&mut scratch.cooldown_requests),
            std::mem::take(&mut scratch.spent_actors),
        )
    };
    requests.clear();
    cooldown_requests.clear();
    if let Some(messages) = world.get_resource::<Messages<GameplayAbilityRequest>>() {
        for request in request_cursor.read(messages) {
            requests.push(IncomingRequest {
                actor: request.actor,
                ability: request.ability,
                order: request.order,
                targets: ResolvedTargets::from_legacy(request.target),
                expires_tick: request.expires_tick,
            });
        }
    }
    if let Some(messages) = world.get_resource::<Messages<GameplayAbilityTargetRequest>>() {
        for request in target_request_cursor.read(messages) {
            requests.push(IncomingRequest {
                actor: request.actor,
                ability: request.ability,
                order: request.order,
                targets: request.targets.clone(),
                expires_tick: request.expires_tick,
            });
        }
    }
    if let Some(messages) = world.get_resource::<Messages<GameplayCooldownRequest>>() {
        cooldown_requests.extend(cooldown_request_cursor.read(messages).cloned());
    }
    {
        let mut scratch = world.resource_mut::<GameplayAbilityScratch>();
        scratch.request_cursor = request_cursor;
        scratch.target_request_cursor = target_request_cursor;
        scratch.cooldown_request_cursor = cooldown_request_cursor;
        scratch.pending_bindings.clear();
        scratch.pending_cooldowns.clear();
    }

    cooldown_requests.sort_unstable_by(|left, right| {
        (left.actor.to_bits(), left.order, left.command).cmp(&(
            right.actor.to_bits(),
            right.order,
            right.command,
        ))
    });
    for request in cooldown_requests.drain(..) {
        apply_cooldown_command(world, &request, now);
    }

    spent_actors.clear();
    spent_actors.extend(
        world
            .resource::<GameplayActivityIndex>()
            .spent
            .iter()
            .copied(),
    );
    for entity in spent_actors.drain(..) {
        if let Some(mut state) = world.get_mut::<GameplayAbilityState>(entity) {
            state.clear_spent_this_tick();
        }
    }
    world.resource_mut::<GameplayActivityIndex>().spent.clear();

    process_periodic(world, now);

    requests.sort_unstable_by(|a, b| {
        (a.actor.to_bits(), a.order, a.ability.index())
            .cmp(&(b.actor.to_bits(), b.order, b.ability.index()))
            .then_with(|| compare_targets(&a.targets, &b.targets))
            .then_with(|| a.expires_tick.cmp(&b.expires_tick))
    });
    let mut index = 0;
    while index < requests.len() {
        let key = (requests[index].actor, requests[index].order);
        let mut end = index + 1;
        while end < requests.len() && (requests[end].actor, requests[end].order) == key {
            end += 1;
        }
        if end - index > 1 {
            // A duplicate order rejects the whole group, independent of input,
            // ability, target, or thread completion order.
            for request in &requests[index..end] {
                emit_event(
                    world,
                    request.actor,
                    request.ability,
                    Some(request.order),
                    GameplayAbilityEventKind::Rejected(AbilityFailureReason::DuplicateOrder),
                );
            }
            index = end;
            continue;
        }
        let request = requests[index].clone();
        index = end;
        match validate_request(world, &request, now) {
            Err(reason) => emit_event(
                world,
                request.actor,
                request.ability,
                Some(request.order),
                GameplayAbilityEventKind::Rejected(reason),
            ),
            Ok(ValidatedRequest::Control) => {
                let action = world
                    .get::<ActorInstance>(request.actor)
                    .and_then(ActorInstance::action)
                    .map(|action| action.instance);
                let Some(action) = action else {
                    continue;
                };
                grant_activation(
                    world,
                    request.actor,
                    AbilityActivationGrant {
                        order: request.order,
                        ability: request.ability,
                        kind: AbilityActivationKind::Control { action },
                        tick: now,
                    },
                );
                let _ = world.write_message(ActorMessage {
                    target: request.actor,
                    order: request.order,
                    event: ActorEvent::RequestAbility(request.ability),
                });
            }
            Ok(ValidatedRequest::Pending { targets, costs }) => {
                if world.get::<GameplayAbilityState>(request.actor).is_none() {
                    world
                        .entity_mut(request.actor)
                        .insert(GameplayAbilityState::default());
                }
                if let Some(mut state) = world.get_mut::<GameplayAbilityState>(request.actor) {
                    state.pending.push(PendingActivation {
                        ability: request.ability,
                        targets,
                        order: request.order,
                        costs,
                    });
                }
                refresh_activity(world, request.actor);
                grant_activation(
                    world,
                    request.actor,
                    AbilityActivationGrant {
                        order: request.order,
                        ability: request.ability,
                        kind: AbilityActivationKind::Start,
                        tick: now,
                    },
                );
                let _ = world.write_message(ActorMessage {
                    target: request.actor,
                    order: request.order,
                    event: ActorEvent::RequestAbility(request.ability),
                });
            }
        }
    }
    let mut scratch = world.resource_mut::<GameplayAbilityScratch>();
    scratch.requests = requests;
    scratch.cooldown_requests = cooldown_requests;
    scratch.spent_actors = spent_actors;
}

fn grant_activation(world: &mut World, actor: Entity, grant: AbilityActivationGrant) {
    if let Some(mut instance) = world.get_mut::<ActorInstance>(actor) {
        instance.grant_ability_activation(grant);
    }
}

pub(crate) fn check_availability(
    world: &World,
    actor: Entity,
    ability: crate::AbilityId,
    targets: &AbilityTargets,
) -> Result<(), AbilityFailureReason> {
    let request = IncomingRequest {
        actor,
        ability,
        order: ActorOrder {
            producer: 0,
            sequence: 0,
        },
        targets: targets.clone(),
        expires_tick: None,
    };
    validate_request(world, &request, current_tick(world)).map(|_| ())
}

fn matching_cooldowns(
    world: &World,
    actor: Entity,
    target: CooldownTarget,
) -> SmallVec<[(ResolvedCooldownKey, CooldownRecord); 2]> {
    let Some(index) = world.get_resource::<GameplayCooldownIndex>() else {
        return SmallVec::new();
    };
    let mut matches = SmallVec::new();
    match target {
        CooldownTarget::Ability(ability) => {
            let key = ResolvedCooldownKey::Ability(ability);
            if let Some(record) = index.get(actor, key) {
                matches.push((key, *record));
            }
        }
        CooldownTarget::Shared(tag) => {
            let key = ResolvedCooldownKey::Shared(tag);
            if let Some(record) = index.get(actor, key) {
                matches.push((key, *record));
            }
        }
        CooldownTarget::Global => {
            let key = ResolvedCooldownKey::Global;
            if let Some(record) = index.get(actor, key) {
                matches.push((key, *record));
            }
        }
        CooldownTarget::Category(tag) => {
            let key = ResolvedCooldownKey::Category(tag);
            if let Some(record) = index.get(actor, key) {
                matches.push((key, *record));
            }
        }
    }
    matches
}

fn emit_cooldown_changed(
    world: &mut World,
    actor: Entity,
    record: &CooldownRecord,
    remaining_ticks: u64,
    order: ActorOrder,
) {
    emit_event(
        world,
        actor,
        record.ability,
        Some(order),
        GameplayAbilityEventKind::CooldownChanged {
            kind: record.kind,
            remaining_ticks,
        },
    );
}

fn remove_cooldown_record(
    world: &mut World,
    actor: Entity,
    key: ResolvedCooldownKey,
    request: &GameplayCooldownRequest,
) {
    let Some(record) = world
        .resource_mut::<GameplayCooldownIndex>()
        .remove_key(actor, key)
    else {
        return;
    };
    let order = next_order(world);
    let _ = world.write_message(EffectRequest {
        target: actor,
        order,
        command: EffectCommand::Remove {
            instance: record.instance,
        },
    });
    emit_cooldown_changed(world, actor, &record, 0, request.order);
}

fn apply_cooldown_command(world: &mut World, request: &GameplayCooldownRequest, now: u64) {
    let actor = request.actor;
    let actor_exists = world.get_entity(actor).is_ok();
    if !actor_exists {
        return;
    }
    match request.command {
        CooldownCommand::Reset { target } => {
            for (key, _) in matching_cooldowns(world, actor, target) {
                remove_cooldown_record(world, actor, key, request);
            }
        }
        CooldownCommand::SetRemaining { target, ticks } => {
            for (key, record) in matching_cooldowns(world, actor, target) {
                if ticks == 0 {
                    remove_cooldown_record(world, actor, key, request);
                    continue;
                }
                let expire = now.saturating_add(ticks);
                if crate::effects::retime_effect_expiry(world, actor, record.instance, Some(expire))
                {
                    world.resource_mut::<GameplayCooldownIndex>().update_expiry(
                        actor,
                        key,
                        Some(expire),
                    );
                    emit_cooldown_changed(world, actor, &record, ticks, request.order);
                } else {
                    world
                        .resource_mut::<GameplayCooldownIndex>()
                        .remove_key(actor, key);
                }
            }
        }
        CooldownCommand::AdjustRemaining { target, delta } => {
            for (key, record) in matching_cooldowns(world, actor, target) {
                let current = record
                    .expire_tick
                    .map_or(0, |expire| expire.saturating_sub(now))
                    .min(i64::MAX as u64) as i64;
                let next = current.saturating_add(delta).max(0) as u64;
                if next == 0 {
                    remove_cooldown_record(world, actor, key, request);
                    continue;
                }
                let expire = now.saturating_add(next);
                if crate::effects::retime_effect_expiry(world, actor, record.instance, Some(expire))
                {
                    world.resource_mut::<GameplayCooldownIndex>().update_expiry(
                        actor,
                        key,
                        Some(expire),
                    );
                    emit_cooldown_changed(world, actor, &record, next, request.order);
                } else {
                    world
                        .resource_mut::<GameplayCooldownIndex>()
                        .remove_key(actor, key);
                }
            }
        }
    }
}

fn refresh_activity(world: &mut World, actor: Entity) {
    let (active, pending) = match world.get::<GameplayAbilityState>(actor) {
        Some(state) => (!state.active.is_empty(), !state.pending.is_empty()),
        None => (false, false),
    };
    world
        .resource_mut::<GameplayActivityIndex>()
        .refresh_actor(actor, active, pending);
}

fn set_periodic_next(
    world: &mut World,
    actor: Entity,
    action: crate::ActionInstanceId,
    ability: crate::AbilityId,
    due_tick: u64,
    interval: u64,
) {
    if let Some(mut state) = world.get_mut::<GameplayAbilityState>(actor)
        && let Some(active) = state
            .active
            .iter_mut()
            .find(|active| active.action == action)
    {
        active.periodic_next_tick = Some(due_tick);
    }
    world
        .resource_mut::<GameplayActivityIndex>()
        .schedule_periodic(actor, action, ability, due_tick, interval);
}

fn process_periodic(world: &mut World, now: u64) {
    loop {
        let next = world
            .resource_mut::<GameplayActivityIndex>()
            .pop_next_due(now);
        let Some(job) = next else {
            break;
        };
        let actor = job.actor;
        let action = job.action;
        let ability = job.ability;
        let interval = job.interval;
        let current = world
            .get::<GameplayAbilityState>(actor)
            .and_then(|state| state.active_by_action(action))
            .is_some_and(|active| {
                active.ability == ability && active.periodic_next_tick == Some(job.due_tick)
            });
        if !current {
            continue;
        }
        if revalidate_and_update_active_targets(world, actor, action, ability).is_err() {
            interrupt_active(
                world,
                actor,
                action,
                AbilityInterruptReason::TargetLost,
                now,
            );
            continue;
        }
        let Some((periodic_costs, totals)) = world
            .get_resource::<ActorRuntime>()
            .and_then(|runtime| runtime.gameplay_ability(ability))
            .map(|definition| {
                let mut periodic_costs: SmallVec<[(AttributeId, f32); 4]> = SmallVec::new();
                let mut totals: SmallVec<[(AttributeId, f32); 4]> = SmallVec::new();
                for cost in definition
                    .costs
                    .iter()
                    .filter(|cost| cost.timing == CostTiming::Periodic)
                {
                    periodic_costs.push((cost.attribute, cost.amount));
                    if let Some((_, total)) = totals
                        .iter_mut()
                        .find(|(attribute, _)| *attribute == cost.attribute)
                    {
                        *total += cost.amount;
                    } else {
                        totals.push((cost.attribute, cost.amount));
                    }
                }
                totals.sort_unstable_by_key(|(attribute, _)| *attribute);
                (periodic_costs, totals)
            })
        else {
            continue;
        };
        let mut failure = None;
        for &(attribute, total) in &totals {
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
            let failed = match world.get_mut::<AttributeSet>(actor) {
                Some(mut attributes) => match attributes.try_consume_batch(&totals) {
                    Ok(()) => None,
                    Err(crate::AttributeError::InsufficientResource(attribute)) => Some(attribute),
                    Err(_) => totals.first().map(|(attribute, _)| *attribute),
                },
                None => totals.first().map(|(attribute, _)| *attribute),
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
                for &(attribute, total) in &totals {
                    state.record_spent_this_tick(attribute, total);
                }
            }
            world
                .resource_mut::<GameplayActivityIndex>()
                .mark_spent(actor);
            emit_committed(world, actor, ability, action, &periodic_costs);
        }
        set_periodic_next(
            world,
            actor,
            action,
            ability,
            now.saturating_add(interval),
            interval,
        );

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

/// Component discard hook for `GameplayAbilityState`: releases tracked
/// ownership bindings and per-actor auxiliary indexes immediately on component
/// removal or entity despawn, replacing a per-tick full binding scan.
pub(crate) fn gameplay_state_discarded(mut world: DeferredWorld<'_>, context: HookContext) {
    let actor = context.entity;
    let bindings = world
        .get_resource_mut::<GameplayBindingIndex>()
        .map(|mut index| index.remove_actor(actor))
        .unwrap_or_default();
    for binding in bindings {
        if let Some(instance) = binding.instance {
            if world.get_entity(binding.target).is_ok() {
                let order = world
                    .get_resource_mut::<GameplayAbilityProducer>()
                    .and_then(|mut producer| producer.0.as_mut().map(ActorProducer::next_order))
                    .unwrap_or(ActorOrder {
                        producer: 0,
                        sequence: 0,
                    });
                let _ = world.write_message(EffectRequest {
                    target: binding.target,
                    order,
                    command: EffectCommand::Remove { instance },
                });
            }
        } else if let Some(mut scratch) = world.get_resource_mut::<GameplayAbilityScratch>()
            && let Some(pending) = scratch
                .pending_bindings
                .get_mut(&(binding.target.to_bits(), binding.order))
                .filter(|pending| {
                    pending.actor == binding.actor
                        && pending.action == binding.action
                        && pending.binding_id == binding.binding_id
                        && pending.effect == binding.effect
                        && pending.target == binding.target
                })
        {
            pending.remove_when_applied = true;
        }
    }
    if let Some(mut index) = world.get_resource_mut::<GameplayCooldownIndex>() {
        index.remove_actor(actor);
    }
    if let Some(mut index) = world.get_resource_mut::<GameplayActivityIndex>() {
        index.remove_actor_aux(actor);
    }
}

fn reconcile_active_actions(world: &mut World, now: u64) {
    let (mut actors, mut active_buffer) = {
        let mut scratch = world.resource_mut::<GameplayAbilityScratch>();
        (
            std::mem::take(&mut scratch.reconcile_actors),
            std::mem::take(&mut scratch.reconcile_actions),
        )
    };
    actors.clear();
    actors.extend(
        world
            .resource::<GameplayActivityIndex>()
            .active
            .values()
            .copied(),
    );
    actors.sort_unstable_by_key(|actor| actor.to_bits());
    for actor in actors.drain(..) {
        active_buffer.clear();
        if let Some(state) = world.get::<GameplayAbilityState>(actor) {
            active_buffer.extend(
                state
                    .active
                    .iter()
                    .map(|active| (active.action, active.ability)),
            );
        }
        for &(action, ability) in &active_buffer {
            let reason = if world.get_entity(actor).is_err() {
                Some(AbilityInterruptReason::Despawned)
            } else {
                match world.get::<ActorInstance>(actor) {
                    None => Some(AbilityInterruptReason::StateLost),
                    Some(instance) => {
                        let dead = world
                            .get_resource::<ActorRuntime>()
                            .is_some_and(|runtime| instance.is_dead(runtime));
                        if dead {
                            Some(AbilityInterruptReason::Death)
                        } else if instance.is_runtime_isolated() {
                            Some(AbilityInterruptReason::Isolation)
                        } else if instance.fault().is_some()
                            || instance.action().map(|intent| intent.instance) != Some(action)
                        {
                            Some(AbilityInterruptReason::StateLost)
                        } else {
                            None
                        }
                    }
                }
            };
            if let Some(reason) = reason {
                finalize_interrupted_active(world, actor, action, ability, reason, now);
            }
        }
    }
    let mut scratch = world.resource_mut::<GameplayAbilityScratch>();
    scratch.reconcile_actors = actors;
    scratch.reconcile_actions = active_buffer;
}

fn action_instance_owns_slot(
    world: &World,
    actor: Entity,
    action: crate::ActionInstanceId,
    stops: &HashMap<(u64, u64), usize>,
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
    stops
        .get(&(actor.to_bits(), action.0))
        .is_some_and(|&stop_index| stop_index > index)
}

fn action_instance_is_current(
    world: &World,
    actor: Entity,
    action: crate::ActionInstanceId,
    stops: &HashMap<(u64, u64), usize>,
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
    action_instance_owns_slot(world, actor, action, stops, index)
}

fn active_resolved_targets(
    world: &World,
    actor: Entity,
    action: crate::ActionInstanceId,
) -> Option<ResolvedTargets> {
    let active = world
        .get::<GameplayAbilityState>(actor)?
        .active_by_action(action)?;
    Some(ResolvedTargets {
        entities: active.targets.clone(),
        position: active.position,
        direction: active.direction,
    })
}

fn write_active_targets(
    world: &mut World,
    actor: Entity,
    action: crate::ActionInstanceId,
    updated: ResolvedTargets,
) {
    let (target, targets, position, direction) = updated.into_active_fields();
    if let Some(mut state) = world.get_mut::<GameplayAbilityState>(actor)
        && let Some(active) = state
            .active
            .iter_mut()
            .find(|active| active.action == action)
    {
        active.target = target;
        active.targets = targets;
        active.position = position;
        active.direction = direction;
    }
}

fn revalidate_and_update_active_targets(
    world: &mut World,
    actor: Entity,
    action: crate::ActionInstanceId,
    ability: crate::AbilityId,
) -> Result<(), AbilityFailureReason> {
    let Some(previous) = active_resolved_targets(world, actor, action) else {
        return Ok(());
    };
    let result = {
        let Some(runtime) = world.get_resource::<ActorRuntime>() else {
            return Ok(());
        };
        let targeting = compiled_targeting(runtime, ability);
        revalidate_targets(world, runtime, actor, &targeting, &previous)
    };
    match result {
        Ok(updated) => {
            if updated != previous {
                write_active_targets(world, actor, action, updated);
            }
            Ok(())
        }
        Err(reason) => Err(reason),
    }
}

fn handle_action_executed(
    world: &mut World,
    actor: Entity,
    now: u64,
    intent: crate::ActionIntent,
    stops: &HashMap<(u64, u64), usize>,
    index: usize,
) {
    let action = intent.instance;
    // 1. Find the active runtime for this action instance. Missing instances
    // are stale notifications or were already interrupted.
    let ability = match world
        .get::<GameplayAbilityState>(actor)
        .and_then(|state| state.active_by_action(action))
    {
        Some(active) => {
            if active.executed_tick.is_some() {
                return;
            }
            active.ability
        }
        None => return,
    };

    // 2. Validate that the action instance is still live.
    if !action_instance_is_current(world, actor, action, stops, index) {
        return;
    }

    // 3. Revalidate targets before committing Execute costs.
    if let Some(runtime) = world.get_resource::<ActorRuntime>()
        && runtime.gameplay_ability(ability).is_none()
    {
        interrupt_active(
            world,
            actor,
            action,
            AbilityInterruptReason::InternalError,
            now,
        );
        return;
    }
    if revalidate_and_update_active_targets(world, actor, action, ability).is_err() {
        interrupt_active(
            world,
            actor,
            action,
            AbilityInterruptReason::TargetLost,
            now,
        );
        return;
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
    if let Some(interval) = interval {
        set_periodic_next(
            world,
            actor,
            action,
            ability,
            now.saturating_add(interval),
            interval,
        );
    }
}

fn sync_actions(world: &mut World) {
    let Some((now, effects)) = world
        .get_resource_mut::<ActorEffects>()
        .map(|mut output| (output.tick(), std::mem::take(&mut output.effects)))
    else {
        return;
    };
    let (mut stops, mut last_starts) = {
        let mut scratch = world.resource_mut::<GameplayAbilityScratch>();
        (
            std::mem::take(&mut scratch.lifecycle_stops),
            std::mem::take(&mut scratch.lifecycle_last_starts),
        )
    };
    stops.clear();
    last_starts.clear();

    // Pre-index lifecycle boundaries once per batch so ActionStarted /
    // ActionExecuted / ActionStopped handling is linear instead of rescanning
    // the remaining event slice for every notification.
    for (index, (actor, effect)) in effects.iter().copied().enumerate() {
        match effect {
            ActorEffect::ActionStopped(intent) => {
                stops.insert((actor.to_bits(), intent.instance.0), index);
            }
            ActorEffect::ActionStarted(_) => {
                last_starts.insert(actor.to_bits(), index);
            }
            _ => {}
        }
    }
    for (index, (actor, effect)) in effects.iter().copied().enumerate() {
        match effect {
            ActorEffect::ActionStarted(intent) => {
                // Ignore duplicate notifications for an instance that already
                // started and stale notifications for an instance that no
                // longer owns the actor's action slot.
                if world
                    .get::<GameplayAbilityState>(actor)
                    .is_some_and(|state| state.active_by_action(intent.instance).is_some())
                    || !action_instance_owns_slot(world, actor, intent.instance, &stops, index)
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
                let (target, targets, position, direction) = pending.targets.into_active_fields();
                let active = ActiveAbilityRuntime {
                    action: intent.instance,
                    ability: pending.ability,
                    target,
                    targets,
                    position,
                    direction,
                    phase: intent.phase,
                    started_tick: now,
                    executed_tick: None,
                    costs: pending.costs,
                    periodic_next_tick: None,
                    bound_effects: SmallVec::new(),
                    bound_ids: SmallVec::new(),
                    started_cooldown_rules: SmallVec::new(),
                    cooldown_instances: SmallVec::new(),
                };
                if let Some(mut state) = world.get_mut::<GameplayAbilityState>(actor) {
                    state.active.push(active);
                }
                refresh_activity(world, actor);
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
                handle_action_executed(world, actor, now, intent, &stops, index);
            }
            ActorEffect::ActionStopped(intent) => {
                let Some(ability) = world
                    .get::<GameplayAbilityState>(actor)
                    .and_then(|state| state.active_by_action(intent.instance))
                    .map(|active| active.ability)
                else {
                    continue;
                };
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
                let replaced = !dead
                    && last_starts
                        .get(&actor.to_bits())
                        .is_some_and(|&last_start| last_start > index);
                let normal_finish = {
                    let template = world
                        .get_resource::<ActorRuntime>()
                        .and_then(|runtime| runtime.ability_spec(ability))
                        .map(|spec| spec.template);
                    intent.phase == crate::AbilityPhase::Recovering
                        || template == Some(AbilityTemplate::Instant)
                };
                let permission_revoked = !dead
                    && world.get::<ActorInstance>(actor).is_some_and(|instance| {
                        world
                            .get_resource::<ActorRuntime>()
                            .and_then(|runtime| runtime.ability_requires(ability))
                            .is_some_and(|required| {
                                required
                                    .iter()
                                    .any(|&capability| !instance.has_capability(capability))
                            })
                    });
                let fallback_reason = if dead {
                    Some(AbilityInterruptReason::Death)
                } else if replaced {
                    Some(AbilityInterruptReason::Replaced)
                } else if permission_revoked {
                    Some(AbilityInterruptReason::PermissionRevoked)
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
                world
                    .resource_mut::<GameplayActivityIndex>()
                    .remove_periodic_action(actor, intent.instance);
                refresh_activity(world, actor);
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
    world.resource_mut::<ActorEffects>().effects = effects;
    {
        let mut scratch = world.resource_mut::<GameplayAbilityScratch>();
        scratch.lifecycle_stops = stops;
        scratch.lifecycle_last_starts = last_starts;
    }

    reconcile_active_actions(world, now);

    // Any activation that never produced ActionStarted was rejected by the
    // state machine (or suppressed by a duplicate order). Release it without
    // charging resources and report a structured failure.
    let mut pending_actors = {
        let mut scratch = world.resource_mut::<GameplayAbilityScratch>();
        std::mem::take(&mut scratch.pending_actors)
    };
    pending_actors.clear();
    pending_actors.extend(
        world
            .resource::<GameplayActivityIndex>()
            .pending
            .values()
            .copied(),
    );
    pending_actors.sort_unstable_by_key(|actor| actor.to_bits());
    for actor in pending_actors.drain(..) {
        let pending = world
            .get_mut::<GameplayAbilityState>(actor)
            .map(|mut state| std::mem::take(&mut state.pending))
            .unwrap_or_default();
        refresh_activity(world, actor);
        for pending in pending {
            let denied = world
                .get_mut::<ActorInstance>(actor)
                .is_some_and(|mut instance| {
                    instance.take_ability_denial(pending.order, pending.ability, now)
                });
            let reason = if denied {
                AbilityFailureReason::DuplicateOrder
            } else {
                AbilityFailureReason::StateNotAllowed
            };
            emit_event(
                world,
                actor,
                pending.ability,
                Some(pending.order),
                GameplayAbilityEventKind::Rejected(reason),
            );
        }
    }
    world
        .resource_mut::<GameplayAbilityScratch>()
        .pending_actors = pending_actors;
}

fn pending_costs_for(
    world: &World,
    actor: Entity,
    action: crate::ActionInstanceId,
    timing: CostTiming,
) -> SmallVec<[(AttributeId, f32); 4]> {
    let Some(state) = world.get::<GameplayAbilityState>(actor) else {
        return SmallVec::new();
    };
    let Some(active) = state.active_by_action(action) else {
        return SmallVec::new();
    };
    active
        .costs
        .iter()
        .filter(|cost| !cost.committed && !cost.released && cost.timing == timing)
        .map(|cost| (cost.attribute, cost.amount))
        .collect()
}

fn aggregate_cost_totals(costs: &[(AttributeId, f32)]) -> SmallVec<[(AttributeId, f32); 4]> {
    let mut totals: SmallVec<[(AttributeId, f32); 4]> = SmallVec::new();
    for &(attribute, amount) in costs {
        if let Some((_, total)) = totals
            .iter_mut()
            .find(|(existing, _)| *existing == attribute)
        {
            *total += amount;
        } else {
            totals.push((attribute, amount));
        }
    }
    totals.sort_unstable_by_key(|(attribute, _)| *attribute);
    totals
}

fn validate_cost_totals(
    world: &World,
    actor: Entity,
    totals: &[(AttributeId, f32)],
) -> Result<(), AttributeId> {
    for &(attribute, _) in totals {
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
) -> Result<SmallVec<[(AttributeId, f32); 4]>, AttributeId> {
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
) -> Result<SmallVec<[(AttributeId, f32); 4]>, AttributeId> {
    let costs = validate_costs(world, actor, action, timing)?;
    if costs.is_empty() {
        return Ok(SmallVec::new());
    }
    let totals = aggregate_cost_totals(&costs);
    let failed = match world.get_mut::<AttributeSet>(actor) {
        Some(mut attributes) => match attributes.try_consume_batch(&totals) {
            Ok(()) => None,
            Err(crate::AttributeError::InsufficientResource(attribute)) => Some(attribute),
            Err(_) => totals.first().map(|(attribute, _)| *attribute),
        },
        None => totals.first().map(|(attribute, _)| *attribute),
    };
    if let Some(attribute) = failed {
        return Err(attribute);
    }
    if let Some(mut state) = world.get_mut::<GameplayAbilityState>(actor) {
        for &(attribute, total) in &totals {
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
    world
        .resource_mut::<GameplayActivityIndex>()
        .mark_spent(actor);
    Ok(costs)
}

type CooldownStartRule = (
    usize,
    ResolvedCooldownKey,
    CooldownKind,
    u64,
    Option<EffectId>,
);

fn start_cooldowns(
    world: &mut World,
    actor: Entity,
    action: crate::ActionInstanceId,
    ability: crate::AbilityId,
    timing: CooldownStartTiming,
    now: u64,
) -> bool {
    let rules: SmallVec<[CooldownStartRule; 2]> = world
        .get_resource::<ActorRuntime>()
        .map(|runtime| {
            let registry = runtime.gameplay_ability_registry();
            registry
                .cooldown_rule_indices(ability)
                .iter()
                .filter_map(|&index| {
                    let rule = registry.cooldown_rule(index)?;
                    (rule.start_timing == timing).then_some((
                        index,
                        rule.key,
                        rule.kind,
                        rule.ticks,
                        registry.cooldown_effect(index),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    for (rule_index, key, kind, ticks, effect) in rules {
        let already_started = world
            .get::<GameplayAbilityState>(actor)
            .and_then(|state| state.active_by_action(action))
            .is_some_and(|active| active.started_cooldown_rules.contains(&rule_index));
        if already_started {
            continue;
        }
        let Some(effect) = effect else {
            emit_event(
                world,
                actor,
                ability,
                None,
                GameplayAbilityEventKind::InternalError {
                    action,
                    error: AbilityInternalError::CooldownEffectMissing { kind },
                },
            );
            return false;
        };
        let existing = world
            .get_resource::<GameplayCooldownIndex>()
            .and_then(|index| index.get(actor, key))
            .filter(|record| record.expire_tick.is_none_or(|expire| expire > now))
            .map(|record| record.instance);
        if let Some(mut state) = world.get_mut::<GameplayAbilityState>(actor)
            && let Some(active) = state
                .active
                .iter_mut()
                .find(|active| active.action == action)
            && !active.started_cooldown_rules.contains(&rule_index)
        {
            active.started_cooldown_rules.push(rule_index);
        }
        if let Some(instance) = existing {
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
                    kind,
                    ticks,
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
    let bindings: SmallVec<[AbilityEffectBinding; 4]> = world
        .get_resource::<ActorRuntime>()
        .and_then(|runtime| runtime.gameplay_ability(ability))
        .map(|definition| {
            let mut bindings: SmallVec<[AbilityEffectBinding; 4]> = definition
                .effects
                .iter()
                .copied()
                .filter(|binding| binding.trigger == trigger)
                .collect();
            if trigger == AbilityEffectTrigger::Periodic
                && let Some(periodic) = &definition.periodic
            {
                bindings.extend(periodic.effects.iter().copied());
            }
            bindings
        })
        .unwrap_or_default();
    if bindings.is_empty() {
        return;
    }
    let needs_targets = bindings
        .iter()
        .any(|binding| binding.target == AbilityEffectTarget::Target);
    let targets: SmallVec<[Entity; 4]> = if needs_targets {
        world
            .get::<GameplayAbilityState>(actor)
            .and_then(|state| state.active_by_action(action))
            .map(|active| active.targets.iter().copied().collect())
            .unwrap_or_default()
    } else {
        SmallVec::new()
    };
    for binding in bindings {
        match binding.target {
            AbilityEffectTarget::Caster => {
                apply_binding_to_target(world, actor, action, ability, actor, binding, now);
            }
            AbilityEffectTarget::Target => {
                for target in &targets {
                    apply_binding_to_target(world, actor, action, ability, *target, binding, now);
                }
            }
        }
    }
}

fn apply_binding_to_target(
    world: &mut World,
    actor: Entity,
    action: crate::ActionInstanceId,
    ability: crate::AbilityId,
    target: Entity,
    binding: AbilityEffectBinding,
    _now: u64,
) {
    let order = next_order(world);
    let instant_effect = world
        .get_resource::<ActorRuntime>()
        .and_then(|runtime| runtime.effect_registry().get(binding.effect))
        .is_some_and(|definition| matches!(definition.duration, crate::DurationPolicy::Instant));
    if !binding.remove_on_end || instant_effect {
        // No owned instance needs tracking; the effect lifecycle belongs to
        // the effect system itself. Instant effects never produce an instance
        // either, so skip transient binding bookkeeping for them.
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
        return;
    }
    let binding_id = {
        let Some(mut state) = world.get_mut::<GameplayAbilityState>(actor) else {
            return;
        };
        let Some(active_index) = state
            .active
            .iter()
            .position(|active| active.action == action)
        else {
            return;
        };
        let binding_id = state.allocate_binding_id();
        state.active[active_index].push_binding(
            binding_id,
            BoundEffectRuntime {
                effect: binding.effect,
                target,
                trigger: binding.trigger,
                remove_on_end: true,
                applied: false,
                instance: None,
            },
        );
        binding_id
    };
    {
        let mut scratch = world.resource_mut::<GameplayAbilityScratch>();
        scratch.pending_bindings.insert(
            (target.to_bits(), order),
            PendingEffectBinding {
                actor,
                action,
                target,
                effect: binding.effect,
                binding_id,
                remove_when_applied: false,
            },
        );
    }
    world
        .resource_mut::<GameplayBindingIndex>()
        .track(TrackedBinding {
            actor,
            action,
            binding_id,
            target,
            effect: binding.effect,
            order,
            instance: None,
        });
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
    let active: SmallVec<[(u64, BoundEffectRuntime); 4]> = world
        .get::<GameplayAbilityState>(actor)
        .and_then(|state| state.active_by_action(action))
        .map(|active| {
            active
                .bound_effects
                .iter()
                .zip(&active.bound_ids)
                .map(|(bound, &binding_id)| (binding_id, *bound))
                .collect()
        })
        .unwrap_or_default();
    for (binding_id, bound) in active {
        if let Some(instance) = bound.instance {
            let order = next_order(world);
            let _ = world.write_message(EffectRequest {
                target: bound.target,
                order,
                command: EffectCommand::Remove { instance },
            });
        } else {
            let mut scratch = world.resource_mut::<GameplayAbilityScratch>();
            for pending in scratch.pending_bindings.values_mut() {
                if pending.actor == actor
                    && pending.action == action
                    && pending.binding_id == binding_id
                    && pending.effect == bound.effect
                    && pending.target == bound.target
                {
                    pending.remove_when_applied = true;
                }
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
        AbilityEffectTrigger::Interrupt,
        now,
    );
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
    world
        .resource_mut::<GameplayActivityIndex>()
        .remove_periodic_action(actor, action);
    refresh_activity(world, actor);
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

fn unbind_binding(
    world: &mut World,
    actor: Entity,
    action: crate::ActionInstanceId,
    binding_id: u64,
) {
    if let Some(mut state) = world.get_mut::<GameplayAbilityState>(actor)
        && let Some(active) = state
            .active
            .iter_mut()
            .find(|active| active.action == action)
    {
        active.remove_binding(binding_id);
    }
}

fn capture_effects(world: &mut World) {
    let (
        mut receipt_cursor,
        mut effect_event_cursor,
        mut receipts,
        mut effect_events,
        mut removals,
        mut recoveries,
    ) = {
        let mut scratch = world.resource_mut::<GameplayAbilityScratch>();
        (
            std::mem::take(&mut scratch.receipt_cursor),
            std::mem::take(&mut scratch.effect_event_cursor),
            std::mem::take(&mut scratch.receipts),
            std::mem::take(&mut scratch.effect_events),
            std::mem::take(&mut scratch.removals),
            std::mem::take(&mut scratch.recoveries),
        )
    };
    receipts.clear();
    if let Some(messages) = world.get_resource::<Messages<crate::EffectReceipt>>() {
        receipts.extend(receipt_cursor.read(messages).cloned());
    }
    effect_events.clear();
    if let Some(messages) = world.get_resource::<Messages<crate::EffectEvent>>() {
        effect_events.extend(effect_event_cursor.read(messages).cloned());
    }
    let (mut pending_bindings, mut pending_cooldowns) = {
        let mut scratch = world.resource_mut::<GameplayAbilityScratch>();
        scratch.receipt_cursor = receipt_cursor;
        scratch.effect_event_cursor = effect_event_cursor;
        (
            std::mem::take(&mut scratch.pending_bindings),
            std::mem::take(&mut scratch.pending_cooldowns),
        )
    };
    let now = current_tick(world);
    removals.clear();
    recoveries.clear();
    for receipt in receipts.drain(..) {
        let key = (receipt.target.to_bits(), receipt.order);
        if let Some(effect_id) = receipt.effect
            && let Some(runtime) = world.get_resource::<ActorRuntime>()
        {
            let registry = runtime.gameplay_ability_registry();
            if let Some(rule) = cooldown_rule_for_effect(registry, effect_id) {
                let (key, kind, ticks, ability) = (rule.key, rule.kind, rule.ticks, rule.ability);
                match &receipt.outcome {
                    EffectReceiptOutcome::Applied { .. } => {
                        if let Some(instance) = receipt.instance {
                            let expire_tick = world
                                .get::<ActiveEffects>(receipt.target)
                                .and_then(|active| active.get(instance))
                                .and_then(|effect| effect.expire_tick);
                            world.resource_mut::<GameplayCooldownIndex>().insert(
                                receipt.target,
                                CooldownRecord {
                                    ability,
                                    key,
                                    kind,
                                    instance,
                                    expire_tick,
                                    total_ticks: ticks,
                                },
                            );
                        }
                    }
                    EffectReceiptOutcome::Removed { .. } => {
                        if let Some(instance) = receipt.instance {
                            world
                                .resource_mut::<GameplayCooldownIndex>()
                                .remove_instance(receipt.target, instance);
                        }
                    }
                    _ => {}
                }
            }
        }
        if let Some(cooldown) = pending_cooldowns.remove(&key) {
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
        let Some(binding) = pending_bindings.remove(&key) else {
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
                            binding.binding_id,
                            binding.target,
                            instance,
                        );
                    if let Some(mut state) = world.get_mut::<GameplayAbilityState>(binding.actor)
                        && let Some(active) = state
                            .active
                            .iter_mut()
                            .find(|active| active.action == binding.action)
                        && let Some(index) = active.binding_index(binding.binding_id)
                    {
                        active.bound_effects[index].applied = true;
                        active.bound_effects[index].instance = Some(instance);
                    }
                    if binding.remove_when_applied {
                        removals.push((binding.target, instance));
                    }
                } else {
                    // Instant effects create no persistent instance; there is
                    // nothing to own or revoke at ability end.
                    unbind_binding(world, binding.actor, binding.action, binding.binding_id);
                    world.resource_mut::<GameplayBindingIndex>().remove_binding(
                        binding.actor,
                        binding.action,
                        binding.binding_id,
                    );
                }
            }
            EffectReceiptOutcome::Rejected(_) => {
                unbind_binding(world, binding.actor, binding.action, binding.binding_id);
                world.resource_mut::<GameplayBindingIndex>().remove_binding(
                    binding.actor,
                    binding.action,
                    binding.binding_id,
                );
            }
            EffectReceiptOutcome::Removed { .. }
            | EffectReceiptOutcome::Dispelled { .. }
            | EffectReceiptOutcome::Cleared { .. } => {
                unbind_binding(world, binding.actor, binding.action, binding.binding_id);
                world.resource_mut::<GameplayBindingIndex>().remove_binding(
                    binding.actor,
                    binding.action,
                    binding.binding_id,
                );
            }
        }
    }
    for event in effect_events.drain(..) {
        if let (Some(instance), crate::EffectEventKind::Removed(_)) = (event.instance, event.kind) {
            world
                .resource_mut::<GameplayCooldownIndex>()
                .remove_instance(event.target, instance);
            if let Some(binding) = world
                .resource_mut::<GameplayBindingIndex>()
                .unbind_instance(event.target, instance)
            {
                unbind_binding(world, binding.actor, binding.action, binding.binding_id);
            }
        }
    }
    for (target, instance) in removals.drain(..) {
        let order = next_order(world);
        let _ = world.write_message(EffectRequest {
            target,
            order,
            command: EffectCommand::Remove { instance },
        });
    }
    {
        let mut scratch = world.resource_mut::<GameplayAbilityScratch>();
        if scratch.pending_bindings.is_empty() {
            scratch.pending_bindings = pending_bindings;
        } else {
            scratch.pending_bindings.extend(pending_bindings);
        }
        if scratch.pending_cooldowns.is_empty() {
            scratch.pending_cooldowns = pending_cooldowns;
        } else {
            scratch.pending_cooldowns.extend(pending_cooldowns);
        }
    }
    for (actor, action) in recoveries.drain(..) {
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
    let mut scratch = world.resource_mut::<GameplayAbilityScratch>();
    scratch.receipts = receipts;
    scratch.effect_events = effect_events;
    scratch.removals = removals;
    scratch.recoveries = recoveries;
}

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, time::Duration};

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

        handle_action_executed(app.world_mut(), actor, now, executed, &HashMap::new(), 0);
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
        handle_action_executed(app.world_mut(), actor, now, executed, &HashMap::new(), 0);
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
        handle_action_executed(
            app.world_mut(),
            actor,
            now,
            stale_executed,
            &HashMap::new(),
            0,
        );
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
