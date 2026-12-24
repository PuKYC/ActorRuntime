//! Public message inbox and the per-tick work batching that feeds dispatch.

use bevy::{
    ecs::{entity_disabling::Disabled, message::MessageCursor, query::Allow},
    prelude::*,
};

use crate::{ActorEffect, ActorEvent, PermissionSource, SourceToken, perf, timers::DueTimer};

use super::{ActorEffects, ActorInstance};

/// The producer's deterministic ordering key. Allocate `producer` once per
/// logical producer from [`ExtensionIdAllocator`](crate::ExtensionIdAllocator)
/// or keep manual IDs disjoint across producers. A producer must use a unique
/// `sequence` per target and message kind within the next dispatch batch;
/// duplicate `(producer, sequence)` keys reject every message in that group.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ActorOrder {
    pub producer: u32,
    pub sequence: u64,
}

/// Lightweight per-producer sequence counter for building [`ActorOrder`] keys.
///
/// Allocate the producer ID once from
/// [`ExtensionIdAllocator`](crate::ExtensionIdAllocator), then keep one
/// `ActorProducer` next to the logic that emits messages. Each call to
/// [`next_order`](ActorProducer::next_order) returns a unique, monotonically
/// increasing key for that producer. Keeping one counter per logical producer
/// avoids manual sequence bookkeeping and accidental duplicate keys.
///
/// ```
/// use actor_runtime::{ActorOrder, ActorProducer};
///
/// let mut producer = ActorProducer::new(7);
/// assert_eq!(producer.next_order(), ActorOrder { producer: 7, sequence: 0 });
/// assert_eq!(producer.next_order(), ActorOrder { producer: 7, sequence: 1 });
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ActorProducer {
    pub(super) id: u32,
    pub(super) sequence: u64,
}

impl ActorProducer {
    /// Create a producer counter starting at sequence zero.
    pub const fn new(id: u32) -> Self {
        Self { id, sequence: 0 }
    }

    /// The stable producer ID included in every generated order key.
    pub const fn id(&self) -> u32 {
        self.id
    }

    /// The next sequence number that will be returned.
    pub const fn sequence(&self) -> u64 {
        self.sequence
    }

    /// Generate the next order key for this producer.
    ///
    /// Panics if the `u64` sequence space is exhausted.
    pub fn next_order(&mut self) -> ActorOrder {
        let sequence = self.sequence;
        self.sequence = self
            .sequence
            .checked_add(1)
            .expect("actor producer sequence exhausted");
        ActorOrder {
            producer: self.id,
            sequence,
        }
    }
}

#[derive(Message, Clone, Copy, Debug)]
pub struct ActorMessage {
    pub target: Entity,
    pub order: ActorOrder,
    pub event: ActorEvent,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CapabilityUpdate {
    Set(SourceToken, PermissionSource),
    Remove(SourceToken),
}

#[derive(Message, Clone, Debug)]
pub struct CapabilityMessage {
    pub target: Entity,
    pub order: ActorOrder,
    pub update: CapabilityUpdate,
}

#[derive(Resource, Default)]
pub(super) struct Inbox {
    pub(super) actor_cursor: MessageCursor<ActorMessage>,
    pub(super) capability_cursor: MessageCursor<CapabilityMessage>,
    pub(super) work: Vec<Work>,
    /// Work addressed to actors spawned during the current tick. It is merged
    /// back into `work` on the next tick so initial notifications always
    /// precede behavior notifications for the newly created actor.
    pub(super) deferred: Vec<Work>,
}

pub(super) fn collect(
    actor: Res<Messages<ActorMessage>>,
    capability: Res<Messages<CapabilityMessage>>,
    mut inbox: ResMut<Inbox>,
) {
    // FixedUpdate and Last run different system instances but share cursors.
    // Last keeps messages alive even across arbitrarily many no-tick frames.
    let Inbox {
        actor_cursor,
        capability_cursor,
        work,
        deferred: _,
    } = &mut *inbox;
    work.extend(actor_cursor.read(&actor).copied().map(Work::Actor));
    work.extend(
        capability_cursor
            .read(&capability)
            .cloned()
            .map(Work::Capability),
    );
}

pub(super) enum Work {
    Initial(Entity, usize, ActorEffect),
    Capability(CapabilityMessage),
    Timer(usize, DueTimer),
    Actor(ActorMessage),
    /// Sits in the inbox slice once a batch item has been moved out.
    Taken,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Order {
    Initial(usize),
    Capability(ActorOrder),
    Timer(u64, usize),
    Actor(ActorOrder),
}

impl Work {
    pub(super) fn target(&self) -> Entity {
        match self {
            Self::Initial(entity, ..) => *entity,
            Self::Capability(msg) => msg.target,
            Self::Timer(_, timer) => timer.entity,
            Self::Actor(msg) => msg.target,
            Self::Taken => unreachable!("work item was already taken"),
        }
    }

