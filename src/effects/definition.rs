//! Validated definitions for gameplay effects.

use crate::{
    AttributeId, CapabilityId, ModifierOp, MovementModifiers, PermissionSource, StateKey, TagId,
    TagQuery,
};

use super::{
    execution::{EffectExecution, ExecutionScaling},
    id::EffectId,
    stacking::{DurationPolicy, EffectCleanup, PeriodPolicy, StackScope, StackingPolicy},
};

/// A reversible contribution to one stat attribute.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EffectModifier {
    pub attribute: AttributeId,
    pub operation: ModifierOp,
    pub priority: i16,
}

/// Tag conditions checked against the target when an effect is applied.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EffectRequirements {
    pub required_tags: TagQuery,
    pub blocked_tags: TagQuery,
}

impl EffectRequirements {
    pub fn is_empty(&self) -> bool {
        self.required_tags.is_empty() && self.blocked_tags.is_empty()
    }

    pub fn satisfied(&self, tags: &crate::TagSet) -> bool {
        tags.has_all(&self.required_tags) && tags.has_none(&self.blocked_tags)
    }
}

/// Permission contribution granted while an effect is active.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EffectPermissions {
    pub grant_states: Vec<StateKey>,
    pub block_states: Vec<StateKey>,
    pub grant_capabilities: Vec<CapabilityId>,
    pub block_capabilities: Vec<CapabilityId>,
    pub modifiers: MovementModifiers,
}

impl EffectPermissions {
    pub fn is_effective(&self) -> bool {
        !self.grant_states.is_empty()
            || !self.block_states.is_empty()
            || !self.grant_capabilities.is_empty()
            || !self.block_capabilities.is_empty()
            || self.modifiers != MovementModifiers::default()
    }

    pub fn to_source(&self) -> PermissionSource {
        PermissionSource {
            grant_states: self.grant_states.clone(),
            block_states: self.block_states.clone(),
            grant_capabilities: self.grant_capabilities.clone(),
            block_capabilities: self.block_capabilities.clone(),
            modifiers: self.modifiers,
        }
    }
}

/// Removal protection for an effect definition.
///
/// Protected effects are ignored by area removal commands such as
/// `EffectCommand::Dispel` and `EffectCommand::Clear`; explicit
/// `EffectCommand::Remove` and lifecycle cleanup still apply.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum EffectOwnership {
    /// May be removed by `Dispel` and `Clear` as well as explicit removal.
    #[default]
    Public,
    /// Ignored by `Dispel` and `Clear`; only explicit removal or lifecycle
    /// cleanup may remove it.
    Protected,
}

/// Immutable, validated definition shared by every instance of one effect.
#[derive(Clone, Debug, PartialEq)]
pub struct EffectDefinition {
    pub id: EffectId,
    pub ownership: EffectOwnership,
    pub duration: DurationPolicy,
    pub period: Option<PeriodPolicy>,
    pub stacking: StackingPolicy,
    pub scope: StackScope,
    pub modifiers: Box<[EffectModifier]>,
    pub executions: Box<[EffectExecution]>,
    pub execution_scaling: ExecutionScaling,
    pub granted_tags: Box<[TagId]>,
    pub effect_tags: Box<[TagId]>,
    pub requirements: EffectRequirements,
    pub permissions: Option<EffectPermissions>,
    pub cleanup: EffectCleanup,
}
