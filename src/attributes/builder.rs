//! Validated Rust construction API for attributes.

use std::collections::BTreeMap;

use thiserror::Error;

use super::{
    id::{AttributeDefinition, AttributeId, AttributeKind},
    registry::{AttributeRegistry, AttributeRegistryInner},
};

#[derive(Clone, Debug, Eq, PartialEq, Error)]
#[error("{item}: {reason}")]
pub struct AttributeBuildError {
    item: String,
    reason: String,
}

impl AttributeBuildError {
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

/// Declaration for one attribute. `max_attribute` is resolved by name when
/// the registry is built.
#[derive(Clone, Debug, PartialEq)]
pub struct AttributeBuilder {
    name: String,
    kind: AttributeKind,
    default_value: f32,
    min: Option<f32>,
    max: Option<f32>,
    max_attribute: Option<String>,
}

impl AttributeBuilder {
    pub fn new(name: impl Into<String>, kind: AttributeKind, default_value: f32) -> Self {
        Self {
            name: name.into(),
            kind,
            default_value,
            min: None,
            max: None,
            max_attribute: None,
        }
    }

    pub fn stat(name: impl Into<String>, default_value: f32) -> Self {
        Self::new(name, AttributeKind::Stat, default_value)
    }

    pub fn resource(name: impl Into<String>, default_value: f32) -> Self {
        Self::new(name, AttributeKind::Resource, default_value)
    }

    pub fn min(mut self, value: f32) -> Self {
        self.min = Some(value);
        self
    }

    pub fn max(mut self, value: f32) -> Self {
        self.max = Some(value);
        self
    }

    pub fn max_attribute(mut self, name: impl Into<String>) -> Self {
        self.max_attribute = Some(name.into());
        self
    }

    pub fn name(&self) -> &str {
        &self.name
    }
}

/// Collects attribute declarations and validates names, bounds, and dynamic
/// cap references during [`build`](Self::build).
#[derive(Clone, Debug, Default)]
pub struct AttributeRegistryBuilder {
    declarations: Vec<AttributeBuilder>,
}

impl AttributeRegistryBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn attribute(mut self, builder: AttributeBuilder) -> Self {
        self.declarations.push(builder);
        self
    }

    pub fn define(self, builder: AttributeBuilder) -> Self {
        self.attribute(builder)
    }

    pub fn stat(self, name: impl Into<String>, default_value: f32) -> Self {
        self.attribute(AttributeBuilder::stat(name, default_value))
    }

    pub fn resource(self, name: impl Into<String>, default_value: f32) -> Self {
        self.attribute(AttributeBuilder::resource(name, default_value))
    }

    pub fn build(self) -> Result<AttributeRegistry, AttributeBuildError> {
        let mut names = BTreeMap::new();
        let mut names_by_id = Vec::with_capacity(self.declarations.len());
        for (index, declaration) in self.declarations.iter().enumerate() {
            let name = declaration.name.as_str();
            if name.is_empty() || name.trim() != name {
                return Err(AttributeBuildError::new(
                    name,
                    "attribute name must not be empty or have surrounding whitespace",
                ));
            }
            if names.contains_key(name) {
                return Err(AttributeBuildError::new(name, "duplicate attribute name"));
            }
            let id = AttributeId(u32::try_from(index).map_err(|_| {
                AttributeBuildError::new(name, "too many attributes for a 32-bit ID")
            })?);
            names.insert(name.to_owned(), id);
            names_by_id.push(name.to_owned());
        }

        let mut defs = Vec::with_capacity(self.declarations.len());
        for (index, declaration) in self.declarations.iter().enumerate() {
            let name = declaration.name.as_str();
            let id = AttributeId(index as u32);
            if !declaration.default_value.is_finite() {
                return Err(AttributeBuildError::new(name, "default must be finite"));
            }
            if declaration.min.is_some_and(|v| !v.is_finite()) {
                return Err(AttributeBuildError::new(name, "min must be finite"));
            }
            if declaration.max.is_some_and(|v| !v.is_finite()) {
                return Err(AttributeBuildError::new(name, "max must be finite"));
            }
            if let (Some(min), Some(max)) = (declaration.min, declaration.max)
                && min > max
            {
                return Err(AttributeBuildError::new(
                    name,
                    "min must not be greater than max",
                ));
            }
            if declaration
                .min
                .is_some_and(|min| declaration.default_value < min)
            {
                return Err(AttributeBuildError::new(
                    name,
                    "default must not be less than min",
                ));
            }
            if declaration
                .max
                .is_some_and(|max| declaration.default_value > max)
            {
                return Err(AttributeBuildError::new(
                    name,
                    "default must not be greater than max",
                ));
            }
            let max_attribute = match declaration.max_attribute.as_deref() {
                Some(target) => {
                    if declaration.kind != AttributeKind::Resource {
                        return Err(AttributeBuildError::new(
                            name,
                            "only resource attributes may reference a max_attribute",
                        ));
                    }
                    let target_id = *names.get(target).ok_or_else(|| {
                        AttributeBuildError::new(name, format!("unknown max_attribute {target:?}"))
                    })?;
                    if target_id == id {
                        return Err(AttributeBuildError::new(
                            name,
                            "max_attribute must not reference the attribute itself",
                        ));
                    }
                    if self.declarations[target_id.index()].kind != AttributeKind::Stat {
                        return Err(AttributeBuildError::new(
                            name,
                            "max_attribute must reference a Stat attribute",
                        ));
                    }
                    Some(target_id)
                }
                None => None,
            };
            defs.push(AttributeDefinition {
                id,
                kind: declaration.kind,
                default_value: declaration.default_value,
                min: declaration.min,
                max: declaration.max,
                max_attribute,
            });
        }

        let mut dependents = vec![Vec::new(); defs.len()];
        for def in &defs {
            if let Some(target) = def.max_attribute {
                dependents[target.index()].push(def.id);
            }
        }

        Ok(AttributeRegistry::from_inner(AttributeRegistryInner {
            defs,
            names,
            names_by_id,
            dependents,
        }))
    }
}
