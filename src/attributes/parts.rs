//! Public read/restore representation of [`AttributeSet`] state.

use std::collections::HashSet;

use fixedbitset::FixedBitSet;
use smallvec::SmallVec;

use crate::SourceToken;

use super::{
    AttributeId, AttributeKind, AttributeModifier, AttributeRegistry, AttributeSet, AttributeValue,
    ModifierOp,
    calculation::{clamp_value, combine_unclamped_sorted},
};
use crate::parts::RestoreError;

/// One attribute's persisted runtime value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AttributeValueParts {
    pub id: AttributeId,
    /// Pending or settled base value.
    pub base: f32,
    /// Cached settled value. `None` means the restored set recomputes this
    /// value from the definition, base, and modifiers.
    pub current: Option<f32>,
}

impl AttributeValueParts {
    pub const fn new(id: AttributeId, base: f32, current: Option<f32>) -> Self {
        Self { id, base, current }
    }
}

/// One reversible modifier contribution.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AttributeModifierParts {
    pub source: SourceToken,
    pub attribute: AttributeId,
    pub operation: ModifierOp,
    pub priority: i16,
}

impl AttributeModifierParts {
    pub fn new(source: SourceToken, attribute: AttributeId, operation: ModifierOp) -> Self {
        Self {
            source,
            attribute,
            operation,
            priority: 0,
        }
    }

    pub const fn priority(mut self, priority: i16) -> Self {
        self.priority = priority;
        self
    }
}

impl From<AttributeModifier> for AttributeModifierParts {
    fn from(modifier: AttributeModifier) -> Self {
        Self {
            source: modifier.source,
            attribute: modifier.attribute,
            operation: modifier.operation,
            priority: modifier.priority,
        }
    }
}

impl From<AttributeModifierParts> for AttributeModifier {
    fn from(parts: AttributeModifierParts) -> Self {
        Self {
            source: parts.source,
            attribute: parts.attribute,
            operation: parts.operation,
            priority: parts.priority,
        }
    }
}

/// Independent, owned attribute state suitable for host persistence.
///
/// `values` contains exactly one entry per attribute in the registry, in
/// registry order after a round-trip. `modifiers` is sorted canonically by
/// `(attribute, priority, source)`. `dirty` records attributes whose deferred
/// settlement has not run yet; restoring preserves that pending semantics and
/// never settles implicitly.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct AttributeParts {
    pub values: Vec<AttributeValueParts>,
    pub modifiers: Vec<AttributeModifierParts>,
    pub dirty: Vec<AttributeId>,
}

impl AttributeParts {
    pub fn new() -> Self {
        Self::default()
    }
}

/// Read-only borrowed view of an [`AttributeSet`].
#[derive(Clone, Copy, Debug)]
pub struct AttributeView<'a> {
    set: &'a AttributeSet,
}

impl<'a> AttributeView<'a> {
    pub fn registry(&self) -> &'a AttributeRegistry {
        &self.set.registry
    }

    pub fn len(&self) -> usize {
        self.set.len()
    }

    pub fn is_empty(&self) -> bool {
        self.set.is_empty()
    }

    pub fn value(&self, attribute: AttributeId) -> Option<&'a AttributeValue> {
        self.set.value(attribute)
    }

    pub fn get(&self, attribute: AttributeId) -> f32 {
        self.set.get(attribute)
    }

    pub fn base(&self, attribute: AttributeId) -> f32 {
        self.set.base(attribute)
    }

    pub fn modifiers(&self) -> &'a [AttributeModifier] {
        self.set.modifiers()
    }

    pub fn modifiers_for(
        &self,
        attribute: AttributeId,
    ) -> impl Iterator<Item = &'a AttributeModifier> {
        self.set.modifiers_for(attribute)
    }

    pub fn is_dirty(&self) -> bool {
        self.set.is_dirty()
    }

    pub fn dirty_ids(&self) -> impl Iterator<Item = AttributeId> + 'a {
        self.set
            .dirty()
            .ones()
            .map(|index| AttributeId::from_raw(index as u32))
    }

    pub fn to_parts(&self) -> AttributeParts {
        self.set.to_parts()
    }
}

