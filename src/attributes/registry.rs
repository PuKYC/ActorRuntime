//! Shared, immutable attribute registry.

use std::{collections::BTreeMap, sync::Arc};

use bevy::prelude::Resource;

use super::{
    builder::AttributeRegistryBuilder,
    id::{AttributeDefinition, AttributeId},
};

#[derive(Clone, Debug, Default)]
pub(crate) struct AttributeRegistryInner {
    pub(crate) defs: Vec<AttributeDefinition>,
    pub(crate) names: BTreeMap<String, AttributeId>,
    pub(crate) names_by_id: Vec<String>,
    /// For each attribute, resources whose `max_attribute` references it.
    pub(crate) dependents: Vec<Vec<AttributeId>>,
}

/// Shared read-only attribute definitions compiled once. Cheap to clone; each
/// [`AttributeSet`](super::AttributeSet) keeps a shared reference to it. Also
/// usable as a Bevy resource.
#[derive(Resource, Clone, Debug, Default)]
pub struct AttributeRegistry {
    inner: Arc<AttributeRegistryInner>,
}

impl AttributeRegistry {
    pub fn builder() -> AttributeRegistryBuilder {
        AttributeRegistryBuilder::new()
    }

    pub(crate) fn from_inner(inner: AttributeRegistryInner) -> Self {
        Self {
            inner: Arc::new(inner),
        }
    }

    pub fn id(&self, name: &str) -> Option<AttributeId> {
        self.inner.names.get(name).copied()
    }

    /// Alias for [`id`](Self::id) for call sites that prefer an explicit noun.
    pub fn attribute_id(&self, name: &str) -> Option<AttributeId> {
        self.id(name)
    }

    pub fn get(&self, id: AttributeId) -> Option<&AttributeDefinition> {
        self.inner.defs.get(id.index())
    }

    pub fn definition(&self, id: AttributeId) -> Option<&AttributeDefinition> {
        self.get(id)
    }

    pub fn get_by_name(&self, name: &str) -> Option<&AttributeDefinition> {
        self.id(name).and_then(|id| self.get(id))
    }

    pub fn name(&self, id: AttributeId) -> Option<&str> {
        self.inner.names_by_id.get(id.index()).map(String::as_str)
    }

    pub fn len(&self) -> usize {
        self.inner.defs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.inner.defs.is_empty()
    }

    pub fn definitions(&self) -> &[AttributeDefinition] {
        &self.inner.defs
    }

    pub fn iter(&self) -> impl Iterator<Item = &AttributeDefinition> {
        self.inner.defs.iter()
    }

    pub(crate) fn definition_at(&self, index: usize) -> Option<&AttributeDefinition> {
        self.inner.defs.get(index)
    }

    pub(crate) fn dependents(&self, id: AttributeId) -> &[AttributeId] {
        self.inner
            .dependents
            .get(id.index())
            .map_or(&[], Vec::as_slice)
    }
}
