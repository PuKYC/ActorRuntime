//! Runtime instance data stored on an affected entity.

use crate::SourceToken;
use bevy::prelude::Entity;

use super::{EffectId, EffectInstanceId};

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
    pub modifier_sources: Vec<SourceToken>,
}
