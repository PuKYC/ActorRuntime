//! Strongly typed attribute identifiers and definitions.

/// Identifier for one attribute in a compiled
/// [`AttributeRegistry`](super::AttributeRegistry). IDs are dense indices into
/// each entity's [`AttributeSet`](super::AttributeSet).
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct AttributeId(pub(crate) u32);

impl AttributeId {
    pub const fn index(self) -> usize {
        self.0 as usize
    }

    /// Construct an attribute identifier from its raw registry index.
    ///
    /// IDs are validated against an [`AttributeRegistry`](super::AttributeRegistry)
    /// when restored from public Parts.
    pub const fn from_raw(raw: u32) -> Self {
        Self(raw)
    }
}

/// Behavior class of an attribute.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum AttributeKind {
    /// Derived from its base plus modifiers, normally clamped by static bounds
    /// or another stat.
    Stat,
    /// A consumable pool. Supports `consume` and `restore` in addition to the
    /// normal base/modifier calculation.
    Resource,
}

/// Shared read-only definition of one attribute.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AttributeDefinition {
    pub id: AttributeId,
    pub kind: AttributeKind,
    pub default_value: f32,
    pub min: Option<f32>,
    pub max: Option<f32>,
    /// Optional stat used as a dynamic upper bound. Only resources may declare
    /// this, and the referenced attribute must be a `Stat`.
    pub max_attribute: Option<AttributeId>,
}
