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

/// Final outcome of one processed [`EffectRequest`].
///
/// Every request accepted by the dispatcher produces exactly one receipt,
/// including requests rejected because of a duplicate `ActorOrder`. Lifecycle
/// changes such as expiration, periodic execution, and stacking continue to be
/// reported through [`EffectEvent`].
#[derive(Message, Clone, Debug, PartialEq)]
pub struct EffectReceipt {
    pub target: Entity,
    pub order: ActorOrder,
    pub tick: u64,
    pub effect: Option<EffectId>,
    pub instance: Option<EffectInstanceId>,
    pub outcome: EffectReceiptOutcome,
}

#[derive(Clone, Debug, PartialEq)]
pub enum EffectReceiptOutcome {
    Applied { change: EffectApplyChange },
    Removed { removed: bool },
    Dispelled { removed: u32 },
    Cleared { removed: u32 },
    Rejected(EffectError),
}

/// What an accepted Apply request did to the target's active state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EffectApplyChange {
    Instant,
    Created,
    Refreshed,
    StackChanged,
    Unchanged,
}