impl AttributeSet {
    /// Borrow a lightweight read-only view for inspection and custom encoding.
    pub fn view(&self) -> AttributeView<'_> {
        AttributeView { set: self }
    }

    /// Non-consuming export of the complete logical attribute state.
    pub fn to_parts(&self) -> AttributeParts {
        let values = self
            .values
            .iter()
            .enumerate()
            .map(|(index, value)| AttributeValueParts {
                id: AttributeId::from_raw(index as u32),
                base: value.base,
                current: Some(value.current),
            })
            .collect();
        let modifiers = self
            .modifiers
            .iter()
            .copied()
            .map(AttributeModifierParts::from)
            .collect();
        let dirty = self
            .dirty
            .ones()
            .map(|index| AttributeId::from_raw(index as u32))
            .collect();
        AttributeParts {
            values,
            modifiers,
            dirty,
        }
    }

    /// Consuming export; equivalent to [`to_parts`](Self::to_parts) because
    /// the parts are an independent owned value.
    pub fn into_parts(self) -> AttributeParts {
        self.to_parts()
    }

    /// Validate `parts` against `registry` and reconstruct an `AttributeSet`.
    ///
    /// Derived `current` values are verified bit-exactly for clean attributes
    /// and recomputed from the definition when `current` is omitted. Dirty
    /// caches must respect settled bounds, and a dirty cap must include its
    /// dependent resources in `dirty`. Restoration triggers no settlement
    /// or change event.
    pub fn from_parts(
        registry: &AttributeRegistry,
        parts: AttributeParts,
    ) -> Result<Self, RestoreError> {
        let len = registry.len();
        if parts.values.len() != len {
            return Err(RestoreError::attribute(
                None,
                "values",
                format!(
                    "expected {len} attribute values, found {}",
                    parts.values.len()
                ),
            ));
        }

        // Reuse the set's two bitsets for validation. With exactly `len`
        // distinct in-range IDs, every slot is initialized once.
        let mut seen = FixedBitSet::with_capacity(len);
        let mut missing_current = FixedBitSet::with_capacity(len);
        let mut values = vec![
            AttributeValue {
                base: 0.0,
                current: 0.0
            };
            len
        ];
        for (position, part) in parts.values.into_iter().enumerate() {
            let index = part.id.index();
            if index >= len {
                return Err(RestoreError::attribute(
                    Some(part.id),
                    format!("values[{position}]"),
                    "attribute is not in this registry",
                ));
            }
            if seen.put(index) {
                return Err(RestoreError::attribute(
                    Some(part.id),
                    format!("values[{position}]"),
                    "duplicate attribute value",
                ));
            }
            if !part.base.is_finite() {
                return Err(RestoreError::attribute(
                    Some(part.id),
                    format!("values[{position}].base"),
                    "base value must be finite",
                ));
            }
            if part.current.is_some_and(|current| !current.is_finite()) {
                return Err(RestoreError::attribute(
                    Some(part.id),
                    format!("values[{position}].current"),
                    "current value must be finite",
                ));
            }
            if part.current.is_none() {
                missing_current.insert(index);
            }
            values[index] = AttributeValue {
                base: part.base,
                current: part.current.unwrap_or_default(),
            };
        }

        let mut modifiers: SmallVec<[AttributeModifier; 2]> =
            SmallVec::with_capacity(parts.modifiers.len());
        let mut seen_modifier_keys = HashSet::with_capacity(parts.modifiers.len());
        for (position, part) in parts.modifiers.into_iter().enumerate() {
            let definition = registry.get(part.attribute).ok_or_else(|| {
                RestoreError::attribute(
                    Some(part.attribute),
                    format!("modifiers[{position}].attribute"),
                    "attribute is not in this registry",
                )
            })?;
            if definition.kind != AttributeKind::Stat {
                return Err(RestoreError::attribute(
                    Some(part.attribute),
                    format!("modifiers[{position}].attribute"),
                    "modifiers may only target stat attributes",
                ));
            }
            if !part.operation.valid() {
                return Err(RestoreError::attribute(
                    Some(part.attribute),
                    format!("modifiers[{position}].operation"),
                    "modifier operand must be finite",
                ));
            }
            let key = (part.source, part.attribute);
            if !seen_modifier_keys.insert(key) {
                return Err(RestoreError::attribute(
                    Some(part.attribute),
                    format!("modifiers[{position}]"),
                    format!(
                        "duplicate modifier for source {} and attribute {:?}",
                        part.source.0, part.attribute
                    ),
                ));
            }
            modifiers.push(part.into());
        }
        super::set::sort_modifiers(&mut modifiers);

        let mut dirty = seen;
        dirty.clear();
        for (position, id) in parts.dirty.into_iter().enumerate() {
            let index = id.index();
            if index >= len {
                return Err(RestoreError::attribute(
                    Some(id),
                    format!("dirty[{position}]"),
                    "attribute is not in this registry",
                ));
            }
            if dirty.put(index) {
                return Err(RestoreError::attribute(
                    Some(id),
                    format!("dirty[{position}]"),
                    "duplicate dirty attribute",
                ));
            }
        }
        // A resource may precede its cap in registry order.
        let definitions = registry.definitions();
        for definition in definitions
            .iter()
            .filter(|d| d.kind == AttributeKind::Stat)
            .chain(
                definitions
                    .iter()
                    .filter(|d| d.kind == AttributeKind::Resource),
            )
        {
            let id = definition.id;
            let index = id.index();
            let value = values[index];
            let pending = dirty.contains(index);
            if !pending
                && definition
                    .max_attribute
                    .is_some_and(|max| dirty.contains(max.index()))
            {
                return Err(RestoreError::attribute(
                    Some(id),
                    "dirty",
                    "resource must be dirty when its maximum is dirty",
                ));
            }
            let dynamic_max = definition
                .max_attribute
                .map(|max| values[max.index()].current);
            let missing = missing_current.contains(index);
            // Pending inputs may differ from the last settled value.
            let computed = match definition.kind {
                _ if pending && !missing => clamp_value(definition, value.current, dynamic_max),
                AttributeKind::Resource => clamp_value(definition, value.base, dynamic_max),
                AttributeKind::Stat => {
                    let start = modifiers.partition_point(|m| m.attribute < id);
                    let end = start
                        + modifiers[start..]
                            .iter()
                            .take_while(|m| m.attribute == id)
                            .count();
                    combine_unclamped_sorted(value.base, &modifiers[start..end])
                        .and_then(|raw| clamp_value(definition, raw, dynamic_max))
                }
            }
            .map_err(|error| {
                RestoreError::attribute(
                    Some(id),
                    "values",
                    format!("cannot derive current value: {error}"),
                )
            })?;
            if !missing && value.current.to_bits() != computed.to_bits() {
                return Err(RestoreError::attribute(
                    Some(id),
                    "values.current",
                    if pending {
                        "dirty current is outside settled bounds"
                    } else {
                        "clean current does not match derived value"
                    },
                ));
            }
            values[index].current = computed;
            if !pending
                && definition.kind == AttributeKind::Resource
                && value.base.to_bits() != computed.to_bits()
            {
                return Err(RestoreError::attribute(
                    Some(id),
                    "values.base",
                    "clean resource base must equal its settled current",
                ));
            }
        }

        missing_current.clear();
        Ok(Self {
            registry: registry.clone(),
            values,
            modifiers,
            dirty,
            dirty_scratch: missing_current,
        })
    }
}
