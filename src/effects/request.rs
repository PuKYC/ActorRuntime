//! Public request and lifecycle notification messages.

use bevy::prelude::{Entity, Message};

use crate::ActorOrder;

use crate::TagQuery;

use super::{
    error::{EffectError, RemovalReason},
    id::{EffectId, EffectInstanceId},
};

/// Command addressed to one target. Requests are consumed in deterministic
/// `(target, order)` sequence in `ActorSet::ApplyEffects`.
#[derive(Clone, Debug, PartialEq)]
pub enum EffectCommand {
    Apply {
        effect: EffectId,
        instigator: Option<Entity>,
    },
    Remove {
        instance: EffectInstanceId,
    },
    Dispel {
        query: TagQuery,
    },
    Clear,
}

#[derive(Message, Clone, Debug, PartialEq)]
pub struct EffectRequest {
    pub target: Entity,
    pub order: ActorOrder,
    pub command: EffectCommand,
}

/// Lifecycle output. Each event refers to a target and definition; active
/// effect events also carry the runtime instance ID.
#[derive(Message, Clone, Debug, PartialEq)]
pub struct EffectEvent {
    pub target: Entity,
    pub effect: EffectId,
    pub instance: Option<EffectInstanceId>,
    pub kind: EffectEventKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum EffectEventKind {
    Applied,
    Executed,
    Refreshed,
    StackChanged,
    PeriodExecuted,
    Removed(RemovalReason),
    Rejected(EffectError),
}
