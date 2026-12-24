//! Reusable buffers for exclusive effect runtime work.

use bevy::prelude::{Entity, Resource};
use smallvec::SmallVec;

use crate::{AttributeChange, AttributeId, SourceToken};

use super::{EffectDeadline, EffectInstanceId, EffectRequest};

/// Per-world scratch buffers reused across effect ticks. Buffers are cleared
/// but keep their allocated capacity between ticks.
#[derive(Resource, Default)]
pub(crate) struct EffectScratch {
    pub(crate) request_cursor: bevy::ecs::message::MessageCursor<EffectRequest>,
    pub(crate) requests: Vec<EffectRequest>,
    pub(crate) deadlines: Vec<EffectDeadline>,
    pub(crate) removals: Vec<EffectInstanceId>,
    pub(crate) targets: Vec<Entity>,
    pub(crate) cleanup_validations: Vec<(Entity, EffectInstanceId)>,
    pub(crate) cleanup_candidates: Vec<(Entity, EffectInstanceId)>,
    pub(crate) dead_targets: Vec<Entity>,
    pub(crate) lost_instigators: Vec<Entity>,
    #[allow(dead_code)]
    pub(crate) sources: Vec<SourceToken>,
    #[allow(dead_code)]
    pub(crate) changes: Vec<AttributeChange>,
}

/// A pending resource base value produced while simulating an execution list.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ResourceWrite {
    pub(crate) attribute: AttributeId,
    pub(crate) pending_value: f32,
}

/// Inline scratch storage for multi-execution simulation and atomic commit.
#[derive(Default)]
pub(crate) struct ExecutionScratch {
    pub(crate) writes: SmallVec<[ResourceWrite; 4]>,
}
