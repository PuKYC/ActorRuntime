//! Strong, registry-local IDs for gameplay effect definitions and instances.

/// Identifier of one effect definition in an [`EffectRegistry`](super::EffectRegistry).
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct EffectId(pub(crate) u32);

impl EffectId {
    pub const fn index(self) -> usize {
        self.0 as usize
    }

    /// Construct an effect identifier from its raw registry index.
    ///
    /// Validated against an [`EffectRegistry`](super::EffectRegistry) when
    /// restored from Parts.
    pub const fn from_raw(raw: u32) -> Self {
        Self(raw)
    }
}

/// Identifier of one runtime application of an effect. Instances are never
/// reused for a target, including across removal and reapplication.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct EffectInstanceId(pub(crate) u64);

impl EffectInstanceId {
    pub const fn index(self) -> u64 {
        self.0
    }

    /// Construct an effect instance identifier from its raw sequence value.
    /// Zero is rejected by restoration paths.
    pub const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }
}
