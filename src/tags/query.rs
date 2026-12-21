//! Compiled tag queries. Build them once and reuse them for reads.

use fixedbitset::FixedBitSet;

use super::{TagId, TagRegistry, builder::TagBuildError};

/// A set of tag IDs used by `has_any`, `has_all`, and `has_none`.
///
/// Parent tags in the query match descendants already present in the
/// [`TagSet`](super::TagSet) because tag inheritance is materialized on the
/// set itself.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TagQuery {
    tags: FixedBitSet,
}

impl TagQuery {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_ids(ids: impl IntoIterator<Item = TagId>) -> Self {
        let mut query = Self::new();
        for id in ids {
            query.insert(id);
        }
        query
    }

    /// Resolve names in `registry`; unknown names are reported as build
    /// errors instead of failing later at query time.
    pub fn from_tags<I, S>(registry: &TagRegistry, names: I) -> Result<Self, TagBuildError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut query = Self::new();
        for name in names {
            let name = name.as_ref();
            match registry.id(name) {
                Some(id) => query.insert(id),
                None => {
                    return Err(TagBuildError::new(name, "unknown tag"));
                }
            }
        }
        Ok(query)
    }

    /// Builder-style insertion.
    pub fn with(mut self, tag: TagId) -> Self {
        self.insert(tag);
        self
    }

    /// Alias for [`with`](Self::with).
    pub fn tag(self, tag: TagId) -> Self {
        self.with(tag)
    }

    pub fn insert(&mut self, tag: TagId) {
        let index = tag.index();
        if index >= self.tags.len() {
            self.tags.grow(index + 1);
        }
        self.tags.insert(index);
    }

    pub fn contains(&self, tag: TagId) -> bool {
        let index = tag.index();
        index < self.tags.len() && self.tags.contains(index)
    }

    pub fn is_empty(&self) -> bool {
        self.tags.is_clear()
    }

    pub fn len(&self) -> usize {
        self.tags.count_ones(..)
    }

    pub(crate) fn ones(&self) -> impl Iterator<Item = usize> + '_ {
        self.tags.ones()
    }
}

impl FromIterator<TagId> for TagQuery {
    fn from_iter<T: IntoIterator<Item = TagId>>(iter: T) -> Self {
        Self::from_ids(iter)
    }
}
