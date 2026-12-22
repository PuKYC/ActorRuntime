//! Runtime instance data stored on an affected entity.

use bevy::prelude::Entity;
use smallvec::SmallVec;

use crate::SourceToken;

use super::{EffectId, EffectInstanceId};

/// Inline storage for the modifier source tokens owned by one effect instance.
/// Most effects have zero to two modifiers and avoid a heap allocation.
pub type ModifierSources = SmallVec<[SourceToken; 2]>;

/// One live application of an effect on one target. Only mutable runtime
/// state is stored here; definition data stays in the shared registry.
#[derive(Clone, Debug, PartialEq)]
pub struct ActiveEffect {
    pub instance: EffectInstanceId,
    pub definition: EffectId,
    pub instigator: Option<Entity>,
    pub start_tick: u64,
    pub expire_tick: Option<u64>,
    pub next_period_tick: Option<u64>,
    pub stacks: u16,
    pub generation: u64,
    pub source: SourceToken,
    pub modifier_sources: ModifierSources,
}
