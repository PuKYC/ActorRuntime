//! Validated Rust construction API for gameplay tags.

use std::collections::BTreeMap;

use thiserror::Error;

use super::{
    id::{TagDefinition, TagId},
    registry::{TagRegistry, TagRegistryInner},
};

#[derive(Clone, Debug, Eq, PartialEq, Error)]
#[error("{item}: {reason}")]
pub struct TagBuildError {
    item: String,
    reason: String,
}

impl TagBuildError {
    pub(crate) fn new(item: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            item: item.into(),
            reason: reason.into(),
        }
    }

    pub fn item(&self) -> &str {
        &self.item
    }
}

/// One explicit tag declaration. Dotted names automatically register missing
/// parent tags (`Damage.Magic.Fire` creates `Damage` and `Damage.Magic`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TagBuilder {
    name: String,
    parent: Option<String>,
}

impl TagBuilder {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            parent: None,
        }
    }

    /// Override the parent implied by dotted notation.
    pub fn parent(mut self, parent: impl Into<String>) -> Self {
        self.parent = Some(parent.into());
        self
    }

    pub fn build(self) -> TagRegistryBuilder {
        TagRegistryBuilder::new().define(self)
    }
}

/// Collects tag declarations and resolves the hierarchy once at build time.
#[derive(Clone, Debug, Default)]
pub struct TagRegistryBuilder {
    declarations: Vec<TagBuilder>,
}

impl TagRegistryBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Declare a tag; dotted segments automatically become parent tags.
    pub fn tag(mut self, name: impl Into<String>) -> Self {
        self.declarations.push(TagBuilder::new(name));
        self
    }

    /// Declare a tag with an explicit parent.
    pub fn tag_with_parent(mut self, name: impl Into<String>, parent: impl Into<String>) -> Self {
        self.declarations.push(TagBuilder::new(name).parent(parent));
        self
    }

    pub fn define(mut self, tag: TagBuilder) -> Self {
        self.declarations.push(tag);
        self
    }

    pub fn build(self) -> Result<TagRegistry, TagBuildError> {
        struct Entry {
            name: String,
            parent: Option<String>,
            explicit: bool,
        }

        fn valid_name(name: &str) -> Result<(), &'static str> {
            if name.is_empty() || name.trim() != name {
                return Err("tag name must not be empty or have surrounding whitespace");
            }
            if name.split('.').any(str::is_empty) {
                return Err("tag segments must not be empty");
            }
            Ok(())
        }

        let mut entries: Vec<Entry> = Vec::new();
        let mut index: BTreeMap<String, usize> = BTreeMap::new();

        fn ensure(
            name: &str,
            explicit_parent: Option<String>,
            explicit: bool,
            entries: &mut Vec<Entry>,
            index: &mut BTreeMap<String, usize>,
        ) -> Result<usize, TagBuildError> {
            valid_name(name).map_err(|reason| TagBuildError::new(name, reason))?;
            if let Some(&existing) = index.get(name) {
                let entry = &mut entries[existing];
                if explicit {
                    if entry.explicit {
                        return Err(TagBuildError::new(name, "duplicate tag declaration"));
                    }
                    entry.explicit = true;
                    if explicit_parent.is_some() {
                        entry.parent = explicit_parent;
                    }
                }
                return Ok(existing);
            }
            let derived_parent = if explicit_parent.is_some() {
                None
            } else {
                name.rsplit_once('.').map(|(parent, _)| parent.to_owned())
            };
            if let Some(parent) = derived_parent.as_deref() {
                // Auto-register the dotted prefix, which recursively registers
                // its own prefixes before the child is appended.
                ensure(parent, None, false, entries, index)?;
            }
            let parent = explicit_parent.or(derived_parent);
            let id = entries.len();
            entries.push(Entry {
                name: name.to_owned(),
                parent,
                explicit,
            });
            index.insert(name.to_owned(), id);
            Ok(id)
        }

        for declaration in self.declarations {
            ensure(
                &declaration.name,
                declaration.parent,
                true,
                &mut entries,
                &mut index,
            )?;
        }

        let mut names = BTreeMap::new();
        for (i, entry) in entries.iter().enumerate() {
            let id =
                TagId(u32::try_from(i).map_err(|_| {
                    TagBuildError::new(&entry.name, "too many tags for a 32-bit ID")
                })?);
            names.insert(entry.name.clone(), id);
        }
        let mut parent_ids = Vec::with_capacity(entries.len());
        for entry in &entries {
            let parent = entry
                .parent
                .as_deref()
                .map(|parent| {
                    names.get(parent).copied().ok_or_else(|| {
                        TagBuildError::new(&entry.name, format!("unknown parent tag {parent:?}"))
                    })
                })
                .transpose()?;
            parent_ids.push(parent);
        }

        let mut defs = Vec::with_capacity(entries.len());
        for (i, parent) in parent_ids.iter().copied().enumerate() {
            defs.push(TagDefinition {
                id: TagId(i as u32),
                parent,
            });
        }
        let mut ancestors = Vec::with_capacity(entries.len());
        for i in 0..defs.len() {
            let mut chain = Vec::new();
            let mut cursor = defs[i].parent;
            while let Some(current) = cursor {
                if current.index() == i || chain.contains(&current) {
                    return Err(TagBuildError::new(
                        &entries[i].name,
                        "tag hierarchy contains a cycle",
                    ));
                }
                chain.push(current);
                cursor = defs[current.index()].parent;
            }
            ancestors.push(chain);
        }

        Ok(TagRegistry::from_inner(TagRegistryInner {
            defs,
            names,
            ancestors,
        }))
    }
}
