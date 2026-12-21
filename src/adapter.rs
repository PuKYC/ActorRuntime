//! The typed, world-free boundary around plusthree callbacks.

use std::{mem, time::Duration};

use plusthree::{
    Args, Context, Enq, Envelope, TimerName, Types,
    ir::{StateId, StateSet},
};

use crate::{
    AbilityId, AbilityPhase, AbilitySpec, AbilityTemplate, ActionInstanceId, ActionIntent,
    ActorEffect, ActorEvent, CapabilityId, EventId, MovementIntent, StateKey,
    abilities::AbilityRegistry, model::Intents, permissions::PermissionView,
};

/// Internal timer name used for ability phase deadlines. It is a named timer
/// so dispatcher death cleanup can cancel it without allocations.
pub(crate) const ABILITY_TIMER: &str = "__actor_runtime.ability_phase";
const RESERVED_TIMER_PREFIX: &str = "__actor_runtime.";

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

/// Private events cannot be sent by ECS producers or referenced as a custom
/// event asset. Only RequestAbility has a public ActorEvent counterpart.
#[derive(Clone, Debug, plusthree::Event)]
pub(crate) enum KernelEvent {
    Move,
    Stop,
    Fly,
    Land,
    Swim,
    LeaveWater,
    RequestAbility(AbilityId),
    AbilityPhase {
        instance: ActionInstanceId,
        next: Option<AbilityPhase>,
    },
    AbilityFinish(ActionInstanceId),
    Die,
    Revive,
    Custom {
        id: EventId,
        payload: u64,
    },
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
            ActorEvent::RequestAbility(id) => Self::RequestAbility(id),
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
            Self::RequestAbility(id) => ActorEvent::RequestAbility(id),
            Self::Die => ActorEvent::Die,
            Self::Revive => ActorEvent::Revive,
            Self::Custom { id, payload } => ActorEvent::Custom { id, payload },
            Self::AbilityPhase { .. }
            | Self::AbilityFinish(_)
            | Self::Patch(_)
            | Self::Fallback
            | Self::ClearTimers(_) => return None,
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum InternalAbilityEvent {
    Phase {
        instance: ActionInstanceId,
        next: Option<AbilityPhase>,
    },
    Finish(ActionInstanceId),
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
    abilities: &'a AbilityRegistry,
    internal: Option<InternalAbilityEvent>,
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

    pub fn requested_ability(&self) -> Option<AbilityId> {
        match self.event {
            Some(ActorEvent::RequestAbility(id)) => Some(id),
            _ => None,
        }
    }

    pub fn ability_spec(&self, id: AbilityId) -> Option<&AbilitySpec> {
        self.abilities.get(id).map(|def| &def.spec)
    }

    pub(crate) fn internal_ability_event(&self) -> Option<InternalAbilityEvent> {
        self.internal
    }
}

pub type GuardFn = for<'a> fn(&ActionArgs<'a>, u64) -> bool;
pub type RegisteredAction =
    for<'a, 'b, 'c> fn(&ActionArgs<'a>, &mut ActionWriter<'b, 'c>) -> Result<(), &'static str>;

/// Writes per-Actor patches and declarative outputs; never accesses Bevy World.
pub struct ActionWriter<'a, 'b> {
    enq: &'a mut Enq<'b, Kernel>,
    abilities: &'a AbilityRegistry,
    intents: Intents,
    last_action: u64,
}

impl ActionWriter<'_, '_> {
    pub fn movement(&mut self, value: MovementIntent) {
        self.intents.movement = value;
    }

