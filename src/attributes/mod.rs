//! Attribute definitions, deterministic modifiers, and per-entity runtime
//! values.

pub mod builder;
pub mod calculation;
pub mod id;
pub mod modifier;
pub mod parts;
pub mod plugin;
pub mod registry;
pub mod set;

pub use builder::{AttributeBuildError, AttributeBuilder, AttributeRegistryBuilder};
pub use calculation::calculate_attribute;
pub use id::{AttributeDefinition, AttributeId, AttributeKind};
pub use modifier::{AttributeModifier, ModifierOp};
pub use parts::{AttributeModifierParts, AttributeParts, AttributeValueParts, AttributeView};
pub use plugin::{AttributeChanged, AttributePlugin, AttributesPlugin, settle_attributes};
pub use registry::AttributeRegistry;
pub use set::{AttributeChange, AttributeSet, AttributeValue};

use thiserror::Error;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Error)]
pub enum AttributeError {
    #[error("attribute {0:?} is not in this set's registry")]
    UnknownAttribute(AttributeId),
    #[error("attribute {0:?} is not a resource")]
    NotResource(AttributeId),
    #[error("attribute {0:?} is not a stat; modifiers may only target stats")]
    NotStat(AttributeId),
    #[error("attribute values and modifier operands must be finite")]
    NonFinite,
    #[error("resource amount must be finite and non-negative")]
    InvalidAmount,
    #[error("resource {0:?} does not have enough available value")]
    InsufficientResource(AttributeId),
}
