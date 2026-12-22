//! Build-time and runtime errors for gameplay effects.

use thiserror::Error;

use crate::AttributeError;

use super::id::EffectId;

/// Path/item-qualified error produced while validating an effect registry.
#[derive(Clone, Debug, Eq, PartialEq, Error)]
#[error("{item}: {reason}")]
pub struct EffectBuildError {
    item: String,
    reason: String,
}

impl EffectBuildError {
    pub(crate) fn new(item: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            item: item.into(),
            reason: reason.into(),
        }
    }

    pub fn item(&self) -> &str {
        &self.item
    }

    pub fn reason(&self) -> &str {
        &self.reason
    }
}

/// Why an effect request could not be applied. Rejections are atomic: no
/// component, modifier, tag, permission, or scheduler entry is left changed.
#[derive(Clone, Debug, PartialEq, Error)]
pub enum EffectError {
    #[error("unknown gameplay effect {0:?}")]
    UnknownEffect(EffectId),
    #[error("target entity does not exist")]
    MissingTarget,
    #[error("target entity has no ActorInstance")]
    MissingActor,
    #[error("target entity has no AttributeSet")]
    MissingAttributeSet,
    #[error("target entity has no TagSet")]
    MissingTagSet,
    #[error("target actor is dead")]
    TargetDead,
    #[error("target actor is faulted")]
    TargetFaulted,
    #[error("instigator entity does not exist")]
    MissingInstigator,
    #[error("duplicate ActorOrder for target")]
    DuplicateOrder,
    #[error("effect requirements are not satisfied")]
    RequirementsNotMet,
    #[error("effect source token namespace is exhausted")]
    SourceTokensExhausted,
    #[error("effect tick arithmetic overflowed")]
    TickOverflow,
    #[error("invalid effect permissions: {0}")]
    InvalidPermissions(&'static str),
    #[error("invalid effect modifier: {0}")]
    InvalidModifier(&'static str),
    #[error("attribute operation failed: {0}")]
    Attribute(#[from] AttributeError),
}

/// Reason an active effect stopped.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RemovalReason {
    Expired,
    Removed,
    Cleared,
    Dispel,
    Replaced,
    TargetDied,
    InstigatorLost,
    Cleanup,
}