    /// Starts an ability owned by the shared ExecutingAbility state. The
    /// runtime schedules its phases as private events.
    pub fn start_ability(&mut self, ability: AbilityId) -> Result<ActionInstanceId, &'static str> {
        let spec = self
            .abilities
            .get(ability)
            .ok_or("unknown ability ID")?
            .spec;
        self.last_action = self
            .last_action
            .checked_add(1)
            .ok_or("action instance ID exhausted")?;
        let instance = ActionInstanceId(self.last_action);
        self.enq.cancel(TimerName::from(ABILITY_TIMER));
        let initial = match spec.template {
            AbilityTemplate::Instant => AbilityPhase::Executing,
            AbilityTemplate::Channel | AbilityTemplate::Toggle => AbilityPhase::Executing,
            AbilityTemplate::Cast | AbilityTemplate::Charge => {
                if !spec.preparation.is_zero() {
                    AbilityPhase::Preparing
                } else if !spec.execution.is_zero() {
                    AbilityPhase::Executing
                } else {
                    AbilityPhase::Recovering
                }
            }
        };
        self.intents.action = Some(ActionIntent {
            ability,
            instance,
            phase: initial,
        });
        match spec.template {
            AbilityTemplate::Instant => {
                self.enq.raise(KernelEvent::AbilityFinish(instance));
            }
            _ => self.schedule_phase(instance, &spec, initial, false)?,
        }
        Ok(instance)
    }

    pub fn stop_action(&mut self) {
        self.enq.cancel(TimerName::from(ABILITY_TIMER));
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
        if name.is_empty()
            || name.starts_with(RESERVED_TIMER_PREFIX)
            || matches!(event, ActorEvent::Die | ActorEvent::Revive)
        {
            return Err("named timers require a user name and a non-lifecycle event");
        }
        self.enq
            .raise_after(event.into(), delay, Some(TimerName::from(name)));
        Ok(())
    }

    pub fn cancel_timer(&mut self, name: &'static str) {
        if !name.starts_with(RESERVED_TIMER_PREFIX) {
            self.enq.cancel(TimerName::from(name));
        }
    }

    fn schedule_phase(
        &mut self,
        instance: ActionInstanceId,
        spec: &AbilitySpec,
        phase: AbilityPhase,
        cancel_previous: bool,
    ) -> Result<(), &'static str> {
        if cancel_previous {
            self.enq.cancel(TimerName::from(ABILITY_TIMER));
        }
        let duration = match phase {
            AbilityPhase::Preparing => spec.preparation,
            AbilityPhase::Executing => spec.execution,
            AbilityPhase::Recovering => spec.recovery,
        };
        let indefinite = match (spec.template, phase) {
            (AbilityTemplate::Toggle, AbilityPhase::Executing) => true,
            (AbilityTemplate::Channel, AbilityPhase::Executing) => duration.is_zero(),
            _ => false,
        };
        if indefinite {
            return Ok(());
        }
        if !duration.is_zero() {
            let next = match phase {
                AbilityPhase::Preparing => Some(AbilityPhase::Executing),
                AbilityPhase::Executing => Some(AbilityPhase::Recovering),
                AbilityPhase::Recovering => None,
            };
            self.enq.raise_after(
                KernelEvent::AbilityPhase { instance, next },
                duration,
                Some(TimerName::from(ABILITY_TIMER)),
            );
            return Ok(());
        }
        self.skip_zero_phase(instance, *spec, phase, cancel_previous)
    }

    fn skip_zero_phase(
        &mut self,
        instance: ActionInstanceId,
        spec: AbilitySpec,
        phase: AbilityPhase,
        cancel_previous: bool,
    ) -> Result<(), &'static str> {
        let next = match phase {
            AbilityPhase::Preparing => Some(AbilityPhase::Executing),
            AbilityPhase::Executing => Some(AbilityPhase::Recovering),
            AbilityPhase::Recovering => None,
        };
        match next {
            Some(next_phase) => {
                if let Some(action) = self.intents.action.as_mut() {
                    action.phase = next_phase;
                }
                let duration = match next_phase {
                    AbilityPhase::Preparing => spec.preparation,
                    AbilityPhase::Executing => spec.execution,
                    AbilityPhase::Recovering => spec.recovery,
                };
                let indefinite = match (spec.template, next_phase) {
                    (AbilityTemplate::Toggle, AbilityPhase::Executing) => true,
                    (AbilityTemplate::Channel, AbilityPhase::Executing) => duration.is_zero(),
                    _ => false,
                };
                if indefinite {
                    return Ok(());
                }
                if duration.is_zero() {
                    self.skip_zero_phase(instance, spec, next_phase, cancel_previous)
                } else {
                    self.schedule_phase(instance, &spec, next_phase, cancel_previous)
                }
            }
            None => {
                self.enq.raise(KernelEvent::AbilityFinish(instance));
                Ok(())
            }
        }
    }

    fn move_to_phase(
        &mut self,
        instance: ActionInstanceId,
        next: Option<AbilityPhase>,
    ) -> Result<(), &'static str> {
        let Some(action) = self.intents.action else {
            return Ok(());
        };
        if action.instance != instance {
            return Ok(());
        }
        let spec = self
            .abilities
            .get(action.ability)
            .ok_or("active ability is missing from the runtime")?
            .spec;
        match next {
            Some(phase) => {
                if let Some(action) = self.intents.action.as_mut() {
                    action.phase = phase;
                }
                self.schedule_phase(instance, &spec, phase, true)
            }
            None => {
                self.enq.raise(KernelEvent::AbilityFinish(instance));
                Ok(())
            }
        }
    }

    fn repeat_request(&mut self, ability: AbilityId) -> Result<(), &'static str> {
        let Some(action) = self.intents.action else {
            return Ok(());
        };
        if action.ability != ability {
            return Ok(());
        }
        let spec = self
            .abilities
            .get(ability)
            .ok_or("active ability is missing from the runtime")?
            .spec;
        match (spec.template, action.phase) {
            (AbilityTemplate::Charge, AbilityPhase::Preparing) => {
                if let Some(action) = self.intents.action.as_mut() {
                    action.phase = AbilityPhase::Executing;
                }
                self.schedule_phase(action.instance, &spec, AbilityPhase::Executing, true)
            }
            (AbilityTemplate::Toggle | AbilityTemplate::Channel, AbilityPhase::Executing) => {
                if let Some(action) = self.intents.action.as_mut() {
                    action.phase = AbilityPhase::Recovering;
                }
                self.schedule_phase(action.instance, &spec, AbilityPhase::Recovering, true)
            }
            _ => Ok(()),
        }
    }

    fn finish_ability(&mut self, instance: ActionInstanceId) {
        if self
            .intents
            .action
            .is_some_and(|action| action.instance == instance)
        {
            self.stop_action();
        }
    }
}

