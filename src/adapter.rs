//! The typed, world-free boundary around plusthree callbacks.

use std::{mem, time::Duration};

use plusthree::{
    Args, Context, Enq, Envelope, TimerName, Types,
    ir::{StateId, StateSet},
};

use crate::{
    ActionInstanceId, ActionIntent, ActionKind, ActorEffect, ActorEvent, CapabilityId, EventId,
    MovementIntent, StateKey, model::Intents, permissions::PermissionView,
};

pub(crate) struct Kernel;

impl Types for Kernel {
    type Context = ActorContext;
    type Event = KernelEvent;
    type Effect = ActorEffect;
    type Emitted = ();
    type Input = PermissionView;
    type Output = ();
    type Error = &'static str;
    type Children = ();
}

/// Private events cannot be sent by ECS producers or referenced by an asset.
#[derive(Clone, Debug, plusthree::Event)]
pub(crate) enum KernelEvent {
    Move,
    Stop,
    Fly,
    Land,
    Swim,
    LeaveWater,
    Attack,
    HeavyAttack,
    ActionFinished(ActionInstanceId),
    Die,
    Revive,
    Custom { id: EventId, payload: u64 },
    Patch(PermissionView),
    Fallback,
    ClearTimers(Vec<TimerName>),
}

impl From<ActorEvent> for KernelEvent {
    fn from(event: ActorEvent) -> Self {
        match event {
            ActorEvent::Move => Self::Move,
            ActorEvent::Stop => Self::Stop,
            ActorEvent::Fly => Self::Fly,
            ActorEvent::Land => Self::Land,
            ActorEvent::Swim => Self::Swim,
            ActorEvent::LeaveWater => Self::LeaveWater,
            ActorEvent::Attack => Self::Attack,
            ActorEvent::HeavyAttack => Self::HeavyAttack,
            ActorEvent::ActionFinished(id) => Self::ActionFinished(id),
            ActorEvent::Die => Self::Die,
            ActorEvent::Revive => Self::Revive,
            ActorEvent::Custom { id, payload } => Self::Custom { id, payload },
        }
    }
}

impl KernelEvent {
    fn public(&self) -> Option<ActorEvent> {
        Some(match *self {
            Self::Move => ActorEvent::Move,
            Self::Stop => ActorEvent::Stop,
            Self::Fly => ActorEvent::Fly,
            Self::Land => ActorEvent::Land,
            Self::Swim => ActorEvent::Swim,
            Self::LeaveWater => ActorEvent::LeaveWater,
            Self::Attack => ActorEvent::Attack,
            Self::HeavyAttack => ActorEvent::HeavyAttack,
            Self::ActionFinished(id) => ActorEvent::ActionFinished(id),
            Self::Die => ActorEvent::Die,
            Self::Revive => ActorEvent::Revive,
            Self::Custom { id, payload } => ActorEvent::Custom { id, payload },
            Self::Patch(_) | Self::Fallback | Self::ClearTimers(_) => return None,
        })
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ActorContext {
    pub(crate) permissions: PermissionView,
    pub(crate) intents: Intents,
    last_action: u64,
}

impl ActorContext {
    pub(crate) fn new(permissions: PermissionView) -> Self {
        Self {
            permissions,
            intents: Intents::default(),
            last_action: 0,
        }
    }
}

pub(crate) struct ActorPatch {
    permissions: Option<PermissionView>,
    behavior: Option<(Intents, u64)>,
}

impl Context for ActorContext {
    type Patch = ActorPatch;

    fn apply(&mut self, patch: Self::Patch) -> Self::Patch {
        ActorPatch {
            permissions: patch
                .permissions
                .map(|value| mem::replace(&mut self.permissions, value)),
            behavior: patch.behavior.map(|(intents, cursor)| {
                (
                    mem::replace(&mut self.intents, intents),
                    mem::replace(&mut self.last_action, cursor),
                )
            }),
        }
    }
}

pub(crate) fn patch_permissions(
    a: &Args<'_, Kernel>,
    _: &mut Enq<'_, Kernel>,
) -> Option<ActorPatch> {
    let Envelope::Event(KernelEvent::Patch(permissions)) = a.event else {
        return None;
    };
    Some(ActorPatch {
        permissions: Some(permissions.clone()),
        behavior: None,
    })
}

pub(crate) fn clear_timers(a: &Args<'_, Kernel>, enq: &mut Enq<'_, Kernel>) -> Option<ActorPatch> {
    let Envelope::Event(KernelEvent::ClearTimers(names)) = a.event else {
        return None;
    };
    for name in names {
        enq.cancel(name.clone());
    }
    Some(ActorPatch {
        permissions: None,
        behavior: Some((Intents::default(), a.context.last_action)),
    })
}

/// Read-only state exposed to registered actions and guards. Guards see the
/// kernel's pre-microstep context; entry and exit callbacks see patches so far.
pub struct ActionArgs<'a> {
    pub event: Option<ActorEvent>,
    pub state: StateKey,
    pub movement: MovementIntent,
    pub action: Option<ActionIntent>,
    permissions: &'a PermissionView,
    config: &'a StateSet,
    state_ids: &'a [StateId],
}

impl ActionArgs<'_> {
    pub fn has_capability(&self, id: CapabilityId) -> bool {
        self.permissions.has_capability(id)
    }

