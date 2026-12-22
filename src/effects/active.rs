//! On-demand ECS component holding a target's active effect instances.

use bevy::{
    ecs::{lifecycle::HookContext, world::DeferredWorld},
    prelude::*,
};

use super::{
    instance::ActiveEffect, plugin::DeferredPermissionRemovals, scheduler::EffectSchedule,
};

fn active_effects_discarded(mut world: DeferredWorld, context: HookContext) {
    let entity = context.entity;
    if let Some(mut schedule) = world.get_resource_mut::<EffectSchedule>() {
        schedule.remove_entity(entity);
    }
    if let Some(mut deferred) = world.get_resource_mut::<DeferredPermissionRemovals>() {
        deferred.entries.retain(|entry| entry.target != entity);
    }
}

/// Active effects mounted only on entities that have ever received one.
#[derive(Component, Default, Debug)]
#[component(on_discard = active_effects_discarded)]
pub struct ActiveEffects {
    instances: Vec<ActiveEffect>,
}

impl ActiveEffects {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_instance(instance: ActiveEffect) -> Self {
        Self {
            instances: vec![instance],
        }
    }

    pub fn instances(&self) -> &[ActiveEffect] {
        &self.instances
    }

    pub fn iter(&self) -> impl Iterator<Item = &ActiveEffect> {
        self.instances.iter()
    }

    pub fn len(&self) -> usize {
        self.instances.len()
    }

    pub fn is_empty(&self) -> bool {
        self.instances.is_empty()
    }

    pub fn get(&self, instance: super::EffectInstanceId) -> Option<&ActiveEffect> {
        self.instances
            .iter()
            .find(|effect| effect.instance == instance)
    }

    pub(crate) fn get_mut(
        &mut self,
        instance: super::EffectInstanceId,
    ) -> Option<&mut ActiveEffect> {
        self.instances
            .iter_mut()
            .find(|effect| effect.instance == instance)
    }

    pub(crate) fn push(&mut self, instance: ActiveEffect) {
        self.instances.push(instance);
    }

    pub(crate) fn remove(&mut self, instance: super::EffectInstanceId) -> Option<ActiveEffect> {
        let index = self
            .instances
            .iter()
            .position(|effect| effect.instance == instance)?;
        Some(self.instances.remove(index))
    }
}
