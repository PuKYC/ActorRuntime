//! Shared ability definitions. Ability content lives in this registry rather
//! than in the state graph, so adding abilities does not add state nodes.

use crate::{
    AbilityId, AbilityPhase, AbilitySpec, CapabilityId, MovementModifiers,
    permissions::PermissionView,
};

#[derive(Clone, Debug, PartialEq)]
pub struct AbilityDef {
    pub spec: AbilitySpec,
    pub requires: Vec<CapabilityId>,
    pub blocks: Vec<CapabilityId>,
    pub modifiers: MovementModifiers,
}

impl AbilityDef {
    pub(crate) fn requirements_satisfied(&self, permissions: &PermissionView) -> bool {
        self.requires
            .iter()
            .all(|&id| permissions.has_capability(id))
    }

    pub(crate) fn contributes(&self) -> bool {
        !self.blocks.is_empty() || self.modifiers != MovementModifiers::default()
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct AbilityRegistry {
    defs: Vec<AbilityDef>,
}

impl AbilityRegistry {
    pub(crate) fn new(defs: Vec<AbilityDef>) -> Self {
        Self { defs }
    }

    pub(crate) fn get(&self, id: AbilityId) -> Option<&AbilityDef> {
        self.defs.get(id.index())
    }

    pub(crate) fn len(&self) -> usize {
        self.defs.len()
    }

    pub(crate) fn requirements_satisfied(
        &self,
        id: AbilityId,
        permissions: &PermissionView,
    ) -> bool {
        self.get(id)
            .is_some_and(|def| def.requirements_satisfied(permissions))
    }

    /// A repeat request can release a charge, stop a channel, or toggle off a
    /// toggle. Other templates ignore repeat requests while executing.
    pub(crate) fn repeat_allowed(&self, id: AbilityId, phase: AbilityPhase) -> bool {
        let Some(def) = self.get(id) else {
            return false;
        };
        use crate::AbilityTemplate as T;
        match def.spec.template {
            T::Charge => phase == AbilityPhase::Preparing,
            T::Channel | T::Toggle => phase == AbilityPhase::Executing,
            T::Instant | T::Cast => false,
        }
    }
}
