//! Source-based permissions and movement modifiers.

use std::collections::BTreeMap;

use plusthree::ir::{StateId, StateSet};

use crate::{CapabilityId, StateKey};

pub mod parts;

pub use parts::{
    ActorProducerParts, ExtensionIdAllocatorParts, PermissionParts, PermissionSourceParts,
    SourceAllocatorParts, SourceTokenAllocatorParts,
};

pub const MAX_SPEED_MULTIPLIER: f32 = 8.0;

/// Key for one permission source on an actor. Distinct live sources on the
/// same actor (buff, equipment item, skill restriction, and so on) must use
/// distinct tokens: `CapabilityUpdate::Set` replaces an existing source with
/// the same token, and `Remove` deletes it. Allocate tokens from the host-owned
/// [`ExtensionIdAllocator`](crate::ExtensionIdAllocator).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SourceToken(pub u64);

/// Deterministic runtime allocator for permission source tokens.
///
/// Reserve one allocator per extension plugin at app-build time through
/// [`ExtensionIdAllocator::allocate_source_token_allocator`](crate::ExtensionIdAllocator::allocate_source_token_allocator).
/// The plugin owns its allocator (for example in a resource or `Local`) and
/// calls [`allocate`](Self::allocate) only from its own systems. Because no
/// two plugins share an allocator, their source-token ranges are disjoint and
/// execution order between unrelated plugins cannot affect the tokens they
/// produce. This is the recommended way to create tokens for permission
/// sources that come and go at runtime.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SourceTokenAllocator {
    next: u64,
    end: u64,
}

impl SourceTokenAllocator {
    pub(crate) const fn new(next: u64, end: u64) -> Self {
        Self { next, end }
    }

    /// Allocate the next token from this plugin's reserved namespace.
    ///
    /// Panics when the reserved namespace is exhausted.
    pub fn allocate(&mut self) -> SourceToken {
        self.try_allocate()
            .expect("extension source token namespace exhausted")
    }

    /// Allocate the next token, returning `None` when the namespace is full.
    pub fn try_allocate(&mut self) -> Option<SourceToken> {
        if self.next >= self.end {
            return None;
        }
        let token = SourceToken(self.next);
        self.next += 1;
        Some(token)
    }

    /// Number of tokens still available in this namespace.
    pub fn remaining(&self) -> u64 {
        self.end - self.next
    }

