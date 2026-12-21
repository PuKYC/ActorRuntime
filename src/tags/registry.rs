//! Shared, immutable gameplay tag registry.

use std::{collections::BTreeMap, sync::Arc};

use bevy::prelude::Resource;

use super::{
    builder::TagRegistryBuilder,
    id::{TagDefinition, TagId},
};

#[derive(Clone, Debug, Default)]
pub(crate) struct TagRegistryInner {
    pub(crate) defs: Vec<TagDefinition>,
    pub(crate) names: BTreeMap<String, TagId>,
    /// Strict ancestors for each tag, nearest parent first.
    pub(crate) ancestors: Vec<Vec<TagId>>,
}

/// Shared read-only tag definitions compiled once and cheaply shared by every
/// [`TagSet`](super::TagSet). Also usable as a Bevy resource.
#[derive(Resource, Clone, Debug, Default)]
pub struct TagRegistry {
    inner: Arc<TagRegistryInner>,
}

impl TagRegistry {
    pub fn builder() -> TagRegistryBuilder {
        TagRegistryBuilder::new()
    }

    pub(crate) fn from_inner(inner: TagRegistryInner) -> Self {
        Self {
            inner: Arc::new(inner),
        }
    }

    pub fn id(&self, name: &str) -> Option<TagId> {
        self.inner.names.get(name).copied()
    }

    /// Alias for [`id`](Self::id) when the call site prefers an explicit noun.
    pub fn tag_id(&self, name: &str) -> Option<TagId> {
        self.id(name)
    }

    pub fn get(&self, id: TagId) -> Option<&TagDefinition> {
        self.inner.defs.get(id.index())
    }

    pub fn parent(&self, id: TagId) -> Option<TagId> {
        self.get(id).and_then(|def| def.parent)
    }

    pub fn len(&self) -> usize {
        self.inner.defs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.inner.defs.is_empty()
    }

    pub fn definitions(&self) -> &[TagDefinition] {
        &self.inner.defs
    }

    pub fn iter(&self) -> impl Iterator<Item = &TagDefinition> {
        self.inner.defs.iter()
    }

    /// Strict ancestors of `id`, nearest parent first.
    pub fn ancestors(&self, id: TagId) -> &[TagId] {
        self.inner
            .ancestors
            .get(id.index())
            .map_or(&[], Vec::as_slice)
    }

    /// Whether `ancestor` is a strict ancestor of `tag`.
    pub fn has_ancestor(&self, tag: TagId, ancestor: TagId) -> bool {
        self.ancestors(tag).contains(&ancestor)
    }

    pub(crate) fn ancestors_inner(&self, index: usize) -> &[TagId] {
        self.inner.ancestors.get(index).map_or(&[], Vec::as_slice)
    }
}
