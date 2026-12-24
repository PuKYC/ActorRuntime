//! Translation between actor state and the kernel's checked snapshot API.
use super::inbox::{Inbox, Work};
use crate::{
    adapter::{ABILITY_TIMER, ActorContext, Kernel, KernelEvent},
    model::Intents,
    permissions::PermissionScratch,
    timers::TimerQueue,
    *,
};
use bevy::prelude::*;
use plusthree::{LogicalTimer, Snapshot, SnapshotParts, Status, TimerEvent, ir::StateSet};
pub use plusthree::{TimerKey, TimerName, ir::TimerId};
use std::{collections::HashMap, time::Duration};

impl ActorProducer {
    pub fn into_parts(self) -> ActorProducerParts {
        self.to_parts()
    }
    pub fn to_parts(&self) -> ActorProducerParts {
        ActorProducerParts::new(self.id, self.sequence)
    }
    pub fn from_parts(p: ActorProducerParts) -> Result<Self, RestoreError> {
        if p.sequence == u64::MAX {
            return Err(RestoreError::allocator("sequence", "exhausted"));
        }
        Ok(Self {
            id: p.id,
            sequence: p.sequence,
        })
    }
    pub fn restore_parts(&mut self, p: ActorProducerParts) -> Result<(), RestoreError> {
        if p.id != self.id || p.sequence < self.sequence {
            return Err(RestoreError::allocator(
                "producer",
                "different producer or sequence regression",
            ));
        }
        *self = Self::from_parts(p)?;
        Ok(())
    }
}
impl ExtensionIdAllocator {
    pub fn into_parts(self) -> ExtensionIdAllocatorParts {
        self.to_parts()
    }
    pub fn to_parts(&self) -> ExtensionIdAllocatorParts {
        ExtensionIdAllocatorParts::new(self.next_producer, self.next_source_token)
    }
    pub fn from_parts(p: ExtensionIdAllocatorParts) -> Result<Self, RestoreError> {
        if p.next_producer == u32::MAX || p.next_source_token == u64::MAX {
            return Err(RestoreError::allocator("extensions", "exhausted"));
        }
        Ok(Self {
            next_producer: p.next_producer,
            next_source_token: p.next_source_token,
        })
    }
    pub fn restore_parts(&mut self, p: ExtensionIdAllocatorParts) -> Result<(), RestoreError> {
        if p.next_producer < self.next_producer || p.next_source_token < self.next_source_token {
            return Err(RestoreError::allocator("extensions", "counter regression"));
        }
        *self = Self::from_parts(p)?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ActorIntentsParts {
    pub movement: MovementIntent,
    pub action: Option<ActionIntent>,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ActorContextParts {
    pub intents: ActorIntentsParts,
    pub last_action: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActorTimerEvent {
    Builtin(TimerId),
    Raise(ActorEvent),
    AbilityPhase {
        instance: ActionInstanceId,
        next: Option<AbilityPhase>,
    },
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActorTimerParts {
    pub key: TimerKey,
    pub delay: Duration,
    pub event: ActorTimerEvent,
}

/// Only active configurations are representable. Actor charts have no children or history.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ActorMachineParts {
    pub config: Vec<StateKey>,
    pub context: ActorContextParts,
    pub timers: Vec<ActorTimerParts>,
    pub next_seq: u32,
}
impl ActorMachineParts {
    pub fn new() -> Self {
        Self::default()
    }
}

#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct ActorParts {
    pub archetype: ArchetypeId,
    pub spawn_tick: u64,
    pub machine: ActorMachineParts,
    pub permissions: PermissionParts,
}
impl ActorParts {
    pub fn new(archetype: ArchetypeId, machine: ActorMachineParts) -> Self {
        Self {
            archetype,
            machine,
            spawn_tick: 0,
            permissions: PermissionParts::new(),
        }
    }
}
#[derive(Clone, Copy)]
pub struct ActorView<'a>(&'a ActorInstance);
impl<'a> ActorView<'a> {
    /// Active state keys in declaration order, including ancestors.
    pub fn active_states(self) -> impl Iterator<Item = StateKey> + 'a {
        self.0
            .runtime_ids
            .get()
            .into_iter()
            .flatten()
            .enumerate()
            .filter_map(move |(i, id)| {
                self.0
                    .snapshot
                    .as_ref()?
                    .config()
                    .contains(*id)
                    .then_some(StateKey(i as u32))
            })
    }
    /// Pending kernel timers, in snapshot order. Host deadlines live in RuntimeParts.
    pub fn timers(self) -> impl Iterator<Item = (&'a TimerKey, Duration)> + 'a {
        self.0
            .snapshot
            .iter()
            .flat_map(|s| s.timers())
            .map(|t| (&t.key, t.delay))
    }
    pub fn archetype(self) -> ArchetypeId {
        self.0.archetype
    }
    pub fn spawn_tick(self) -> u64 {
        self.0.spawn_tick
    }
    pub fn sources(self) -> impl Iterator<Item = (SourceToken, &'a PermissionSource)> {
        self.0.sources.iter().map(|(&id, s)| (id, s))
    }
    pub fn context(self) -> Option<ActorContextParts> {
        let c = self.0.snapshot.as_ref()?.context();
        Some(ActorContextParts {
            intents: ActorIntentsParts {
                movement: c.intents.movement,
                action: c.intents.action,
            },
            last_action: c.last_action,
        })
    }
    pub fn to_parts(self) -> Result<ActorParts, CaptureError> {
        self.0.to_parts()
    }
}
impl ActorInstance {
    pub fn view(&self) -> ActorView<'_> {
        ActorView(self)
    }
    pub fn to_parts(&self) -> Result<ActorParts, CaptureError> {
        let s = self.snapshot.as_ref().ok_or(CaptureError::InvalidActor)?;
        if s.status() != Status::Active
            || s.output().is_some()
            || s.error().is_some()
            || !s.children().is_empty()
            || !s.state_inputs().is_empty()
            || s.histories().next().is_some()
            || s.actor_ids().next().is_some()
        {
            return Err(CaptureError::UnsupportedState);
        }
        let config = self.view().active_states().collect();
        let mut timers = Vec::with_capacity(s.timers().len());
        for t in s.timers() {
            let event = match &t.event {
                TimerEvent::Builtin(id) => ActorTimerEvent::Builtin(*id),
                TimerEvent::Raise(KernelEvent::AbilityPhase { instance, next }) => {
                    ActorTimerEvent::AbilityPhase {
                        instance: *instance,
                        next: *next,
                    }
                }
                TimerEvent::Raise(e) => {
                    ActorTimerEvent::Raise(e.public().ok_or(CaptureError::UnsupportedState)?)
                }
                _ => return Err(CaptureError::UnsupportedState),
            };
            timers.push(ActorTimerParts {
                key: t.key.clone(),
                delay: t.delay,
                event,
            });
        }
        Ok(ActorParts {
            archetype: self.archetype,
            spawn_tick: self.spawn_tick,
            permissions: PermissionParts {
                sources: self
                    .view()
                    .sources()
                    .map(|(id, s)| PermissionSourceParts::new(id, s.clone()))
                    .collect(),
            },
            machine: ActorMachineParts {
                config,
                context: self.view().context().ok_or(CaptureError::InvalidActor)?,
                timers,
                next_seq: s.next_seq(),
            },
        })
    }
    pub fn into_parts(self) -> Result<ActorParts, CaptureError> {
        self.to_parts()
    }

    /// Validate the detached actor. Use world restoration to install its host deadlines.
    pub fn from_parts(runtime: &ActorRuntime, p: ActorParts) -> Result<Self, RestoreError> {
        let base = runtime
            .base(p.archetype)
            .ok_or(RestoreError::UnknownArchetype)?;
        let sources = p.permissions.into_sources(runtime)?;
        let m = p.machine;
        let mut config = StateSet::with_capacity(runtime.state_count());
        for key in m.config {
            let id = runtime.state_id(key).ok_or(RestoreError::InvalidMachine)?;
            if config.contains(id) {
                return Err(RestoreError::InvalidMachine);
            }
            config.insert(id);
        }
        let ActorContextParts {
            intents: ActorIntentsParts { movement, action },
            last_action,
        } = m.context;
        let mut phase = None;
        if let Some(a) = action {
            let spec = runtime
                .ability_spec(a.ability)
                .ok_or(RestoreError::InvalidActor)?;
            if a.instance.raw() == 0
                || a.instance.raw() != last_action
                || (a.phase == AbilityPhase::Preparing && spec.initial_phase() != a.phase)
            {
                return Err(RestoreError::InvalidActor);
            }
            if !spec.is_indefinite(a.phase) {
                let delay = spec.phase_duration(a.phase);
                if delay.is_zero() {
                    return Err(RestoreError::InvalidActor);
                }
                phase = Some((a.instance, spec.next_phase(a.phase), delay));
            }
        }
        let mut scratch = PermissionScratch::default();
        let (permissions, modifiers) =
            runtime.derive_permissions(base, &sources, Some(&config), action, &mut scratch);
        let intents = Intents { movement, action };
        let mut parts = SnapshotParts::<Kernel>::new(
            config,
            ActorContext {
                permissions: permissions.clone(),
                intents,
                last_action,
            },
        );
        parts.next_seq = m.next_seq;
        for t in m.timers {
            let event = match (&t.key, t.event) {
                (TimerKey::Builtin(id), ActorTimerEvent::Builtin(event))
                    if *id == event
                        && parts
                            .config
                            .iter()
                            .flat_map(|state| runtime.machine.def().timers_of(state))
                            .any(|def| {
                                def.id == event && def.delay == plusthree::ir::Delay::Fixed(t.delay)
                            }) =>
                {
                    TimerEvent::Builtin(event)
                }
                (TimerKey::Id(name), ActorTimerEvent::Raise(e))
                    if !name.as_str().is_empty()
                        && !name.as_str().starts_with("__actor_runtime.")
                        && !matches!(e, ActorEvent::Die | ActorEvent::Revive)
                        && runtime.valid_event(e) =>
                {
                    TimerEvent::Raise(e.into())
                }
                (TimerKey::Id(name), ActorTimerEvent::AbilityPhase { instance, next })
                    if name.as_str() == ABILITY_TIMER
                        && phase.take() == Some((instance, next, t.delay)) =>
                {
                    TimerEvent::Raise(KernelEvent::AbilityPhase { instance, next })
                }
                _ => return Err(RestoreError::InvalidTimer),
            };
            parts.timers.push(LogicalTimer {
                key: t.key,
                event,
                delay: t.delay,
            });
        }
        if phase.is_some() {
            return Err(RestoreError::InvalidTimer);
        }
        let snapshot = Snapshot::from_parts(runtime.machine.def(), parts)
            .map_err(|e| RestoreError::parts("machine", "snapshot", e.to_string()))?;
        if runtime.needs_fallback(&snapshot)
            || runtime.dead(&snapshot)
                && (intents != Intents::default() || !snapshot.timers().is_empty())
        {
            return Err(RestoreError::InvalidActor);
        }
        Ok(Self {
            archetype: p.archetype,
            runtime_ids: runtime.state_ids.clone(),
            snapshot: Some(snapshot),
            sources,
            modifiers,
            spawn_tick: p.spawn_tick,
            fault: None,
            #[cfg(feature = "ability-gameplay")]
            activation_grants: vec![],
            #[cfg(feature = "ability-gameplay")]
            denied_ability_activations: vec![],
        })
    }
    pub(crate) fn owned_by(&self, runtime: &ActorRuntime) -> bool {
        self.belongs_to(runtime)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimerQueueEntryParts<E = Entity> {
    pub target: E,
    pub key: TimerKey,
    pub remaining_ticks: u64,
}
impl<E> TimerQueueEntryParts<E> {
    pub fn try_map_entities<T, X>(
        self,
        mut f: impl FnMut(E) -> Result<T, X>,
    ) -> Result<TimerQueueEntryParts<T>, X> {
        Ok(TimerQueueEntryParts {
            target: f(self.target)?,
            key: self.key,
            remaining_ticks: self.remaining_ticks,
        })
    }
}
/// Live entries in global scheduling order. Vector position replaces stale generations.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct TimerQueueParts<E = Entity> {
    pub entries: Vec<TimerQueueEntryParts<E>>,
}
impl<E> TimerQueueParts<E> {
    pub fn new(entries: Vec<TimerQueueEntryParts<E>>) -> Self {
        Self { entries }
    }
    pub fn try_map_entities<T, X>(
        self,
        mut f: impl FnMut(E) -> Result<T, X>,
    ) -> Result<TimerQueueParts<T>, X> {
        Ok(TimerQueueParts::new(
            self.entries
                .into_iter()
                .map(|e| e.try_map_entities(&mut f))
                .collect::<Result<_, X>>()?,
        ))
    }
}
#[derive(Clone, Debug, PartialEq)]
pub enum InboxParts<E = Entity> {
    Actor(E, ActorOrder, ActorEvent),
    Capability(E, ActorOrder, CapabilityUpdate),
}
impl<E> InboxParts<E> {
    pub fn try_map_entities<T, X>(
        self,
        mut f: impl FnMut(E) -> Result<T, X>,
    ) -> Result<InboxParts<T>, X> {
        Ok(match self {
            Self::Actor(e, o, v) => InboxParts::Actor(f(e)?, o, v),
            Self::Capability(e, o, v) => InboxParts::Capability(f(e)?, o, v),
        })
    }
}
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct RuntimeParts<E = Entity> {
    pub tick: u64,
    /// Step used for scheduling future delays. Existing deadlines count logical ticks.
    pub fixed_timestep: Duration,
    pub timers: TimerQueueParts<E>,
    pub initial: Vec<(E, ActorEffect)>,
    pub inbox: Vec<InboxParts<E>>,
    pub allocator: ExtensionIdAllocatorParts,
}
impl<E> RuntimeParts<E> {
    pub fn new(tick: u64, allocator: ExtensionIdAllocatorParts) -> Self {
        Self {
            tick,
            fixed_timestep: super::DEFAULT_TIMESTEP,
            allocator,
            timers: TimerQueueParts::new(vec![]),
            initial: vec![],
            inbox: vec![],
        }
    }
    pub fn try_map_entities<T, X>(
        self,
        mut f: impl FnMut(E) -> Result<T, X>,
    ) -> Result<RuntimeParts<T>, X> {
        Ok(RuntimeParts {
            tick: self.tick,
            fixed_timestep: self.fixed_timestep,
            allocator: self.allocator,
            timers: self.timers.try_map_entities(&mut f)?,
            initial: self
                .initial
                .into_iter()
                .map(|(e, v)| Ok((f(e)?, v)))
                .collect::<Result<_, X>>()?,
            inbox: self
                .inbox
                .into_iter()
                .map(|i| i.try_map_entities(&mut f))
                .collect::<Result<_, X>>()?,
        })
    }
}
impl RuntimeParts {
    pub fn capture(world: &World) -> Result<Self, CaptureError> {
        if !world
            .get_resource::<Schedules>()
            .is_some_and(|s| s.contains(FixedUpdate))
        {
            return Err(CaptureError::RuntimeBusy);
        }
        let i = world
            .get_resource::<Inbox>()
            .ok_or(CaptureError::UnsupportedState)?;
        if !i
            .actor_cursor
            .is_empty(world.get_resource().ok_or(CaptureError::UnsupportedState)?)
            || !i
                .capability_cursor
                .is_empty(world.get_resource().ok_or(CaptureError::UnsupportedState)?)
        {
            return Err(CaptureError::PendingExternalMessages);
        }
        let out = world
            .get_resource::<ActorEffects>()
            .ok_or(CaptureError::UnsupportedState)?;
        let mut p = Self::new(
            out.tick,
            world
                .get_resource::<ExtensionIdAllocator>()
                .ok_or(CaptureError::UnsupportedState)?
                .to_parts(),
        );
        p.initial.clone_from(&out.initial);
        p.fixed_timestep = super::timestep(
            world.get_resource(),
            world.get_resource().ok_or(CaptureError::UnsupportedState)?,
        );
        let rt = world
            .get_resource::<ActorRuntime>()
            .ok_or(CaptureError::UnsupportedState)?;
        for work in i.work.iter().chain(&i.deferred) {
            // Match run_actor: queued messages can outlive their actor, even
            // when the host entity survives removal of ActorInstance.
            p.inbox.push(match work {
                Work::Actor(m) => {
                    if world.get::<ActorInstance>(m.target).is_none() {
                        continue;
                    }
                    if !rt.valid_event(m.event) {
                        return Err(CaptureError::InvalidInbox);
                    }
                    InboxParts::Actor(m.target, m.order, m.event)
                }
                Work::Capability(m) => {
                    if world.get::<ActorInstance>(m.target).is_none() {
                        continue;
                    }
                    if let CapabilityUpdate::Set(_, source) = &m.update {
                        rt.validate_source(source)
                            .map_err(|_| CaptureError::InvalidInbox)?;
                    }
                    InboxParts::Capability(m.target, m.order, m.update.clone())
                }
                _ => return Err(CaptureError::RuntimeBusy),
            });
        }
        let mut live: Vec<_> = out.timers.live_entries().collect();
        if live.len() != out.timers.live_len() {
            return Err(CaptureError::RuntimeBusy);
        }
        live.sort_unstable_by_key(|t| t.1);
        for (t, _) in live {
            p.timers.entries.push(TimerQueueEntryParts {
                target: t.entity,
                key: t.key.clone(),
                remaining_ticks: t
                    .due_tick
                    .checked_sub(p.tick)
                    .ok_or(CaptureError::RuntimeBusy)?,
            });
        }
        Ok(p)
    }
    pub(crate) fn prepare(
        self,
        runtime: &ActorRuntime,
        actors: &[crate::parts::EntityParts],
        allocator: ExtensionIdAllocator,
    ) -> Result<PreparedRuntime, RestoreError> {
        let mut expected = HashMap::new();
        let mut owners = HashMap::new();
        for entry in actors {
            if let Some(a) = &entry.actor {
                owners.insert(entry.entity, a);
                if a.spawn_tick > self.tick {
                    return Err(RestoreError::InvalidActor);
                }
                for t in &a.machine.timers {
                    let total = super::reconcile::deadline(0, self.fixed_timestep, t.delay)
                        .ok_or(RestoreError::InvalidTimer)?;
                    if expected
                        .insert((entry.entity, t.key.clone()), total)
                        .is_some()
                    {
                        return Err(RestoreError::InvalidTimer);
                    }
                }
            }
        }
        if self.tick >= u64::MAX - 1 {
            return Err(RestoreError::runtime("tick", "exhausted"));
        }
        let mut timers = TimerQueue::default();
        for t in self.timers.entries {
            if expected
                .remove(&(t.target, t.key.clone()))
                .is_none_or(|total| t.remaining_ticks > total)
                || t.remaining_ticks == 0
            {
                return Err(RestoreError::InvalidTimer);
            }
            timers.schedule(
                t.target,
                t.key,
                self.tick
                    .checked_add(t.remaining_ticks)
                    .ok_or(RestoreError::InvalidTimer)?,
            );
        }
        if !expected.is_empty() {
            return Err(RestoreError::InvalidTimer);
        }
        for (e, v) in &self.initial {
            let a = owners.get(e).ok_or(RestoreError::UnresolvedEntity)?;
            if a.spawn_tick != self.tick {
                return Err(RestoreError::InvalidActor);
            }
            match v {
                ActorEffect::ActionStarted(i)
                | ActorEffect::ActionPhaseChanged(i)
                | ActorEffect::ActionExecuted(i)
                | ActorEffect::ActionStopped(i)
                    if i.instance.raw() == 0
                        || i.instance.raw() > a.machine.context.last_action
                        || runtime.ability_spec(i.ability).is_none() =>
                {
                    return Err(RestoreError::InvalidActor);
                }
                ActorEffect::Movement(m) if *m != a.machine.context.intents.movement => {
                    return Err(RestoreError::InvalidActor);
                }
                _ => {}
            }
        }
        let mut inbox = Inbox::default();
        for item in self.inbox {
            let work = match item {
                InboxParts::Actor(target, order, event) if runtime.valid_event(event) => {
                    Work::Actor(ActorMessage {
                        target,
                        order,
                        event,
                    })
                }
                InboxParts::Capability(target, order, update) => {
                    if let CapabilityUpdate::Set(_, s) = &update {
                        runtime
                            .validate_source(s)
                            .map_err(|why| RestoreError::permission(Some(target), "inbox", why))?;
                    }
                    Work::Capability(CapabilityMessage {
                        target,
                        order,
                        update,
                    })
                }
                _ => return Err(RestoreError::InvalidActor),
            };
            if !owners.contains_key(&work.target()) {
                return Err(RestoreError::UnresolvedEntity);
            }
            inbox.work.push(work);
        }
        Ok(PreparedRuntime {
            out: ActorEffects {
                tick: self.tick,
                initial: self.initial,
                timers,
                ..Default::default()
            },
            inbox,
            allocator,
        })
    }
}
pub(crate) struct PreparedRuntime {
    out: ActorEffects,
    inbox: Inbox,
    allocator: ExtensionIdAllocator,
}
impl PreparedRuntime {
    pub(crate) fn install(self, w: &mut World) {
        w.insert_resource(self.out);
        w.resource_mut::<Inbox>().work = self.inbox.work;
        w.insert_resource(self.allocator);
    }
}
