//! Per-entity runtime attribute state.

use bevy::prelude::Component;
use fixedbitset::FixedBitSet;
use smallvec::SmallVec;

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
    pub(super) registry: AttributeRegistry,
    pub(super) values: Vec<AttributeValue>,
    pub(super) modifiers: SmallVec<[AttributeModifier; 2]>,
    pub(super) dirty: FixedBitSet,
    /// Reusable snapshot used while settling dirty bits so `self.dirty` can
    /// receive resource dependents without cloning per settlement.
    pub(super) dirty_scratch: FixedBitSet,
}

fn modifier_order(modifier: &AttributeModifier) -> (u32, i16, u64) {
    (modifier.attribute.0, modifier.priority, modifier.source.0)
}

pub(super) fn sort_modifiers(modifiers: &mut [AttributeModifier]) {
    modifiers.sort_unstable_by_key(modifier_order);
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
            modifiers: SmallVec::new(),
            dirty: FixedBitSet::with_capacity(len),
            dirty_scratch: FixedBitSet::with_capacity(len),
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

    /// Consume a non-negative amount from a `Resource`.
    ///
    /// Resource pool updates are deferred and batched: `base` accumulates the
    /// delta and bounds (including `max_attribute`) are applied once by
    /// [`recalculate`](Self::recalculate). `consume` and `restore` in the same
    /// settlement therefore combine before clamping, and a negative pending
    /// pool is clamped at settlement rather than rejected here. Use
    /// [`try_consume`](Self::try_consume) when the caller must know whether the
    /// resource can pay before spending, or settle between operations when
    /// ordered immediate clamping is required.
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

    /// Restore a non-negative amount to a `Resource`.
    ///
    /// Like [`consume`](Self::consume), restoration is added to pending `base`
    /// and clamped only at [`recalculate`](Self::recalculate); overflow above
    /// the current cap is not discarded until settlement.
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

    /// Atomically check whether a `Resource` can pay `amount`, then consume it.
    ///
    /// The pending pool is first clamped to its effective bounds using the
    /// current settled value of a `max_attribute` stat. `amount` must not exceed
    /// the clamped value above the resource's lower bound: its explicit `min`,
    /// or `0.0` when no lower bound is configured. On success the clamped
    /// value minus `amount` becomes the pending `base` and the attribute is
    /// marked dirty for the next settlement. On failure nothing changes and
    /// [`AttributeError::InsufficientResource`] is returned. Non-resource
    /// attributes and negative/non-finite amounts are rejected as in
    /// [`consume`](Self::consume).
    ///
    /// Because the cap is the current settled value, call
    /// [`recalculate`](Self::recalculate) first when a pending
    /// `max_attribute` change should affect whether this consumption is
    /// affordable.
    pub fn try_consume(
        &mut self,
        attribute: AttributeId,
        amount: f32,
    ) -> Result<(), AttributeError> {
        let definition = *self.definition(attribute)?;
        if definition.kind != AttributeKind::Resource {
            return Err(AttributeError::NotResource(attribute));
        }
        if !amount.is_finite() || amount < 0.0 {
            return Err(AttributeError::InvalidAmount);
        }
        let dynamic_max = definition
            .max_attribute
            .map(|max_attribute| self.values[max_attribute.index()].current);
        let settled = clamp_value(
            &definition,
            self.values[attribute.index()].base,
            dynamic_max,
        )?;
        let floor = definition.min.unwrap_or(0.0);
        let available = (settled - floor).max(0.0);
        if amount > available {
            return Err(AttributeError::InsufficientResource(attribute));
        }
        let next = settled - amount;
        if !next.is_finite() {
            return Err(AttributeError::NonFinite);
        }
        self.values[attribute.index()].base = next;
        self.mark_dirty(attribute);
        Ok(())
    }

    /// Atomically check and consume several `Resource` costs.
    ///
    /// Every entry is validated and the combined cost per attribute is checked
    /// against the pending clamped pool before any write occurs, using the same
    /// rules as [`try_consume`](Self::try_consume). If any entry fails, no
    /// attribute is modified. Duplicate attributes are summed together.
    pub fn try_consume_batch(
        &mut self,
        costs: &[(AttributeId, f32)],
    ) -> Result<(), AttributeError> {
        if costs.is_empty() {
            return Ok(());
        }
        let mut totals: SmallVec<[(AttributeId, f32); 4]> = SmallVec::new();
        for &(attribute, amount) in costs {
            let definition = *self.definition(attribute)?;
            if definition.kind != AttributeKind::Resource {
                return Err(AttributeError::NotResource(attribute));
            }
            if !amount.is_finite() || amount < 0.0 {
                return Err(AttributeError::InvalidAmount);
            }
            if let Some((_, total)) = totals
                .iter_mut()
                .find(|(existing, _)| *existing == attribute)
            {
                *total += amount;
                if !total.is_finite() {
                    return Err(AttributeError::NonFinite);
                }
            } else {
                totals.push((attribute, amount));
            }
        }

        let mut writes: SmallVec<[(AttributeId, f32); 4]> = SmallVec::new();
        for &(attribute, amount) in &totals {
            let definition = *self.definition(attribute)?;
            let dynamic_max = definition
                .max_attribute
                .map(|max_attribute| self.values[max_attribute.index()].current);
            let settled = clamp_value(
                &definition,
                self.values[attribute.index()].base,
                dynamic_max,
            )?;
            let floor = definition.min.unwrap_or(0.0);
            let available = (settled - floor).max(0.0);
            if amount > available {
                return Err(AttributeError::InsufficientResource(attribute));
            }
            let next = settled - amount;
            if !next.is_finite() {
                return Err(AttributeError::NonFinite);
            }
            writes.push((attribute, next));
        }

        for (attribute, next) in writes {
            self.values[attribute.index()].base = next;
            self.mark_dirty(attribute);
        }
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
        self.modifiers.sort_unstable_by_key(modifier_order);
        self.mark_dirty(modifier.attribute);
        Ok(())
    }

    /// Remove all modifiers contributed by `source`. Returns whether any
    /// modifier was removed; removing an unknown source is a no-op.
    pub fn remove_source(&mut self, source: SourceToken) -> bool {
        let mut removed = false;
        let mut index = 0;
        while index < self.modifiers.len() {
            if self.modifiers[index].source == source {
                let attribute = self.modifiers[index].attribute;
                self.modifiers.remove(index);
                self.mark_dirty(attribute);
                removed = true;
            } else {
                index += 1;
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
    /// therefore merged into a single change.
    ///
    /// Settlement is two-phase: dirty `Stat` attributes settle first, then
    /// dirty `Resource` attributes settle against the updated stat caps.
    /// Dependents marked dirty while settling a stat are handled in the same
    /// call, and each phase visits its dirty bits once with a reusable scratch
    /// bitset, without cloning dirty state or rescanning after every attribute.
    pub fn recalculate(&mut self) -> Vec<AttributeChange> {
        let mut changes = Vec::new();
        self.recalculate_into(&mut changes);
        changes
    }

    /// Recompute dirty attributes, appending each final previous/current pair
    /// into a caller-provided buffer. The buffer is not cleared, allowing
    /// callers to reuse its allocation across entities or ticks.
    pub fn recalculate_into(&mut self, changes: &mut Vec<AttributeChange>) {
        if self.dirty.is_clear() {
            return;
        }

        // Phase 1: Stats. Move dirty bits to the reusable scratch set so
        // settlement can mark resource dependents in `self.dirty` while stats
        // settle. Deferred resources are copied into `self.dirty`.
        let mut pending = std::mem::take(&mut self.dirty_scratch);
        std::mem::swap(&mut self.dirty, &mut pending);
        self.dirty.clear();
        for index in pending.ones() {
            let Some(definition) = self.registry.definition_at(index).copied() else {
                continue;
            };
            if definition.kind == AttributeKind::Stat {
                self.settle_stat(index, definition, changes);
            } else {
                self.dirty.insert(index);
            }
        }
        pending.clear();

        // Phase 2: Resources. Only resources may depend on stats, so settling
        // them cannot mark new bits dirty; the outer loop is defensive in case
        // that invariant changes.
        while !self.dirty.is_clear() {
            std::mem::swap(&mut self.dirty, &mut pending);
            for index in pending.ones() {
                let Some(definition) = self.registry.definition_at(index).copied() else {
                    continue;
                };
                if definition.kind == AttributeKind::Resource {
                    self.settle_resource(index, definition, changes);
                } else {
                    self.settle_stat(index, definition, changes);
                }
            }
            pending.clear();
        }
        self.dirty_scratch = pending;
    }

    fn settle_stat(
        &mut self,
        index: usize,
        definition: AttributeDefinition,
        changes: &mut Vec<AttributeChange>,
    ) {
        let attribute = AttributeId(index as u32);
        let dynamic_max = definition
            .max_attribute
            .map(|max_attribute| self.values[max_attribute.index()].current);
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
        let raw =
            match combine_unclamped_sorted(self.values[index].base, &self.modifiers[start..end]) {
                Ok(raw) => raw,
                Err(_) => {
                    self.dirty.remove(index);
                    return;
                }
            };
        let settled = match clamp_value(&definition, raw, dynamic_max) {
            Ok(settled) => settled,
            Err(_) => {
                self.dirty.remove(index);
                return;
            }
        };
        self.commit_settlement(index, attribute, settled, false, changes);
    }

    fn settle_resource(
        &mut self,
        index: usize,
        definition: AttributeDefinition,
        changes: &mut Vec<AttributeChange>,
    ) {
        let attribute = AttributeId(index as u32);
        let dynamic_max = definition
            .max_attribute
            .map(|max_attribute| self.values[max_attribute.index()].current);
        // Resources are pools: consume/restore and clamping only.
        let raw = self.values[index].base;
        let settled = match clamp_value(&definition, raw, dynamic_max) {
            Ok(settled) => settled,
            Err(_) => {
                self.dirty.remove(index);
                return;
            }
        };
        self.commit_settlement(index, attribute, settled, true, changes);
    }

    fn commit_settlement(
        &mut self,
        index: usize,
        attribute: AttributeId,
        settled: f32,
        persist_base: bool,
        changes: &mut Vec<AttributeChange>,
    ) {
        let previous = self.values[index].current;
        if persist_base {
            self.values[index].base = settled;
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
