//! Public read/restore representation of [`TagSet`] state.

use std::collections::HashSet;

use fixedbitset::FixedBitSet;

use crate::SourceToken;

use super::{TagId, TagQuery, TagRegistry, TagSet};
use crate::parts::RestoreError;

/// Tags contributed by one live source in persisted form.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TagContributionParts {
    pub source: SourceToken,
    pub tags: Vec<TagId>,
}

impl TagContributionParts {
    pub fn new(source: SourceToken, tags: impl IntoIterator<Item = TagId>) -> Self {
        Self {
            source,
            tags: tags.into_iter().collect(),
        }
    }
}

/// Independent, owned tag contribution state.
///
/// Contributions are kept in their original order. Restoring rebuilds
/// explicit and inherited bitsets and both reference-count tables from these
/// contributions; derived bits and counts are never trusted from the host.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub struct TagParts {
    pub contributions: Vec<TagContributionParts>,
}

impl TagParts {
    pub fn new() -> Self {
        Self::default()
    }
}

/// Read-only borrowed view of a [`TagSet`].
#[derive(Clone, Copy, Debug)]
pub struct TagSetView<'a> {
    set: &'a TagSet,
}

impl<'a> TagSetView<'a> {
    pub fn registry(&self) -> &'a TagRegistry {
        self.set.registry()
    }

    pub fn has(&self, tag: TagId) -> bool {
        self.set.has(tag)
    }

    pub fn has_exact(&self, tag: TagId) -> bool {
        self.set.has_exact(tag)
    }

    pub fn has_any(&self, query: &TagQuery) -> bool {
        self.set.has_any(query)
    }

    pub fn has_all(&self, query: &TagQuery) -> bool {
        self.set.has_all(query)
    }

    pub fn has_none(&self, query: &TagQuery) -> bool {
        self.set.has_none(query)
    }

    pub fn sources(&self) -> &'a [super::TagContribution] {
        self.set.sources()
    }

    pub fn explicit_bits(&self) -> &'a FixedBitSet {
        self.set.explicit_bits()
    }

    pub fn inherited_bits(&self) -> &'a FixedBitSet {
        self.set.inherited_bits()
    }

    pub fn to_parts(&self) -> TagParts {
        self.set.to_parts()
    }
}

impl TagSet {
    /// Borrow a lightweight read-only view for inspection and custom encoding.
    pub fn view(&self) -> TagSetView<'_> {
        TagSetView { set: self }
    }

    /// Non-consuming export of the complete logical tag state.
    pub fn to_parts(&self) -> TagParts {
        TagParts {
            contributions: self
                .sources()
                .iter()
                .map(|contribution| TagContributionParts {
                    source: contribution.source,
                    tags: contribution.tags.to_vec(),
                })
                .collect(),
        }
    }

    /// Consuming export of the complete logical tag state.
    pub fn into_parts(self) -> TagParts {
        self.to_parts()
    }

    /// Validate `parts` against `registry` and reconstruct a `TagSet`.
    ///
    /// The logical state is the set of `(source, tag)` contributions. Bits
    /// and reference counts are rebuilt deterministically; no events or
    /// side effects are produced.
    pub fn from_parts(registry: &TagRegistry, parts: TagParts) -> Result<Self, RestoreError> {
        let len = registry.len();
        let mut seen_sources = HashSet::with_capacity(parts.contributions.len());
        let mut set = Self::new(registry);
        for (position, contribution) in parts.contributions.into_iter().enumerate() {
            if !seen_sources.insert(contribution.source) {
                return Err(RestoreError::tag(
                    None,
                    format!("contributions[{position}].source"),
                    format!("duplicate source token {}", contribution.source.0),
                ));
            }
            if contribution.tags.is_empty() {
                return Err(RestoreError::tag(
                    None,
                    format!("contributions[{position}].tags"),
                    "a contribution must contain at least one tag",
                ));
            }
            for (tag_position, tag) in contribution.tags.into_iter().enumerate() {
                if tag.index() >= len {
                    return Err(RestoreError::tag(
                        Some(tag),
                        format!("contributions[{position}].tags[{tag_position}]"),
                        "tag is not in this registry",
                    ));
                }
                if !set.grant(contribution.source, tag) {
                    return Err(RestoreError::tag(
                        Some(tag),
                        format!("contributions[{position}].tags[{tag_position}]"),
                        format!("duplicate tag for source {}", contribution.source.0),
                    ));
                }
            }
        }

        Ok(set)
    }
}
