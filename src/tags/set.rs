//! Per-entity runtime tag state with multi-source contribution tracking.

use bevy::prelude::Component;
use fixedbitset::FixedBitSet;

use crate::SourceToken;

use super::{TagId, TagQuery, TagRegistry};

/// Tags contributed by one live source. Removing the source withdraws exactly
/// these contributions; overlapping sources keep their own tags alive.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TagContribution {
    pub source: SourceToken,
    pub tags: Vec<TagId>,
}

/// Per-entity explicit and inherited gameplay tags.
///
/// A tag granted by two sources stays present until both sources are removed.
/// Repeated `grant` calls for the same source and tag are idempotent. `has`
/// includes ancestors materialized into `inherited`; `has_exact` checks only
/// explicitly granted tags.
#[derive(Component, Clone, Debug)]
pub struct TagSet {
    registry: TagRegistry,
    explicit: FixedBitSet,
    inherited: FixedBitSet,
    explicit_counts: Vec<u32>,
    inherited_counts: Vec<u32>,
    sources: Vec<TagContribution>,
}

impl TagSet {
    pub fn new(registry: &TagRegistry) -> Self {
        let len = registry.len();
        Self {
            registry: registry.clone(),
            explicit: FixedBitSet::with_capacity(len),
            inherited: FixedBitSet::with_capacity(len),
            explicit_counts: vec![0; len],
            inherited_counts: vec![0; len],
            sources: Vec::new(),
        }
    }

    pub fn with_tags(
        registry: &TagRegistry,
        source: SourceToken,
        tags: impl IntoIterator<Item = TagId>,
    ) -> Self {
        let mut set = Self::new(registry);
        for tag in tags {
            set.grant(source, tag);
        }
        set
    }

    pub fn registry(&self) -> &TagRegistry {
        &self.registry
    }

    pub fn has(&self, tag: TagId) -> bool {
        let index = tag.index();
        index < self.explicit.len()
            && (self.explicit.contains(index) || self.inherited.contains(index))
    }

    pub fn has_exact(&self, tag: TagId) -> bool {
        let index = tag.index();
        index < self.explicit.len() && self.explicit.contains(index)
    }

    pub fn has_any(&self, query: &TagQuery) -> bool {
        query.ones().any(|index| self.has_index(index))
    }

    pub fn has_all(&self, query: &TagQuery) -> bool {
        query.ones().all(|index| self.has_index(index))
    }

    pub fn has_none(&self, query: &TagQuery) -> bool {
        !self.has_any(query)
    }

    fn has_index(&self, index: usize) -> bool {
        index < self.explicit.len()
            && (self.explicit.contains(index) || self.inherited.contains(index))
    }

    /// Grant `tag` from `source`. Returns `true` when this adds a new
    /// contribution; repeated grants from the same source are idempotent.
    pub fn grant(&mut self, source: SourceToken, tag: TagId) -> bool {
        let index = tag.index();
        if index >= self.explicit_counts.len() {
            return false;
        }
        let position = match self.sources.iter().position(|entry| entry.source == source) {
            Some(position) => position,
            None => {
                self.sources.push(TagContribution {
                    source,
                    tags: Vec::new(),
                });
                self.sources.len() - 1
            }
        };
        if self.sources[position].tags.contains(&tag) {
            return false;
        }
        self.sources[position].tags.push(tag);

        self.explicit_counts[index] += 1;
        if self.explicit_counts[index] == 1 {
            self.explicit.insert(index);
        }
        let ancestors = self.registry.ancestors_inner(index).to_vec();
        for ancestor in ancestors {
            let ancestor_index = ancestor.index();
            self.inherited_counts[ancestor_index] += 1;
            if self.inherited_counts[ancestor_index] == 1 {
                self.inherited.insert(ancestor_index);
            }
        }
        true
    }

    /// Remove every tag contributed by `source`. Idempotent when the source is
    /// absent. Returns `true` when something was removed.
    pub fn remove_source(&mut self, source: SourceToken) -> bool {
        let Some(position) = self.sources.iter().position(|entry| entry.source == source) else {
            return false;
        };
        let contribution = self.sources.remove(position);
        for tag in contribution.tags {
            self.withdraw_explicit(tag.index());
        }
        true
    }

    /// Remove one specific tag from `source`, keeping its other tags.
    pub fn remove_tag(&mut self, source: SourceToken, tag: TagId) -> bool {
        let index = tag.index();
        if index >= self.explicit_counts.len() {
            return false;
        }
        let Some(position) = self.sources.iter().position(|entry| entry.source == source) else {
            return false;
        };
        let Some(tag_position) = self.sources[position]
            .tags
            .iter()
            .position(|&candidate| candidate == tag)
        else {
            return false;
        };
        self.sources[position].tags.remove(tag_position);
        if self.sources[position].tags.is_empty() {
            self.sources.remove(position);
        }
        self.withdraw_explicit(index);
        true
    }

    fn withdraw_explicit(&mut self, index: usize) {
        if self.explicit_counts[index] > 0 {
            self.explicit_counts[index] -= 1;
            if self.explicit_counts[index] == 0 {
                self.explicit.remove(index);
            }
        }
        let ancestors = self.registry.ancestors_inner(index).to_vec();
        for ancestor in ancestors {
            let ancestor_index = ancestor.index();
            if self.inherited_counts[ancestor_index] > 0 {
                self.inherited_counts[ancestor_index] -= 1;
                if self.inherited_counts[ancestor_index] == 0 {
                    self.inherited.remove(ancestor_index);
                }
            }
        }
    }

    pub fn sources(&self) -> &[TagContribution] {
        &self.sources
    }

    /// Direct view of explicit tag bits, indexed by `TagId::index()`.
    pub fn explicit_bits(&self) -> &FixedBitSet {
        &self.explicit
    }

    /// Direct view of inherited ancestor tag bits.
    pub fn inherited_bits(&self) -> &FixedBitSet {
        &self.inherited
    }
}
