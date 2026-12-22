//! Target validation and atomic execution prevalidation.

use bevy::prelude::*;

use super::scratch::{ExecutionScratch, ResourceWrite};
use super::{
    EffectDefinition, EffectError, EffectExecution, EffectModifier, EffectPermissions,
    ExecutionScaling,
};
use crate::{
    ActorInstance, ActorRuntime, AttributeError, AttributeKind, AttributeSet, ModifierOp,
    SourceToken, TagSet,
};

pub(crate) fn scaled_operation(
    operation: ModifierOp,
    stacks: u16,
) -> Result<ModifierOp, EffectError> {
    let count = f32::from(stacks);
    let scaled = match operation {
        ModifierOp::Add(value) => ModifierOp::Add(value * count),
        ModifierOp::AddPercent(value) => ModifierOp::AddPercent(value * count),
        ModifierOp::Multiply(value) => ModifierOp::Multiply(value.powi(i32::from(stacks))),
        ModifierOp::Override(value) => ModifierOp::Override(value),
    };
    if !scaled.valid() {
        return Err(EffectError::InvalidModifier(
            "stacked modifier value is not finite",
        ));
    }
    Ok(scaled)
}

pub(crate) fn prevalidate_modifiers(
    world: &World,
    target: Entity,
    modifiers: &[EffectModifier],
    sources: &[SourceToken],
    stacks: u16,
) -> Result<(), EffectError> {
    if modifiers.len() != sources.len() {
        return Err(EffectError::InvalidModifier(
            "modifier source token count does not match modifier count",
        ));
    }
    let Some(attributes) = world.get::<AttributeSet>(target) else {
        return Err(EffectError::MissingAttributeSet);
    };
    for (modifier, _source) in modifiers.iter().zip(sources) {
        let operation = scaled_operation(modifier.operation, stacks)?;
        let Some(definition) = attributes.registry().get(modifier.attribute) else {
            return Err(EffectError::Attribute(AttributeError::UnknownAttribute(
                modifier.attribute,
            )));
        };
        if definition.kind != AttributeKind::Stat {
            return Err(EffectError::Attribute(AttributeError::NotStat(
                modifier.attribute,
            )));
        }
        if !operation.valid() {
            return Err(EffectError::Attribute(AttributeError::NonFinite));
        }
    }
    Ok(())
}

pub(crate) fn scale_execution(
    execution: EffectExecution,
    scaling: ExecutionScaling,
    stacks: u16,
) -> Result<EffectExecution, EffectError> {
    let base = execution.amount();
    if !base.is_finite() || base < 0.0 {
        return Err(EffectError::Attribute(AttributeError::InvalidAmount));
    }
    let amount = execution.scaled_amount(scaling, stacks);
    if !amount.is_finite() {
        return Err(EffectError::Attribute(AttributeError::NonFinite));
    }
    if amount < 0.0 {
        return Err(EffectError::Attribute(AttributeError::InvalidAmount));
    }
    Ok(match execution {
        EffectExecution::Consume { attribute, .. } => {
            EffectExecution::Consume { attribute, amount }
        }
        EffectExecution::Restore { attribute, .. } => {
            EffectExecution::Restore { attribute, amount }
        }
    })
}

pub(crate) fn prevalidate_executions(
    world: &World,
    target: Entity,
    executions: &[EffectExecution],
    scaling: ExecutionScaling,
    stacks: u16,
) -> Result<(), EffectError> {
    if executions.is_empty() {
        return Ok(());
    }
    let Some(attributes) = world.get::<AttributeSet>(target) else {
        return Err(EffectError::MissingAttributeSet);
    };
    if let [execution] = executions {
        let execution = scale_execution(*execution, scaling, stacks)?;
        let attribute = execution.attribute();
        let amount = execution.amount();
        let Some(definition) = attributes.registry().get(attribute) else {
            return Err(EffectError::Attribute(AttributeError::UnknownAttribute(
                attribute,
            )));
        };
        if definition.kind != AttributeKind::Resource {
            return Err(EffectError::Attribute(AttributeError::NotResource(
                attribute,
            )));
        }
        let base = attributes.base(attribute);
        let next = match execution {
            EffectExecution::Consume { .. } => base - amount,
            EffectExecution::Restore { .. } => base + amount,
        };
        if !next.is_finite() {
            return Err(EffectError::Attribute(AttributeError::NonFinite));
        }
        return Ok(());
    }
    let mut scratch = ExecutionScratch::default();
    simulate_executions(attributes, executions, scaling, stacks, &mut scratch)
}

