//! Gameplay tags: shared hierarchical definitions and per-entity multi-source
//! tag state. All name resolution happens at build time; runtime operations
//! are bit/index lookups with no string handling.

pub mod builder;
pub mod id;
pub mod parts;
pub mod plugin;
pub mod query;
pub mod registry;
pub mod set;

pub use builder::{TagBuildError, TagBuilder, TagRegistryBuilder};
pub use id::{TagDefinition, TagId};
pub use parts::{TagContributionParts, TagParts, TagSetView};
pub use plugin::{TagPlugin, TagsPlugin};
pub use query::TagQuery;
pub use registry::TagRegistry;
pub use set::{TagContribution, TagSet};
