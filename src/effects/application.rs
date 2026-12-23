//! Effect application: Apply, Refresh, Replace, and Stack semantics.

use bevy::prelude::*;

use super::contribution::{apply_stacked_modifiers, restore_stacked_modifiers, send_capability};
use super::dispatch::{current_tick, emit};
use super::lifecycle::{register_instigator, remove_instance};
use super::metrics;
use super::plugin::{EffectInstanceCounter, PluginSourceTokens};
use super::scheduler::{reschedule_all, schedule_all};
use super::validation::{
    commit_executions, prevalidate_executions, prevalidate_modifiers, validate_target_state,
};
use super::{
    ActiveEffect, ActiveEffects, DurationPolicy, EffectApplyChange, EffectDefinition, EffectError,
    EffectEventKind, EffectId, EffectInstanceId, EffectRegistry, ModifierSources, StackingPolicy,
};
use crate::{
    AttributeModifier, AttributeSet, CapabilityUpdate, EffectPermissions, RemovalReason,
    SourceToken, TagSet,
};

fn next_instance_id(world: &mut World) -> Result<EffectInstanceId, EffectError> {
    let mut counter = world
        .get_resource_mut::<EffectInstanceCounter>()
        .ok_or(EffectError::MissingTarget)?;
    if counter.0 == u64::MAX {
        return Err(EffectError::TickOverflow);
    }
    counter.0 += 1;
    Ok(EffectInstanceId(counter.0))
}

fn allocate_tokens(
    world: &mut World,
    count: usize,
) -> Result<(SourceToken, ModifierSources), EffectError> {
    let Some(mut tokens) = world.get_resource_mut::<PluginSourceTokens>() else {
        return Err(EffectError::SourceTokensExhausted);
    };
    if tokens.0.remaining() < count as u64 {
        return Err(EffectError::SourceTokensExhausted);
    }
    let main = tokens
        .0
        .try_allocate()
        .ok_or(EffectError::SourceTokensExhausted)?;
    let mut modifier_sources = ModifierSources::with_capacity(count.saturating_sub(1));
    for _ in 1..count {
        modifier_sources.push(
            tokens
                .0
                .try_allocate()
                .ok_or(EffectError::SourceTokensExhausted)?,
        );
    }
    Ok((main, modifier_sources))
}

fn matches_scope(
    effect: &ActiveEffect,
    def: &EffectDefinition,
    instigator: Option<Entity>,
) -> bool {
    if effect.definition != def.id {
        return false;
    }
    match def.scope {
        super::StackScope::ByTarget => true,
        super::StackScope::ByInstigator => effect.instigator == instigator,
    }
}

/// Update an active effect's expiry deadline in place and reschedule its
/// expiry entry while preserving the existing instance identity and period.
#[cfg(feature = "ability-gameplay")]
pub(crate) fn retime_effect_expiry(
    world: &mut World,
    target: Entity,
    instance_id: EffectInstanceId,
    new_expire: Option<u64>,
) -> bool {
    refresh_expiry(world, target, instance_id, new_expire)
}

fn refresh_expiry(
    world: &mut World,
    target: Entity,
    instance_id: EffectInstanceId,
    new_expire: Option<u64>,
) -> bool {
    let Some(expire_tick) = new_expire else {
        return false;
    };
    let (definition, generation, next_period_tick) = {
        let Some(mut active) = world.get_mut::<ActiveEffects>(target) else {
            return false;
        };
        let Some(live) = active.get_mut(instance_id) else {
            return false;
        };
        live.expire_tick = Some(expire_tick);
        live.generation = live.generation.wrapping_add(1);
        (live.definition, live.generation, live.next_period_tick)
    };
    reschedule_all(
        world,
        target,
        instance_id,
        definition,
        generation,
        Some(expire_tick),
        next_period_tick,
    );
    true
}

pub(crate) struct AppliedEffect {
    pub(crate) instance: Option<EffectInstanceId>,
    pub(crate) change: EffectApplyChange,
}

