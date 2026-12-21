//! Per-entity runtime attribute state.

use bevy::prelude::Component;
use fixedbitset::FixedBitSet;

use crate::SourceToken;

use super::{
    AttributeDefinition, AttributeError, AttributeId, AttributeKind, AttributeModifier,
    AttributeRegistry,
    calculation::{clamp_value, combine_unclamped_sorted},
};

/// Stored values for one attribute. `base` is the input to the modifier
/// pipeline; `current` is the last settled result.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AttributeValue {
    pub base: f32,
    pub current: f32,
}

/// One settled change produced by [`AttributeSet::recalculate`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AttributeChange {
    pub attribute: AttributeId,
    pub previous: f32,
    pub current: f32,
}

/// Per-entity attribute container with modifiers and dirty tracking.
///
/// Mutations mark only affected attributes dirty (and resources whose
/// `max_attribute` points at a changed stat). Call [`recalculate`](Self::recalculate)
/// to settle changes; the Bevy plugin does this in `ActorSet::PostEffects` and
/// emits one merged [`AttributeChanged`](super::AttributeChanged) per changed
/// attribute per settlement.
#[derive(Component, Clone, Debug)]
pub struct AttributeSet {
    registry: AttributeRegistry,
    values: Vec<AttributeValue>,
    modifiers: Vec<AttributeModifier>,
    dirty: FixedBitSet,
}

fn modifier_order(modifier: &AttributeModifier) -> (u32, i16, u64) {
    (modifier.attribute.0, modifier.priority, modifier.source.0)
}

impl AttributeSet {
    /// Initialize every attribute from its registry default. Bounds and
    /// `max_attribute` caps are applied immediately.
    pub fn new(registry: &AttributeRegistry) -> Self {
        let len = registry.len();
        let values = registry
            .definitions()
            .iter()
            .map(|def| AttributeValue {
                base: def.default_value,
                current: def.default_value,
            })
            .collect();
        let mut set = Self {
            registry: registry.clone(),
            values,
            modifiers: Vec::new(),
            dirty: FixedBitSet::with_capacity(len),
        };
        for index in 0..len {
            set.dirty.insert(index);
        }
        set.recalculate();
        set
    }

