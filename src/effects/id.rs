//! Strong, registry-local IDs for gameplay effect definitions and instances.

/// Identifier of one effect definition in an [`EffectRegistry`](super::EffectRegistry).
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct EffectId(pub(crate) u32);

impl EffectId {
    pub const fn index(self) -> usize {
        self.0 as usize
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
}
