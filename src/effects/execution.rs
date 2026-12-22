//! Executions: one-shot, non-reversible numerical changes.

use crate::AttributeId;

/// An already-occurring change to a resource. Executions are not rolled back
/// when an effect expires or is removed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EffectExecution {
    Consume { attribute: AttributeId, amount: f32 },
    Restore { attribute: AttributeId, amount: f32 },
}

/// How execution amounts respond to the active instance's stack count.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ExecutionScaling {
    /// Execute the configured amount regardless of stack count.
    #[default]
    Fixed,
    /// Multiply the configured amount by the current stack count.
    PerStack,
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

    pub fn scaled_amount(self, scaling: ExecutionScaling, stacks: u16) -> f32 {
        let amount = self.amount();
        match scaling {
            ExecutionScaling::Fixed => amount,
            ExecutionScaling::PerStack => amount * f32::from(stacks),
        }
    }
}