pub(crate) fn begin_ability(
    args: &ActionArgs<'_>,
    writer: &mut ActionWriter<'_, '_>,
) -> Result<(), &'static str> {
    let Some(ActorEvent::RequestAbility(ability)) = args.event else {
        return Ok(());
    };
    writer.start_ability(ability)?;
    Ok(())
}

pub(crate) fn end_ability(
    _: &ActionArgs<'_>,
    writer: &mut ActionWriter<'_, '_>,
) -> Result<(), &'static str> {
    writer.stop_action();
    Ok(())
}

pub(crate) fn ability_transition(
    args: &ActionArgs<'_>,
    writer: &mut ActionWriter<'_, '_>,
) -> Result<(), &'static str> {
    match args.internal_ability_event() {
        Some(InternalAbilityEvent::Phase { instance, next }) => {
            writer.move_to_phase(instance, next)?;
        }
        Some(InternalAbilityEvent::Finish(instance)) => {
            writer.finish_ability(instance);
        }
        None => {
            if let Some(ActorEvent::RequestAbility(ability)) = args.event {
                writer.repeat_request(ability)?;
            }
        }
    }
    Ok(())
}

pub(crate) fn action_args<'a>(
    a: &'a Args<'_, Kernel>,
    state: StateKey,
    state_ids: &'a [StateId],
    abilities: &'a AbilityRegistry,
) -> ActionArgs<'a> {
    let (event, internal) = match a.event {
        Envelope::Event(event) => {
            let internal = match event {
                KernelEvent::AbilityPhase { instance, next } => Some(InternalAbilityEvent::Phase {
                    instance: *instance,
                    next: *next,
                }),
                KernelEvent::AbilityFinish(instance) => {
                    Some(InternalAbilityEvent::Finish(*instance))
                }
                _ => None,
            };
            (event.public(), internal)
        }
        _ => (None, None),
    };
    ActionArgs {
        event,
        state,
        movement: a.context.intents.movement,
        action: a.context.intents.action,
        permissions: &a.context.permissions,
        config: a.config,
        state_ids,
        abilities,
        internal,
    }
}

pub(crate) fn run_actions(
    a: &Args<'_, Kernel>,
    enq: &mut Enq<'_, Kernel>,
    state: StateKey,
    state_ids: &[StateId],
    abilities: &AbilityRegistry,
    actions: &[RegisteredAction],
) -> Result<Option<ActorPatch>, &'static str> {
    let mut args = action_args(a, state, state_ids, abilities);
    let mut writer = ActionWriter {
        enq,
        abilities,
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
