//! Attribute, tag, and permission contributions for active effects.

use bevy::prelude::*;

use super::metrics;
use super::plugin::{DeferredPermissionRemovals, EffectPermissionProducer};
use super::validation::scaled_operation;
use super::{EffectDefinition, EffectError};
use crate::{
    ActorOrder, AttributeModifier, AttributeSet, CapabilityMessage, CapabilityUpdate, SourceToken,
};

pub(crate) fn send_capability(world: &mut World, target: Entity, update: CapabilityUpdate) {
    let mark = metrics::mark();
    let order = world
        .get_resource_mut::<EffectPermissionProducer>()
        .map(|mut producer| producer.0.next_order())
        .unwrap_or(ActorOrder {
            producer: 0,
            sequence: 0,
        });
    let _ = world.write_message(CapabilityMessage {
        target,
        order,
        update,
    });
    metrics::finish(world, mark, |stats| &mut stats.permission_ns);
}

pub(crate) fn flush_deferred_permissions(world: &mut World) {
    let mut entries = {
        let Some(mut pending) = world.get_resource_mut::<DeferredPermissionRemovals>() else {
            return;
        };
        std::mem::take(&mut pending.entries)
    };
    for entry in entries.drain(..) {
        if world.get_entity(entry.target).is_ok() {
            send_capability(world, entry.target, CapabilityUpdate::Remove(entry.source));
        }
    }
    // Keep the backing allocation for the next tick's deferred removals.
    if let Some(mut pending) = world.get_resource_mut::<DeferredPermissionRemovals>() {
        pending.entries = entries;
    }
}

pub(crate) fn apply_stacked_modifiers(
    world: &mut World,
    target: Entity,
    def: &EffectDefinition,
    sources: &[SourceToken],
    stacks: u16,
) -> Result<(), EffectError> {
    if def.modifiers.is_empty() {
        return Ok(());
    }
    let Some(mut attributes) = world.get_mut::<AttributeSet>(target) else {
        return Err(EffectError::MissingAttributeSet);
    };
    for (modifier, source) in def.modifiers.iter().zip(sources) {
        let operation = scaled_operation(modifier.operation, stacks)?;
        attributes
            .apply_modifier(
                AttributeModifier::new(*source, modifier.attribute, operation)
                    .priority(modifier.priority),
            )
            .map_err(EffectError::Attribute)?;
    }
    Ok(())
}

pub(crate) fn restore_stacked_modifiers(
    world: &mut World,
    target: Entity,
    def: &EffectDefinition,
    sources: &[SourceToken],
    stacks: u16,
) {
    let Some(mut attributes) = world.get_mut::<AttributeSet>(target) else {
        return;
    };
    for (modifier, source) in def.modifiers.iter().zip(sources) {
        if let Ok(operation) = scaled_operation(modifier.operation, stacks) {
            let _ = attributes.apply_modifier(
                AttributeModifier::new(*source, modifier.attribute, operation)
                    .priority(modifier.priority),
            );
        }
    }
}
