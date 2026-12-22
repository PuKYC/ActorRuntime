//! Executions: one-shot, non-reversible numerical changes.

use crate::AttributeId;

/// An already-occurring change to a resource. Executions are not rolled back
/// when an effect expires or is removed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EffectExecution {
    Consume { attribute: AttributeId, amount: f32 },
    Restore { attribute: AttributeId, amount: f32 },
}

impl EffectExecution {
    pub fn attribute(self) -> AttributeId {
        match self {
            Self::Consume { attribute, .. } | Self::Restore { attribute, .. } => attribute,
        }
    }

    pub fn amount(self) -> f32 {
        match self {
            Self::Consume { amount, .. } | Self::Restore { amount, .. } => amount,
        }
    }
}