pub(crate) fn apply_effect(
    world: &mut World,
    target: Entity,
    effect_id: EffectId,
    instigator: Option<Entity>,
) -> Result<AppliedEffect, EffectError> {
    let now = current_tick(world);
    let registry = world
        .get_resource::<EffectRegistry>()
        .cloned()
        .ok_or(EffectError::UnknownEffect(effect_id))?;
    let def = registry
        .get(effect_id)
        .ok_or(EffectError::UnknownEffect(effect_id))?;

    let validation_mark = metrics::mark();
    validate_target_state(world, target, instigator, def)?;
    metrics::finish(world, validation_mark, |stats| &mut stats.validation_ns);

    let duration_ticks = match def.duration {
        DurationPolicy::Instant => None,
        DurationPolicy::Duration { ticks } => Some(ticks),
        DurationPolicy::Infinite => None,
    };
    let new_expire = match def.duration {
        DurationPolicy::Instant => None,
        DurationPolicy::Duration { ticks } => {
            Some(now.checked_add(ticks).ok_or(EffectError::TickOverflow)?)
        }
        DurationPolicy::Infinite => None,
    };
    let next_period = match def.period {
        Some(period) => Some(
            now.checked_add(period.ticks)
                .ok_or(EffectError::TickOverflow)?,
        ),
        None => None,
    };

    if matches!(def.duration, DurationPolicy::Instant) {
        prevalidate_executions(world, target, &def.executions, def.execution_scaling, 1)?;
        commit_executions(world, target, &def.executions, def.execution_scaling, 1)?;
        emit(world, target, effect_id, None, EffectEventKind::Executed);
        return Ok(AppliedEffect {
            instance: None,
            change: EffectApplyChange::Instant,
        });
    }

    match def.stacking {
        StackingPolicy::Independent => {}
        StackingPolicy::Refresh => {
            let matching = world.get::<ActiveEffects>(target).and_then(|active| {
                active
                    .iter()
                    .find(|effect| matches_scope(effect, def, instigator))
                    .map(|effect| effect.instance)
            });
            if let Some(instance_id) = matching {
                if duration_ticks.is_some() {
                    refresh_expiry(world, target, instance_id, new_expire);
                }
                emit(
                    world,
                    target,
                    effect_id,
                    Some(instance_id),
                    EffectEventKind::Refreshed,
                );
                metrics::count(world, |counters| &mut counters.refreshed);
                return Ok(AppliedEffect {
                    instance: Some(instance_id),
                    change: EffectApplyChange::Refreshed,
                });
            }
        }
        StackingPolicy::Replace => {
            let matching: Vec<EffectInstanceId> = world
                .get::<ActiveEffects>(target)
                .map(|active| {
                    active
                        .iter()
                        .filter(|effect| matches_scope(effect, def, instigator))
                        .map(|effect| effect.instance)
                        .collect()
                })
                .unwrap_or_default();
            if !matching.is_empty() {
                // New tokens must be reserved and all values prevalidated
                // before revoking the old instance so a failed allocation or
                // invalid contribution cannot leave the target bare.
                let (main_source, modifier_sources) =
                    allocate_tokens(world, 1 + def.modifiers.len())?;
                prevalidate_modifiers(world, target, &def.modifiers, &modifier_sources, 1)?;
                prevalidate_executions(world, target, &def.executions, def.execution_scaling, 1)?;
                for instance in matching {
                    remove_instance(world, target, instance, RemovalReason::Replaced, now, false);
                }
                return apply_new_instance(
                    world,
                    target,
                    def,
                    instigator,
                    now,
                    new_expire,
                    next_period,
                    main_source,
                    modifier_sources,
                );
            }
        }
        StackingPolicy::Stack {
            max_stacks,
            refresh_duration,
        } => {
            let matching = world.get::<ActiveEffects>(target).and_then(|active| {
                active
                    .iter()
                    .find(|effect| matches_scope(effect, def, instigator))
                    .map(|effect| (effect.instance, effect.stacks))
            });
            if let Some((instance_id, stacks)) = matching {
                let Some(existing) = world
                    .get::<ActiveEffects>(target)
                    .and_then(|active| active.get(instance_id))
                    .cloned()
                else {
                    return Ok(AppliedEffect {
                        instance: Some(instance_id),
                        change: EffectApplyChange::Unchanged,
                    });
                };
                let next_stacks = stacks.saturating_add(1).min(max_stacks);
                let stack_changed = next_stacks != stacks;
                let execute_on_apply = def.period.is_some_and(|period| period.execute_on_apply);
                if stack_changed {
                    prevalidate_modifiers(
                        world,
                        target,
                        &def.modifiers,
                        &existing.modifier_sources,
                        next_stacks,
                    )?;
                }
                if execute_on_apply {
                    prevalidate_executions(
                        world,
                        target,
                        &def.executions,
                        def.execution_scaling,
                        next_stacks,
                    )?;
                }
                if stack_changed
                    && let Err(error) = apply_stacked_modifiers(
                        world,
                        target,
                        def,
                        &existing.modifier_sources,
                        next_stacks,
                    )
                {
                    restore_stacked_modifiers(
                        world,
                        target,
                        def,
                        &existing.modifier_sources,
                        stacks,
                    );
                    return Err(error);
                }
                if execute_on_apply
                    && let Err(error) = commit_executions(
                        world,
                        target,
                        &def.executions,
                        def.execution_scaling,
                        next_stacks,
                    )
                {
                    if stack_changed {
                        restore_stacked_modifiers(
                            world,
                            target,
                            def,
                            &existing.modifier_sources,
                            stacks,
                        );
                    }
                    return Err(error);
                }
                if stack_changed {
                    if let Some(mut active) = world.get_mut::<ActiveEffects>(target)
                        && let Some(live) = active.get_mut(instance_id)
                    {
                        live.stacks = next_stacks;
                    }
                    emit(
                        world,
                        target,
                        effect_id,
                        Some(instance_id),
                        EffectEventKind::StackChanged,
                    );
                    metrics::count(world, |counters| &mut counters.stacked);
                }
                if refresh_duration {
                    if duration_ticks.is_some() {
                        refresh_expiry(world, target, instance_id, new_expire);
                    }
                    emit(
                        world,
                        target,
                        effect_id,
                        Some(instance_id),
                        EffectEventKind::Refreshed,
                    );
                    metrics::count(world, |counters| &mut counters.refreshed);
                }
                if execute_on_apply {
                    emit(
                        world,
                        target,
                        effect_id,
                        Some(instance_id),
                        EffectEventKind::PeriodExecuted,
                    );
                }
                let change = if stack_changed {
                    EffectApplyChange::StackChanged
                } else if refresh_duration && duration_ticks.is_some() {
                    EffectApplyChange::Refreshed
                } else {
                    EffectApplyChange::Unchanged
                };
                return Ok(AppliedEffect {
                    instance: Some(instance_id),
                    change,
                });
            }
        }
    }

    let (main_source, modifier_sources) = allocate_tokens(world, 1 + def.modifiers.len())?;
    apply_new_instance(
        world,
        target,
        def,
        instigator,
        now,
        new_expire,
        next_period,
        main_source,
        modifier_sources,
    )
}