    pub fn registry(&self) -> &AttributeRegistry {
        &self.registry
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn value(&self, attribute: AttributeId) -> Option<&AttributeValue> {
        self.values.get(attribute.index())
    }

    /// Last settled value. Mutations require [`recalculate`](Self::recalculate)
    /// before `get` reflects them.
    pub fn get(&self, attribute: AttributeId) -> f32 {
        self.values[attribute.index()].current
    }

    pub fn current(&self, attribute: AttributeId) -> f32 {
        self.get(attribute)
    }

    pub fn base(&self, attribute: AttributeId) -> f32 {
        self.values[attribute.index()].base
    }

    pub fn dirty(&self) -> &FixedBitSet {
        &self.dirty
    }

    /// Whether any attribute needs settlement.
    pub fn is_dirty(&self) -> bool {
        !self.dirty.is_clear()
    }

    pub fn modifiers(&self) -> &[AttributeModifier] {
        &self.modifiers
    }

    pub fn modifiers_for(
        &self,
        attribute: AttributeId,
    ) -> impl Iterator<Item = &AttributeModifier> {
        self.modifiers
            .iter()
            .filter(move |modifier| modifier.attribute == attribute)
    }

    /// Replace the base value. Rejects non-finite values.
    pub fn set_base(&mut self, attribute: AttributeId, value: f32) -> Result<(), AttributeError> {
        self.definition(attribute)?;
        if !value.is_finite() {
            return Err(AttributeError::NonFinite);
        }
        self.values[attribute.index()].base = value;
        self.mark_dirty(attribute);
        Ok(())
    }

    /// Consume a non-negative amount from a `Resource`, clamped on the next
    /// recalculation by its lower bound.
    pub fn consume(&mut self, attribute: AttributeId, amount: f32) -> Result<(), AttributeError> {
        let definition = *self.definition(attribute)?;
        if definition.kind != AttributeKind::Resource {
            return Err(AttributeError::NotResource(attribute));
        }
        if !amount.is_finite() || amount < 0.0 {
            return Err(AttributeError::InvalidAmount);
        }
        let next = self.values[attribute.index()].base - amount;
        if !next.is_finite() {
            return Err(AttributeError::NonFinite);
        }
        self.values[attribute.index()].base = next;
        self.mark_dirty(attribute);
        Ok(())
    }

    /// Restore a non-negative amount to a `Resource`, clamped on the next
    /// recalculation by its upper bound.
    pub fn restore(&mut self, attribute: AttributeId, amount: f32) -> Result<(), AttributeError> {
        let definition = *self.definition(attribute)?;
        if definition.kind != AttributeKind::Resource {
            return Err(AttributeError::NotResource(attribute));
        }
        if !amount.is_finite() || amount < 0.0 {
            return Err(AttributeError::InvalidAmount);
        }
        let next = self.values[attribute.index()].base + amount;
        if !next.is_finite() {
            return Err(AttributeError::NonFinite);
        }
        self.values[attribute.index()].base = next;
        self.mark_dirty(attribute);
        Ok(())
    }

    /// Add or replace a modifier. The pair `(source, attribute)` is unique:
    /// applying another modifier with the same pair replaces the old one.
    /// Removing a missing source is idempotent and reported as `false`.
    pub fn apply_modifier(&mut self, modifier: AttributeModifier) -> Result<(), AttributeError> {
        let definition = *self.definition(modifier.attribute)?;
        if definition.kind != AttributeKind::Stat {
            return Err(AttributeError::NotStat(modifier.attribute));
        }
        if !modifier.operation.valid() {
            return Err(AttributeError::NonFinite);
        }
        if let Some(existing) = self.modifiers.iter_mut().find(|candidate| {
            candidate.source == modifier.source && candidate.attribute == modifier.attribute
        }) {
            *existing = modifier;
        } else {
            self.modifiers.push(modifier);
        }
        self.modifiers.sort_by_key(modifier_order);
        self.mark_dirty(modifier.attribute);
        Ok(())
    }

    /// Remove all modifiers contributed by `source`. Returns whether any
    /// modifier was removed; removing an unknown source is a no-op.
    pub fn remove_source(&mut self, source: SourceToken) -> bool {
        let mut affected = FixedBitSet::with_capacity(self.values.len());
        let before = self.modifiers.len();
        self.modifiers.retain(|modifier| {
            if modifier.source == source {
                affected.insert(modifier.attribute.index());
                false
            } else {
                true
            }
        });
        let removed = self.modifiers.len() != before;
        if removed {
            for index in affected.ones() {
                let attribute = AttributeId(index as u32);
                self.mark_dirty(attribute);
            }
        }
        removed
    }

    /// Remove one `(source, attribute)` modifier.
    pub fn remove_modifier(&mut self, source: SourceToken, attribute: AttributeId) -> bool {
        let before = self.modifiers.len();
        self.modifiers
            .retain(|modifier| !(modifier.source == source && modifier.attribute == attribute));
        if self.modifiers.len() == before {
            return false;
        }
        self.mark_dirty(attribute);
        true
    }

    /// Recompute all dirty attributes and return each attribute's final
    /// previous/current pair once. Multiple mutations before this call are
    /// therefore merged into a single change. Dependents of changed caps are
    /// recalculated in the same settlement.
    pub fn recalculate(&mut self) -> Vec<AttributeChange> {
        let mut changes = Vec::new();
        if self.dirty.is_clear() {
            return changes;
        }
        // Visit only dirty attributes. A resource whose max_attribute is
        // still dirty is deferred until that stat settles in this pass.
        while let Some(index) = self.dirty.ones().find(|&index| {
            self.registry
                .definition_at(index)
                .and_then(|definition| definition.max_attribute)
                .is_none_or(|max_attribute| !self.dirty.contains(max_attribute.index()))
        }) {
            let attribute = AttributeId(index as u32);
            let definition = *self
                .registry
                .definition_at(index)
                .expect("attribute sets match their registry");
            let dynamic_max = definition
                .max_attribute
                .map(|max_attribute| self.values[max_attribute.index()].current);
            let previous = self.values[index].current;
            let (settled, persist_base) = if definition.kind == AttributeKind::Resource {
                // Resources are pools: consume/restore and clamping only.
                let raw = self.values[index].base;
                match clamp_value(&definition, raw, dynamic_max) {
                    Ok(settled) => (settled, Some(settled)),
                    Err(_) => {
                        self.dirty.remove(index);
                        continue;
                    }
                }
            } else {
                // Modifiers are stored sorted by (attribute, priority, source);
                // find this attribute's contiguous range without allocating.
                let start = self
                    .modifiers
                    .partition_point(|modifier| modifier.attribute < attribute);
                let end = start
                    + self.modifiers[start..]
                        .iter()
                        .take_while(|modifier| modifier.attribute == attribute)
                        .count();
                let raw = match combine_unclamped_sorted(
                    self.values[index].base,
                    &self.modifiers[start..end],
                ) {
                    Ok(raw) => raw,
                    Err(_) => {
                        self.dirty.remove(index);
                        continue;
                    }
                };
                match clamp_value(&definition, raw, dynamic_max) {
                    Ok(settled) => (settled, None),
                    Err(_) => {
                        self.dirty.remove(index);
                        continue;
                    }
                }
            };
            if let Some(base) = persist_base {
                self.values[index].base = base;
            }
            self.values[index].current = settled;
            self.dirty.remove(index);
            if previous != settled {
                changes.push(AttributeChange {
                    attribute,
                    previous,
                    current: settled,
                });
                for &dependent in self.registry.dependents(attribute) {
                    self.dirty.insert(dependent.index());
                }
            }
        }
        changes
    }

    fn definition(&self, attribute: AttributeId) -> Result<&AttributeDefinition, AttributeError> {
        self.registry
            .get(attribute)
            .ok_or(AttributeError::UnknownAttribute(attribute))
    }

    fn mark_dirty(&mut self, attribute: AttributeId) {
        if attribute.index() >= self.values.len() {
            return;
        }
        self.dirty.insert(attribute.index());
        for &dependent in self.registry.dependents(attribute) {
            self.dirty.insert(dependent.index());
        }
    }
}