    pub fn allows_state(&self, id: StateKey) -> bool {
        self.permissions.allows_state(id)
    }

    pub fn is_active(&self, state: StateKey) -> bool {
        self.state_ids
            .get(state.index())
            .is_some_and(|id| self.config.contains(*id))
    }
}

pub type GuardFn = for<'a> fn(&ActionArgs<'a>, u64) -> bool;
pub type RegisteredAction =
    for<'a, 'b, 'c> fn(&ActionArgs<'a>, &mut ActionWriter<'b, 'c>) -> Result<(), &'static str>;

/// Writes per-Actor patches and declarative outputs; never accesses Bevy World.
pub struct ActionWriter<'a, 'b> {
    enq: &'a mut Enq<'b, Kernel>,
    intents: Intents,
    last_action: u64,
}

impl ActionWriter<'_, '_> {
    pub fn movement(&mut self, value: MovementIntent) {
        self.intents.movement = value;
    }

    pub fn start_action(&mut self, kind: ActionKind) -> Result<ActionInstanceId, &'static str> {
        self.last_action = self
            .last_action
            .checked_add(1)
            .ok_or("action instance ID exhausted")?;
        let instance = ActionInstanceId(self.last_action);
        self.intents.action = Some(ActionIntent { kind, instance });
        Ok(instance)
    }

    pub fn stop_action(&mut self) {
        self.intents.action = None;
    }

    pub fn signal(&mut self, data: u64) {
        self.enq.action(ActorEffect::Signal(data));
    }

    pub fn schedule(
        &mut self,
        name: &'static str,
        delay: Duration,
        event: ActorEvent,
    ) -> Result<(), &'static str> {
        if name.is_empty() || matches!(event, ActorEvent::Die | ActorEvent::Revive) {
            return Err("named timers require a name and a non-lifecycle event");
        }
        self.enq
            .raise_after(event.into(), delay, Some(TimerName::from(name)));
        Ok(())
    }

    pub fn cancel_timer(&mut self, name: &'static str) {
        self.enq.cancel(TimerName::from(name));
    }
}

pub(crate) fn action_args<'a>(
    a: &'a Args<'_, Kernel>,
    state: StateKey,
    state_ids: &'a [StateId],
) -> ActionArgs<'a> {
    ActionArgs {
        event: match a.event {
            Envelope::Event(event) => event.public(),
            _ => None,
        },
        state,
        movement: a.context.intents.movement,
        action: a.context.intents.action,
        permissions: &a.context.permissions,
        config: a.config,
        state_ids,
    }
}

pub(crate) fn run_actions(
    a: &Args<'_, Kernel>,
    enq: &mut Enq<'_, Kernel>,
    state: StateKey,
    state_ids: &[StateId],
    actions: &[RegisteredAction],
) -> Result<Option<ActorPatch>, &'static str> {
    let mut args = action_args(a, state, state_ids);
    let mut writer = ActionWriter {
        enq,
        intents: a.context.intents,
        last_action: a.context.last_action,
    };
    for action in actions {
        args.movement = writer.intents.movement;
        args.action = writer.intents.action;
        action(&args, &mut writer)?;
    }
    Ok(
        (writer.intents != a.context.intents || writer.last_action != a.context.last_action)
            .then_some(ActorPatch {
                permissions: None,
                behavior: Some((writer.intents, writer.last_action)),
            }),
    )
}
