//! Shared, immutable gameplay effect registry.

use std::{collections::BTreeMap, sync::Arc};

use bevy::prelude::Resource;

use crate::{AttributeRegistry, TagRegistry};

use super::{builder::EffectRegistryBuilder, definition::EffectDefinition, id::EffectId};

#[derive(Clone, Debug, Default)]
pub(crate) struct EffectRegistryInner {
    pub(crate) attributes: AttributeRegistry,
    pub(crate) tags: TagRegistry,
    pub(crate) names: BTreeMap<String, EffectId>,
    pub(crate) name_by_id: Vec<String>,
    pub(crate) defs: Vec<EffectDefinition>,
}

/// Shared read-only gameplay effect definitions. Cheap to clone and usable as
/// a Bevy resource.
#[derive(Resource, Clone, Debug, Default)]
pub struct EffectRegistry {
    inner: Arc<EffectRegistryInner>,
}

impl EffectRegistry {
    pub fn builder(attributes: &AttributeRegistry, tags: &TagRegistry) -> EffectRegistryBuilder {
        EffectRegistryBuilder::new(attributes, tags)
    }

    pub(crate) fn from_inner(inner: EffectRegistryInner) -> Self {
        Self {
            inner: Arc::new(inner),
        }
    }

    pub(crate) fn inner(&self) -> &EffectRegistryInner {
        &self.inner
    }

    pub(crate) fn same_inner(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    pub fn id(&self, name: &str) -> Option<EffectId> {
        self.inner.names.get(name).copied()
    }

    pub fn effect_id(&self, name: &str) -> Option<EffectId> {
        self.id(name)
    }

    pub fn name(&self, id: EffectId) -> Option<&str> {
        self.inner.name_by_id.get(id.index()).map(String::as_str)
    }

    pub fn get(&self, id: EffectId) -> Option<&EffectDefinition> {
        self.inner.defs.get(id.index())
    }

    pub fn definition(&self, id: EffectId) -> Option<&EffectDefinition> {
        self.get(id)
    }

    pub fn len(&self) -> usize {
        self.inner.defs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.inner.defs.is_empty()
    }

    pub fn definitions(&self) -> &[EffectDefinition] {
        &self.inner.defs
    }

    pub fn iter(&self) -> impl Iterator<Item = &EffectDefinition> {
        self.inner.defs.iter()
    }

    pub fn attributes(&self) -> &AttributeRegistry {
        &self.inner.attributes
    }

    pub fn tags(&self) -> &TagRegistry {
        &self.inner.tags
    }
}
