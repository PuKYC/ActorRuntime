//! Strongly typed gameplay tag identifiers.

/// Identifier for one tag in a compiled [`TagRegistry`](super::TagRegistry).
/// IDs are only meaningful within the registry that produced them.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct TagId(pub(crate) u32);

impl TagId {
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Shared read-only definition of one tag. Hierarchy is resolved when the
/// registry is built; runtime queries never parse strings.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct TagDefinition {
    pub id: TagId,
    pub parent: Option<TagId>,
}
