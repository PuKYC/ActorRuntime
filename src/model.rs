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
id!(AbilityId);
id!(EventId);
id!(ArchetypeId);

/// The identity of a particular action on a particular Actor. Never reused by
/// that Actor, including across death and revival.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct ActionInstanceId(pub(crate) u64);

/// Shared behavior template for an ability. All templates use the
/// parameterized ExecutingAbility phases; the template records the intended
/// behavior class for asset authors and future phase policies.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum AbilityTemplate {
    Instant,
    #[default]
    Cast,
    Charge,
    Channel,
    Toggle,
}

/// The active phase inside the shared ExecutingAbility state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AbilityPhase {
    Preparing,
    Executing,
    Recovering,
}

/// Portable timing data for one ability, exposed to registered actions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AbilitySpec {
    pub template: AbilityTemplate,
    pub preparation: std::time::Duration,
    pub execution: std::time::Duration,
    pub recovery: std::time::Duration,
}

/// Events producers can put into the public inbox. Requests are fallible;
/// permission coordination and action-phase completion are deliberately not
/// part of this type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActorEvent {
    Move,
    Stop,
    Fly,
    Land,
    Swim,
    LeaveWater,
    RequestAbility(AbilityId),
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
pub struct ActionIntent {
    pub ability: AbilityId,
    pub instance: ActionInstanceId,
    pub phase: AbilityPhase,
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