fn simulate_executions(
    attributes: &AttributeSet,
    executions: &[EffectExecution],
    scaling: ExecutionScaling,
    stacks: u16,
    scratch: &mut ExecutionScratch,
) -> Result<(), EffectError> {
    scratch.writes.clear();
    for execution in executions {
        let execution = scale_execution(*execution, scaling, stacks)?;
        let attribute = execution.attribute();
        let amount = execution.amount();
        let Some(definition) = attributes.registry().get(attribute) else {
            return Err(EffectError::Attribute(AttributeError::UnknownAttribute(
                attribute,
            )));
        };
        if definition.kind != AttributeKind::Resource {
            return Err(EffectError::Attribute(AttributeError::NotResource(
                attribute,
            )));
        }
        let write_index = if let Some(index) = scratch
            .writes
            .iter()
            .position(|write| write.attribute == attribute)
        {
            index
        } else {
            scratch.writes.push(ResourceWrite {
                attribute,
                pending_value: attributes.base(attribute),
            });
            scratch.writes.len() - 1
        };
        let current = scratch.writes[write_index].pending_value;
        let next = match execution {
            EffectExecution::Consume { .. } => current - amount,
            EffectExecution::Restore { .. } => current + amount,
        };
        if !next.is_finite() {
            return Err(EffectError::Attribute(AttributeError::NonFinite));
        }
        scratch.writes[write_index].pending_value = next;
    }
    Ok(())
}

pub(crate) fn commit_executions(
    world: &mut World,
    target: Entity,
    executions: &[EffectExecution],
    scaling: ExecutionScaling,
    stacks: u16,
) -> Result<(), EffectError> {
    if executions.is_empty() {
        return Ok(());
    }
    let Some(mut attributes) = world.get_mut::<AttributeSet>(target) else {
        return Err(EffectError::MissingAttributeSet);
    };
    if let [execution] = executions {
        match scale_execution(*execution, scaling, stacks)? {
            EffectExecution::Consume { attribute, amount } => attributes
                .consume(attribute, amount)
                .map_err(EffectError::Attribute)?,
            EffectExecution::Restore { attribute, amount } => attributes
                .restore(attribute, amount)
                .map_err(EffectError::Attribute)?,
        }
        return Ok(());
    }
    let mut scratch = ExecutionScratch::default();
    simulate_executions(&attributes, executions, scaling, stacks, &mut scratch)?;
    for write in scratch.writes {
        attributes
            .set_base(write.attribute, write.pending_value)
            .map_err(EffectError::Attribute)?;
    }
    Ok(())
}

pub(crate) fn validate_target_state(
    world: &World,
    target: Entity,
    instigator: Option<Entity>,
    def: &EffectDefinition,
) -> Result<(), EffectError> {
    if world.get_entity(target).is_err() {
        return Err(EffectError::MissingTarget);
    }
    if let Some(instigator) = instigator
        && world.get_entity(instigator).is_err()
    {
        return Err(EffectError::MissingInstigator);
    }
    let (has_actor, dead, faulted) = match world.get::<ActorInstance>(target) {
        Some(actor) => {
            let dead = world
                .get_resource::<ActorRuntime>()
                .is_some_and(|runtime| actor.is_dead(runtime));
            (true, dead, actor.fault().is_some())
        }
        None => (false, false, false),
    };
    if dead {
        return Err(EffectError::TargetDead);
    }
    if faulted {
        return Err(EffectError::TargetFaulted);
    }
    let needs_permissions = def
        .permissions
        .as_ref()
        .is_some_and(EffectPermissions::is_effective);
    if needs_permissions {
        if !has_actor {
            return Err(EffectError::MissingActor);
        }
        let permissions = def.permissions.as_ref().expect("checked above");
        let runtime = world
            .get_resource::<ActorRuntime>()
            .ok_or(EffectError::MissingActor)?;
        runtime
            .validate_permission_lists(
                &permissions.grant_states,
                &permissions.block_states,
                &permissions.grant_capabilities,
                &permissions.block_capabilities,
                permissions.modifiers,
            )
            .map_err(EffectError::InvalidPermissions)?;
    }
    let needs_attributes = !def.modifiers.is_empty() || !def.executions.is_empty();
    if needs_attributes && world.get::<AttributeSet>(target).is_none() {
        return Err(EffectError::MissingAttributeSet);
    }
    let needs_tags = !def.granted_tags.is_empty() || !def.requirements.is_empty();
    if needs_tags && world.get::<TagSet>(target).is_none() {
        return Err(EffectError::MissingTagSet);
    }
    if !def.requirements.is_empty() {
        let tags = world
            .get::<TagSet>(target)
            .ok_or(EffectError::MissingTagSet)?;
        if !def.requirements.satisfied(tags) {
            return Err(EffectError::RequirementsNotMet);
        }
    }
    Ok(())
}