#[allow(clippy::too_many_arguments)]
fn apply_new_instance(
    world: &mut World,
    target: Entity,
    def: &EffectDefinition,
    instigator: Option<Entity>,
    now: u64,
    expire_tick: Option<u64>,
    next_period_tick: Option<u64>,
    main_source: SourceToken,
    modifier_sources: ModifierSources,
) -> Result<AppliedEffect, EffectError> {
    prevalidate_modifiers(world, target, &def.modifiers, &modifier_sources, 1)?;
    prevalidate_executions(world, target, &def.executions, def.execution_scaling, 1)?;
    let execute_on_apply = def.period.is_some_and(|period| period.execute_on_apply);
    let instance_id = next_instance_id(world)?;

    if let Some(mut attributes) = world.get_mut::<AttributeSet>(target) {
        for (applied_count, (modifier, source)) in
            def.modifiers.iter().zip(&modifier_sources).enumerate()
        {
            let result = attributes.apply_modifier(
                AttributeModifier::new(*source, modifier.attribute, modifier.operation)
                    .priority(modifier.priority),
            );
            if let Err(error) = result {
                for applied in &modifier_sources[..applied_count] {
                    attributes.remove_source(*applied);
                }
                return Err(EffectError::Attribute(error));
            }
        }
    }
    if let Some(mut tags) = world.get_mut::<TagSet>(target) {
        for tag in &def.granted_tags {
            tags.grant(main_source, *tag);
        }
    }

    if execute_on_apply
        && let Err(error) =
            commit_executions(world, target, &def.executions, def.execution_scaling, 1)
    {
        if let Some(mut attributes) = world.get_mut::<AttributeSet>(target) {
            for source in &modifier_sources {
                attributes.remove_source(*source);
            }
        }
        if let Some(mut tags) = world.get_mut::<TagSet>(target) {
            tags.remove_source(main_source);
        }
        return Err(error);
    }

    let instance = ActiveEffect {
        instance: instance_id,
        definition: def.id,
        instigator,
        start_tick: now,
        expire_tick,
        next_period_tick,
        stacks: 1,
        generation: 0,
        source: main_source,
        modifier_sources,
    };
    if let Some(mut active) = world.get_mut::<ActiveEffects>(target) {
        active.push(instance);
    } else {
        world
            .entity_mut(target)
            .insert(ActiveEffects::from_instance(instance));
    }
    let track_instigator = def.cleanup.on_instigator_lost == crate::RemovalPolicy::Remove;
    register_instigator(world, target, instance_id, instigator, track_instigator);
    schedule_all(
        world,
        target,
        instance_id,
        def.id,
        0,
        expire_tick,
        next_period_tick,
    );
    if def
        .permissions
        .as_ref()
        .is_some_and(EffectPermissions::is_effective)
    {
        let source = def.permissions.as_ref().expect("checked above").to_source();
        send_capability(world, target, CapabilityUpdate::Set(main_source, source));
    }
    emit(
        world,
        target,
        def.id,
        Some(instance_id),
        EffectEventKind::Applied,
    );
    metrics::count(world, |counters| &mut counters.applied);
    if execute_on_apply {
        emit(
            world,
            target,
            def.id,
            Some(instance_id),
            EffectEventKind::PeriodExecuted,
        );
    }
    Ok(AppliedEffect {
        instance: Some(instance_id),
        change: EffectApplyChange::Created,
    })
}
