use bevy::prelude::Component;

macro_rules! id {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
        pub struct $name(pub(crate) u32);
        impl $name {
            pub const fn index(self) -> usize {
                self.0 as usize
            }

            /// Construct an identifier from its raw compiled-runtime index.
            ///
            /// IDs are validated against the owning runtime when restored
            /// from public Parts.
            pub const fn from_raw(raw: u32) -> Self {
                Self(raw)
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

impl ActionInstanceId {
    /// Construct an action instance identifier from its raw sequential value.
    pub const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    /// Raw sequential value, useful for host persistence DTOs.
    pub const fn raw(self) -> u64 {
        self.0
    }
}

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

impl AbilitySpec {
    /// The phase entered when the shared executing state starts.
    pub fn initial_phase(&self) -> AbilityPhase {
        use AbilityTemplate as T;
        match self.template {
            T::Instant | T::Channel | T::Toggle => AbilityPhase::Executing,
            T::Cast | T::Charge if self.preparation.is_zero() => AbilityPhase::Executing,
            T::Cast | T::Charge => AbilityPhase::Preparing,
        }
    }

    /// Timed duration of a phase. `Instant` ignores all configured durations.
    pub fn phase_duration(&self, phase: AbilityPhase) -> std::time::Duration {
        if self.template == AbilityTemplate::Instant {
            return std::time::Duration::ZERO;
        }
        match phase {
            AbilityPhase::Preparing => self.preparation,
            AbilityPhase::Executing => self.execution,
            AbilityPhase::Recovering => self.recovery,
        }
    }

    /// The next phase, or `None` when the ability finishes after `phase`.
    pub fn next_phase(&self, phase: AbilityPhase) -> Option<AbilityPhase> {
        use AbilityTemplate as T;
        match (self.template, phase) {
            (T::Instant, _) => None,
            (_, AbilityPhase::Preparing) => Some(AbilityPhase::Executing),
            (_, AbilityPhase::Executing) => Some(AbilityPhase::Recovering),
            (_, AbilityPhase::Recovering) => None,
        }
    }

    /// Whether `phase` lasts until an explicit repeat request instead of
    /// scheduling a deadline. Toggle holds `Executing` indefinitely; Channel
    /// does so when its execution duration is zero.
    pub fn is_indefinite(&self, phase: AbilityPhase) -> bool {
        use AbilityTemplate as T;
        match (self.template, phase) {
            (T::Toggle, AbilityPhase::Executing) => true,
            (T::Channel, AbilityPhase::Executing) => self.execution.is_zero(),
            _ => false,
        }
    }

    /// The phase entered by repeating the active request in `phase`.
    /// Templates without a repeat transition ignore repeat requests.
    pub fn repeat_transition(&self, phase: AbilityPhase) -> Option<AbilityPhase> {
        use AbilityTemplate as T;
        match (self.template, phase) {
            (T::Charge, AbilityPhase::Preparing) => Some(AbilityPhase::Executing),
            (T::Channel | T::Toggle, AbilityPhase::Executing) => Some(AbilityPhase::Recovering),
            _ => None,
        }
    }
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
    /// Cancel the currently active ability action, if any. No active action is
    /// a harmless no-op. Otherwise this performs the same cleanup as a normal
    /// ability finish, including emitting `ActionStopped`.
    CancelAbility,
    Die,
    Revive,
    Custom {
        id: EventId,
        payload: u64,
    },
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
///
/// Action lifecycle is reported per instance: `ActionStarted` on creation,
/// `ActionPhaseChanged` when the same instance enters another phase,
/// `ActionExecuted` exactly once when the ability reaches its execution stage,
/// and `ActionStopped` when the instance ends. An `Instant` ability emits
/// `ActionStarted`, `ActionExecuted`, and `ActionStopped` in that order within
/// the same tick. It starts directly in `Executing`, so no phase change is
/// emitted. Its `ActionExecuted` intent carries the `Executing` phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActorEffect {
    Movement(MovementIntent),
    ActionStarted(ActionIntent),
    ActionPhaseChanged(ActionIntent),
    ActionExecuted(ActionIntent),
    ActionStopped(ActionIntent),
    Signal(u64),
}

#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Intents {
    pub(crate) movement: MovementIntent,
    pub(crate) action: Option<ActionIntent>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn spec(template: AbilityTemplate, ms: (u64, u64, u64)) -> AbilitySpec {
        AbilitySpec {
            template,
            preparation: Duration::from_millis(ms.0),
            execution: Duration::from_millis(ms.1),
            recovery: Duration::from_millis(ms.2),
        }
    }

    #[test]
    fn ability_specs_centralize_phase_and_repeat_policy() {
        let instant = spec(AbilityTemplate::Instant, (1, 2, 3));
        assert_eq!(instant.initial_phase(), AbilityPhase::Executing);
        assert_eq!(
            instant.phase_duration(AbilityPhase::Executing),
            Duration::ZERO
        );
        assert_eq!(instant.next_phase(AbilityPhase::Executing), None);
        assert_eq!(instant.repeat_transition(AbilityPhase::Executing), None);

        let cast = spec(AbilityTemplate::Cast, (10, 20, 30));
        assert_eq!(cast.initial_phase(), AbilityPhase::Preparing);
        assert_eq!(
            cast.next_phase(AbilityPhase::Preparing),
            Some(AbilityPhase::Executing)
        );
        assert_eq!(
            cast.next_phase(AbilityPhase::Executing),
            Some(AbilityPhase::Recovering)
        );
        assert_eq!(cast.next_phase(AbilityPhase::Recovering), None);
        assert!(!cast.is_indefinite(AbilityPhase::Executing));
        assert_eq!(cast.repeat_transition(AbilityPhase::Preparing), None);

        let charge = spec(AbilityTemplate::Charge, (10, 20, 30));
        assert_eq!(charge.initial_phase(), AbilityPhase::Preparing);
        assert_eq!(
            charge.repeat_transition(AbilityPhase::Preparing),
            Some(AbilityPhase::Executing)
        );
        assert_eq!(charge.repeat_transition(AbilityPhase::Executing), None);

        let channel = spec(AbilityTemplate::Channel, (1, 0, 30));
        assert_eq!(channel.initial_phase(), AbilityPhase::Executing);
        assert!(channel.is_indefinite(AbilityPhase::Executing));
        assert_eq!(
            channel.repeat_transition(AbilityPhase::Executing),
            Some(AbilityPhase::Recovering)
        );
        let timed_channel = spec(AbilityTemplate::Channel, (1, 20, 30));
        assert!(!timed_channel.is_indefinite(AbilityPhase::Executing));

        let toggle = spec(AbilityTemplate::Toggle, (1, 20, 30));
        assert_eq!(toggle.initial_phase(), AbilityPhase::Executing);
        assert!(toggle.is_indefinite(AbilityPhase::Executing));
        assert_eq!(
            toggle.repeat_transition(AbilityPhase::Executing),
            Some(AbilityPhase::Recovering)
        );
    }
}
