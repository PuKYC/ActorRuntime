//! Attribute modifier data.

use crate::SourceToken;

use super::AttributeId;

/// Operation applied by an [`AttributeModifier`].
///
/// `AddPercent` stores a fraction: `0.5` means +50% (`× (1 + 0.5)`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ModifierOp {
    Add(f32),
    AddPercent(f32),
    Multiply(f32),
    Override(f32),
}

impl ModifierOp {
    pub fn value(self) -> f32 {
        match self {
            Self::Add(value)
            | Self::AddPercent(value)
            | Self::Multiply(value)
            | Self::Override(value) => value,
        }
    }

    pub(crate) fn valid(self) -> bool {
        self.value().is_finite()
    }
}

/// One source's contribution to one attribute.
///
/// Within an [`AttributeSet`](super::AttributeSet) the pair
/// `(source, attribute)` is unique: applying another modifier with the same
/// pair replaces the earlier one. One source may therefore hold one modifier
/// per attribute across any number of attributes, but not two modifiers for
/// the same attribute. A future effect layer that needs several modifiers on
/// one attribute from a single logical effect should express each separately
/// (for example with a distinct child `SourceToken` per modifier, all tracked
/// and removed by the effect), or combine the contribution into one
/// operation. Removing a source removes all of its modifiers across
/// attributes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AttributeModifier {
    pub source: SourceToken,
    pub attribute: AttributeId,
    pub operation: ModifierOp,
    pub priority: i16,
}

impl AttributeModifier {
    pub fn new(source: SourceToken, attribute: AttributeId, operation: ModifierOp) -> Self {
        Self {
            source,
            attribute,
            operation,
            priority: 0,
        }
    }

    pub fn priority(mut self, priority: i16) -> Self {
        self.priority = priority;
        self
    }
}