    pub(super) fn order(&self) -> Order {
        match self {
            Self::Initial(_, index, _) => Order::Initial(*index),
            Self::Capability(msg) => Order::Capability(msg.order),
            Self::Timer(index, timer) => Order::Timer(timer.due_tick, *index),
            Self::Actor(msg) => Order::Actor(msg.order),
            Self::Taken => unreachable!("work item was already taken"),
        }
    }
}

pub(super) fn begin_tick(mut inbox: ResMut<Inbox>, mut output: ResMut<ActorEffects>) {
    // Collect may spawn actors. Such an actor must schedule relative to this
    // tick, not the previous one, and publish its initial effects next tick.
    output.tick = output
        .tick
        .checked_add(1)
        .expect("actor fixed tick overflow");
    output.parallel_tasks = 0;
    output.sections = perf::Sections::default();
    output.effects.clear();
    output.diagnostics.clear();
    output.deaths.clear();
    inbox.work.extend(
        output
            .initial
            .drain(..)
            .enumerate()
            .map(|(index, (entity, effect))| Work::Initial(entity, index, effect)),
    );
}

pub(super) fn prepare_work(
    mut inbox: ResMut<Inbox>,
    mut output: ResMut<ActorEffects>,
    actors: Query<&ActorInstance, Allow<Disabled>>,
    mut due: Local<Vec<DueTimer>>,
) {
    let mark = perf::mark();
    due.clear();
    let now = output.tick;
    let Inbox {
        work,
        deferred,
        actor_cursor: _,
        capability_cursor: _,
    } = &mut *inbox;
    work.append(deferred);
    // An actor spawned during this tick publishes its initial notifications on
    // the next tick. Defer its other work as well so a message written in the
    // same tick can never produce behavior effects before those notifications.
    let mut index = 0;
    while index < work.len() {
        let target = work[index].target();
        let spawned_this_tick = actors
            .get(target)
            .is_ok_and(|actor| actor.spawn_tick >= now);
        if spawned_this_tick {
            deferred.push(work.swap_remove(index));
        } else {
            index += 1;
        }
    }
    output.timers.pop_due_batch(now, &mut due);
    work.extend(
        due.drain(..)
            .enumerate()
            .map(|(index, timer)| Work::Timer(index, timer)),
    );
    // Sort by target alone: an 8-byte key instead of (Entity, Order) forces
    // far fewer large moves. Order within a target is restored afterwards;
    // such groups hold only the events for one actor in one tick.
    work.sort_unstable_by_key(Work::target);
    let work = &mut work[..];
    let mut start = 0;
    while start < work.len() {
        let target = work[start].target();
        let mut end = start + 1;
        while end < work.len() && work[end].target() == target {
            end += 1;
        }
        if end - start > 1 {
            work[start..end].sort_unstable_by_key(Work::order);
        }
        start = end;
    }
    output.sections.add_prepare(mark);
}
