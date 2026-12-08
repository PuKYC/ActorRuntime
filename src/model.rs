use bevy::prelude::Component;

macro_rules! id {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
        pub struct $name(pub(crate) u32);
        impl $name {
            pub const fn index(self) -> usize {
                self.0 as usize
            }
        }
    };
}

// IDs refer to one compiled ActorRuntime, not to persistent save data.
id!(StateKey);
id!(CapabilityId);
id!(EventId);
id!(ArchetypeId);

/// The identity of a particular action on a particular Actor. Never reused by
/// that Actor, including across death and revival.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ActionInstanceId(pub(crate) u64);

/// Events producers can put into the public inbox. Permission coordination
/// events are deliberately not part of this type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActorEvent {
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
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MovementIntent {
    #[default]
    Idle,
    Run,
    Fly,
    Swim,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionKind {
    Attack,
    Heavy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActionIntent {
    pub kind: ActionKind,
    pub instance: ActionInstanceId,
}

/// Ordered notifications from stable macrosteps. Continuous behavior should
/// read the authoritative intents on the Actor, not replay these notifications.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActorEffect {
    Movement(MovementIntent),
    ActionStarted(ActionIntent),
    ActionStopped(ActionIntent),
    Signal(u64),
}

#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Intents {
    pub(crate) movement: MovementIntent,
    pub(crate) action: Option<ActionIntent>,
}