    /// Whether every token in this namespace has been allocated.
    pub fn is_exhausted(&self) -> bool {
        self.next >= self.end
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PermissionSource {
    pub grant_states: Vec<StateKey>,
    pub block_states: Vec<StateKey>,
    pub grant_capabilities: Vec<CapabilityId>,
    pub block_capabilities: Vec<CapabilityId>,
    pub modifiers: MovementModifiers,
}

impl PermissionSource {
    pub(crate) fn validate(
        &self,
        state_count: usize,
        cap_count: usize,
    ) -> Result<(), &'static str> {
        validate_permission_lists(
            state_count,
            cap_count,
            &self.grant_states,
            &self.block_states,
            &self.grant_capabilities,
            &self.block_capabilities,
            self.modifiers,
        )
    }
}

/// Validate borrowed permission lists without constructing a
/// [`PermissionSource`]. This lets effect validation reject invalid definitions
/// before the application path materializes its single owned source.
pub(crate) fn validate_permission_lists(
    state_count: usize,
    cap_count: usize,
    grant_states: &[StateKey],
    block_states: &[StateKey],
    grant_capabilities: &[CapabilityId],
    block_capabilities: &[CapabilityId],
    modifiers: MovementModifiers,
) -> Result<(), &'static str> {
    if grant_states.iter().any(|id| id.index() >= state_count) {
        return Err("grant_states contains an out-of-range state key");
    }
    if block_states.iter().any(|id| id.index() >= state_count) {
        return Err("block_states contains an out-of-range state key");
    }
    if grant_capabilities.iter().any(|id| id.index() >= cap_count) {
        return Err("grant_capabilities contains an out-of-range capability ID");
    }
    if block_capabilities.iter().any(|id| id.index() >= cap_count) {
        return Err("block_capabilities contains an out-of-range capability ID");
    }
    if !modifiers.valid() {
        return Err("speed_multiplier must be finite and in 0..=8");
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MovementModifiers {
    pub speed_multiplier: f32,
    pub movement_locked: bool,
}

impl Default for MovementModifiers {
    fn default() -> Self {
        Self {
            speed_multiplier: 1.0,
            movement_locked: false,
        }
    }
}

impl MovementModifiers {
    pub(crate) fn valid(self) -> bool {
        (0.0..=MAX_SPEED_MULTIPLIER).contains(&self.speed_multiplier)
    }

    pub fn final_speed(self, base_speed: f32) -> f32 {
        if self.movement_locked {
            0.0
        } else {
            base_speed * self.speed_multiplier
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct PermissionView {
    // Use the bitset's inline storage, but keep the two permission ID spaces
    // separate from one another and from the kernel's configuration IDs.
    enabled_states: StateSet,
    effective_capabilities: StateSet,
}

impl Clone for PermissionView {
    fn clone(&self) -> Self {
        // Scratch may have visited a high ID for a previous actor. Copy only
        // the live bits so a small result can still fit inline.
        let mut copy = Self::default();
        copy.clone_from(self);
        copy
    }

    fn clone_from(&mut self, source: &Self) {
        self.enabled_states.clone_from(&source.enabled_states);
        self.effective_capabilities
            .clone_from(&source.effective_capabilities);
    }
}

impl PermissionView {
    pub(crate) fn allows_state(&self, id: StateKey) -> bool {
        self.enabled_states.contains(StateId(id.0))
    }

    pub(crate) fn has_capability(&self, id: CapabilityId) -> bool {
        self.effective_capabilities.contains(StateId(id.0))
    }

    fn clear(&mut self) {
        self.enabled_states.clear();
        self.effective_capabilities.clear();
    }
}

pub(crate) struct StateContribution<'a> {
    pub(crate) blocks: &'a [CapabilityId],
    pub(crate) modifiers: MovementModifiers,
}

/// Reusable buffers for permission reconciliation. Only the settled view is
/// copied into an actor; clearing a buffer retains any grown storage.
#[derive(Default)]
pub(crate) struct PermissionScratch {
    view: PermissionView,
    blocked: PermissionView,
}

impl PermissionScratch {
    /// Validated sources and active contributions are visited in stable order.
    pub(crate) fn derive<'a>(
        &mut self,
        defaults: &StateSet,
        base: &PermissionSource,
        sources: &BTreeMap<SourceToken, PermissionSource>,
        active: impl IntoIterator<Item = StateContribution<'a>>,
    ) -> (&PermissionView, MovementModifiers) {
        self.view.clear();
        self.blocked.clear();
        let mut movement = MovementAccumulator::new();

        for source in std::iter::once(base).chain(sources.values()) {
            self.view
                .enabled_states
                .extend(source.grant_states.iter().map(|id| StateId(id.0)));
            self.blocked
                .enabled_states
                .extend(source.block_states.iter().map(|id| StateId(id.0)));
            self.view
                .effective_capabilities
                .extend(source.grant_capabilities.iter().map(|id| StateId(id.0)));
            self.blocked
                .effective_capabilities
                .extend(source.block_capabilities.iter().map(|id| StateId(id.0)));
            movement.add(source.modifiers);
        }
        for contribution in active {
            self.blocked
                .effective_capabilities
                .extend(contribution.blocks.iter().map(|id| StateId(id.0)));
            movement.add(contribution.modifiers);
        }

        self.view
            .enabled_states
            .difference_with(&self.blocked.enabled_states);
        // Compiler-marked defaults are always enabled, even if a source blocks them.
        self.view.enabled_states.union_with(defaults);
        self.view
            .effective_capabilities
            .difference_with(&self.blocked.effective_capabilities);
        (&self.view, movement.finish())
    }
}

struct MovementAccumulator {
    significand: f64,
    exponent: i128,
    locked: bool,
}

impl MovementAccumulator {
    const FRACTION_BITS: u32 = f64::MANTISSA_DIGITS - 1;
    const EXPONENT_BIAS: u64 = 1023;

    fn new() -> Self {
        Self {
            significand: 1.0,
            exponent: 0,
            locked: false,
        }
    }

    fn add(&mut self, modifiers: MovementModifiers) {
        self.locked |= modifiers.movement_locked;
        let product = self.significand * f64::from(modifiers.speed_multiplier);
        if product == 0.0 {
            self.significand = 0.0;
            return;
        }

        // The product of a significand in [1, 2) and a positive f32 is a
        // normal f64. Track its exponent separately so a long run of boosts
        // or slows can be reversed without intermediate overflow or underflow.
        let bits = product.to_bits();
        self.exponent += i128::from(bits >> Self::FRACTION_BITS) - i128::from(Self::EXPONENT_BIAS);
        let fraction_mask = (1_u64 << Self::FRACTION_BITS) - 1;
        self.significand =
            f64::from_bits((bits & fraction_mask) | (Self::EXPONENT_BIAS << Self::FRACTION_BITS));
    }

    fn finish(self) -> MovementModifiers {
        // Below 2^-150 the result rounds to zero as f32; at 2^127 or
        // above it necessarily exceeds the configured multiplier cap.
        let exponent = self.exponent.clamp(-151, 127) as i32;
        let product = self.significand * 2.0_f64.powi(exponent);
        MovementModifiers {
            speed_multiplier: product.min(f64::from(MAX_SPEED_MULTIPLIER)) as f32,
            movement_locked: self.locked,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_sources_release_only_their_own_blocks() {
        let state = StateKey(1);
        let capability = CapabilityId(0);
        let unrelated = CapabilityId(1);
        let defaults = StateSet::new();
        let mut scratch = PermissionScratch::default();
        let base = PermissionSource {
            grant_states: vec![state],
            grant_capabilities: vec![capability, unrelated],
            ..Default::default()
        };
        let buff = PermissionSource {
            block_states: vec![state],
            block_capabilities: vec![capability],
            ..Default::default()
        };
        let mut sources = BTreeMap::from([(SourceToken(1), buff.clone()), (SourceToken(2), buff)]);
        let active_blocks = [capability];
        let active = || {
            [StateContribution {
                blocks: &active_blocks,
                modifiers: MovementModifiers::default(),
            }]
        };

        let (view, _) = scratch.derive(&defaults, &base, &sources, std::iter::empty());
        assert!(!view.allows_state(state));
        assert!(!view.has_capability(capability));
        assert!(view.has_capability(unrelated));

        sources.remove(&SourceToken(1));
        let (view, _) = scratch.derive(&defaults, &base, &sources, std::iter::empty());
        assert!(!view.allows_state(state));
        assert!(!view.has_capability(capability));

        let (view, _) = scratch.derive(&defaults, &base, &sources, active());
        assert!(!view.has_capability(capability));
        sources.remove(&SourceToken(2));
        let (view, _) = scratch.derive(&defaults, &base, &sources, active());
        assert!(view.allows_state(state));
        assert!(!view.has_capability(capability));

        let (view, _) = scratch.derive(&defaults, &base, &sources, std::iter::empty());
        assert!(view.allows_state(state));
        assert!(view.has_capability(capability));
    }

    #[test]
    fn defaults_are_protected_and_base_blocks_still_win() {
        let protected = StateKey(0);
        let ordinary = StateKey(1);
        let capability = CapabilityId(0);
        let defaults = [StateId(protected.0)].into_iter().collect();
        let mut scratch = PermissionScratch::default();
        let base = PermissionSource {
            block_states: vec![protected, ordinary],
            block_capabilities: vec![capability],
            ..Default::default()
        };
        let sources = BTreeMap::from([(
            SourceToken(0),
            PermissionSource {
                grant_states: vec![ordinary],
                block_states: vec![protected],
                grant_capabilities: vec![capability],
                ..Default::default()
            },
        )]);
        let (view, _) = scratch.derive(&defaults, &base, &sources, std::iter::empty());

        assert!(view.allows_state(protected));
        assert!(!view.allows_state(ordinary));
        assert!(!view.allows_state(StateKey(2)));
        assert!(!view.has_capability(capability));
        assert!(!view.has_capability(CapabilityId(1)));
    }

    #[test]
    fn scratch_reuse_does_not_leak_high_ids_or_blocks() {
        let defaults = [StateId(0)].into_iter().collect();
        let low_state = StateKey(3);
        let high_state = StateKey(299);
        let low_capability = CapabilityId(3);
        let high_capability = CapabilityId(299);
        let mut scratch = PermissionScratch::default();
        let high_base = PermissionSource {
            grant_states: vec![high_state],
            grant_capabilities: vec![high_capability],
            ..Default::default()
        };
        let sources = BTreeMap::from([(
            SourceToken(1),
            PermissionSource {
                block_states: vec![low_state],
                block_capabilities: vec![low_capability],
                ..Default::default()
            },
        )]);
        let (high_view, _) = scratch.derive(&defaults, &high_base, &sources, []);
        let high_view = high_view.clone();
        assert!(high_view.allows_state(high_state));
        assert!(high_view.has_capability(high_capability));
        assert!(!high_view.allows_state(StateKey(high_capability.0 + 1)));

        let low_base = PermissionSource {
            grant_states: vec![low_state],
            grant_capabilities: vec![low_capability],
            ..Default::default()
        };
        let (low_view, _) = scratch.derive(&defaults, &low_base, &BTreeMap::new(), []);
        let mut fresh = PermissionScratch::default();
        let (fresh_view, _) = fresh.derive(&defaults, &low_base, &BTreeMap::new(), []);
        assert_eq!(low_view, fresh_view);
        assert!(low_view.allows_state(low_state));
        assert!(low_view.has_capability(low_capability));
        assert!(!low_view.allows_state(high_state));
        assert!(!low_view.has_capability(high_capability));
        assert!(high_view.allows_state(high_state));
        assert!(high_view.has_capability(high_capability));
    }

    #[test]
    fn movement_multiplies_then_clamps_and_ors_locks() {
        let defaults = StateSet::new();
        let mut scratch = PermissionScratch::default();
        let boosted = PermissionSource {
            modifiers: MovementModifiers {
                speed_multiplier: MAX_SPEED_MULTIPLIER,
                ..Default::default()
            },
            ..Default::default()
        };
        let sources = BTreeMap::from([(SourceToken(1), boosted.clone())]);
        let (_, clamped) = scratch.derive(&defaults, &boosted, &sources, std::iter::empty());
        assert_eq!(clamped.speed_multiplier, MAX_SPEED_MULTIPLIER);
        assert_eq!(clamped.final_speed(2.0), 16.0);

        let (_, locked) = scratch.derive(
            &defaults,
            &boosted,
            &sources,
            [
                StateContribution {
                    blocks: &[],
                    modifiers: MovementModifiers {
                        speed_multiplier: 0.0625,
                        movement_locked: true,
                    },
                },
                StateContribution {
                    blocks: &[],
                    modifiers: MovementModifiers::default(),
                },
            ],
        );
        assert_eq!(locked.speed_multiplier, 4.0);
        assert!(locked.movement_locked);
        assert_eq!(locked.final_speed(2.0), 0.0);
    }

    #[test]
    fn movement_handles_zero_and_extreme_intermediate_products() {
        let defaults = StateSet::new();
        let mut scratch = PermissionScratch::default();
        let base = PermissionSource::default();
        let sources = BTreeMap::new();
        let contribution = |speed_multiplier| StateContribution {
            blocks: &[],
            modifiers: MovementModifiers {
                speed_multiplier,
                ..Default::default()
            },
        };

        for (first, second) in [(8.0, 0.125), (0.125, 8.0)] {
            let active = (0..400)
                .map(|_| contribution(first))
                .chain((0..400).map(|_| contribution(second)));
            let (_, modifiers) = scratch.derive(&defaults, &base, &sources, active);
            assert_eq!(modifiers, MovementModifiers::default());
        }

        let active = (0..400)
            .map(|_| contribution(8.0))
            .chain(std::iter::once(contribution(0.0)));
        let (_, modifiers) = scratch.derive(&defaults, &base, &sources, active);
        assert_eq!(modifiers.speed_multiplier, 0.0);
        assert!(!modifiers.movement_locked);
        assert_eq!(modifiers.final_speed(2.0), 0.0);
    }

    #[test]
    fn validation_checks_both_id_spaces_and_multiplier_bounds() {
        let defaults = PermissionSource::default();
        assert_eq!(defaults.validate(0, 0), Ok(()));
        for invalid_ids in [
            PermissionSource {
                grant_states: vec![StateKey(2)],
                ..Default::default()
            },
            PermissionSource {
                block_states: vec![StateKey(2)],
                ..Default::default()
            },
            PermissionSource {
                grant_capabilities: vec![CapabilityId(1)],
                ..Default::default()
            },
            PermissionSource {
                block_capabilities: vec![CapabilityId(1)],
                ..Default::default()
            },
        ] {
            assert!(invalid_ids.validate(2, 1).is_err());
        }
        for (speed_multiplier, valid) in [
            (0.0, true),
            (MAX_SPEED_MULTIPLIER, true),
            (-1.0, false),
            (MAX_SPEED_MULTIPLIER + 1.0, false),
            (f32::NAN, false),
            (f32::INFINITY, false),
            (f32::NEG_INFINITY, false),
        ] {
            let source = PermissionSource {
                modifiers: MovementModifiers {
                    speed_multiplier,
                    ..Default::default()
                },
                ..Default::default()
            };
            assert_eq!(source.validate(0, 0).is_ok(), valid);
        }
    }
}
