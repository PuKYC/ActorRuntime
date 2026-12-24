//! Public Parts for permission sources and runtime ID allocators.

use super::{PermissionSource, SourceToken, SourceTokenAllocator};
use crate::parts::RestoreError;

/// One permission source in a [`PermissionParts`] snapshot.
#[derive(Clone, Debug, PartialEq)]
pub struct PermissionSourceParts {
    pub token: SourceToken,
    pub source: PermissionSource,
}

impl PermissionSourceParts {
    pub fn new(token: SourceToken, source: PermissionSource) -> Self {
        Self { token, source }
    }
}

/// Independent permission-source state owned by one actor.
///
/// Only explicit runtime sources are stored. The immutable archetype base
/// source is supplied by the restored [`ActorRuntime`](crate::ActorRuntime),
/// and derived `MovementModifiers` / permission views are recalculated.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct PermissionParts {
    pub sources: Vec<PermissionSourceParts>,
}

impl PermissionParts {
    pub fn new() -> Self {
        Self::default()
    }

    /// Validate the explicit sources independently of the archetype and active chart.
    pub fn validate(&self, runtime: &crate::ActorRuntime) -> Result<(), RestoreError> {
        self.clone().into_sources(runtime).map(drop)
    }

    pub(crate) fn into_sources(
        self,
        runtime: &crate::ActorRuntime,
    ) -> Result<std::collections::BTreeMap<SourceToken, PermissionSource>, RestoreError> {
        let mut sources = std::collections::BTreeMap::new();
        for (index, s) in self.sources.into_iter().enumerate() {
            runtime
                .validate_source(&s.source)
                .map_err(|why| RestoreError::permission(None, format!("sources[{index}]"), why))?;
            if sources.insert(s.token, s.source).is_some() {
                return Err(RestoreError::permission(
                    None,
                    format!("sources[{index}].token"),
                    "duplicate token",
                ));
            }
        }
        Ok(sources)
    }
}

/// State of a [`SourceTokenAllocator`] namespace.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SourceAllocatorParts {
    pub next: u64,
    pub end: u64,
}

impl SourceAllocatorParts {
    pub const fn new(next: u64, end: u64) -> Self {
        Self { next, end }
    }
}

/// Alias retained for callers using the more explicit name.
pub type SourceTokenAllocatorParts = SourceAllocatorParts;

impl SourceTokenAllocator {
    pub fn into_parts(self) -> SourceAllocatorParts {
        self.to_parts()
    }
    pub fn to_parts(&self) -> SourceAllocatorParts {
        SourceAllocatorParts {
            next: self.next,
            end: self.end,
        }
    }

    /// Construct an allocator from saved state.
    ///
    /// The range must be a valid half-open `[next, end)` namespace. Use
    /// [`restore_parts`](Self::restore_parts) when restoring into an existing
    /// plugin allocator to preserve monotonic non-reuse guarantees.
    pub fn from_parts(parts: SourceAllocatorParts) -> Result<Self, RestoreError> {
        if parts.next > parts.end {
            return Err(RestoreError::allocator(
                "source_token_allocator",
                format!("next {} exceeds end {}", parts.next, parts.end),
            ));
        }
        Ok(Self {
            next: parts.next,
            end: parts.end,
        })
    }

    /// Restore into an existing allocator, refusing to move its namespace or
    /// reuse tokens that have already been issued.
    pub fn restore_parts(&mut self, parts: SourceAllocatorParts) -> Result<(), RestoreError> {
        let restored = Self::from_parts(parts)?;
        if restored.end != self.end {
            return Err(RestoreError::allocator(
                "source_token_allocator.end",
                format!(
                    "restored namespace end {} does not match reserved end {}",
                    restored.end, self.end
                ),
            ));
        }
        if restored.next < self.next {
            return Err(RestoreError::allocator(
                "source_token_allocator.next",
                format!(
                    "restored next {} would reuse tokens already issued up to {}",
                    restored.next, self.next
                ),
            ));
        }
        *self = restored;
        Ok(())
    }

    pub const fn next(&self) -> u64 {
        self.next
    }

    pub const fn end(&self) -> u64 {
        self.end
    }
}

/// State of the host-owned [`ExtensionIdAllocator`](crate::ExtensionIdAllocator).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExtensionIdAllocatorParts {
    pub next_producer: u32,
    pub next_source_token: u64,
}

impl ExtensionIdAllocatorParts {
    pub const fn new(next_producer: u32, next_source_token: u64) -> Self {
        Self {
            next_producer,
            next_source_token,
        }
    }
}

/// State of an [`ActorProducer`](crate::ActorProducer) sequence counter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ActorProducerParts {
    pub id: u32,
    pub sequence: u64,
}

impl ActorProducerParts {
    pub const fn new(id: u32, sequence: u64) -> Self {
        Self { id, sequence }
    }
}
