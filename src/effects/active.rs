//! On-demand ECS component holding a target's active effect instances.

use smallvec::SmallVec;

use bevy::{
    ecs::{lifecycle::HookContext, world::DeferredWorld},
    prelude::*,
};

use super::{
    instance::ActiveEffect,
    lifecycle::{active_effects_added, cleanup_discarded_active_effects},
};

fn active_effects_discarded(mut world: DeferredWorld, context: HookContext) {
    cleanup_discarded_active_effects(&mut world, context.entity);
}

/// Active effects mounted only on entities that have ever received one.
#[derive(Component, Default, Debug)]
#[component(on_add = active_effects_added, on_discard = active_effects_discarded)]
pub struct ActiveEffects {
    instances: SmallVec<[ActiveEffect; 2]>,
}

impl ActiveEffects {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_instance(instance: ActiveEffect) -> Self {
        let mut instances = SmallVec::new();
        instances.push(instance);
        Self { instances }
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

    pub(crate) fn take_instances(&mut self) -> SmallVec<[ActiveEffect; 2]> {
        std::mem::take(&mut self.instances)
    }

    pub(crate) fn remove(&mut self, instance: super::EffectInstanceId) -> Option<ActiveEffect> {
        let index = self
            .instances
            .iter()
            .position(|effect| effect.instance == instance)?;
        Some(self.instances.remove(index))
    }
}
