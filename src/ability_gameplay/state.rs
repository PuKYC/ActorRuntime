//! Runtime state, request/event messages, and structured failure reasons.

use std::collections::BTreeMap;

use bevy::prelude::{Component, Entity, Message};

use crate::{
    AbilityId, AbilityPhase, ActionInstanceId, ActorOrder, AttributeId, CooldownKind, EffectError,
    EffectId, EffectInstanceId, EffectReceipt,
};

/// Public request for one gameplay ability cast or control action.
///
/// Requests are processed deterministically by `(actor, order)`. For an active
/// ability that supports repeat transitions (charge release, channel stop,
/// toggle off), a request for the same ability is treated as a control request
/// and bypasses cooldown/cost/tag checks.
#[derive(Clone, Debug, Message, PartialEq, Eq)]
pub struct GameplayAbilityRequest {
    pub actor: Entity,
    pub ability: AbilityId,
    pub order: ActorOrder,
    pub target: Option<Entity>,
    /// Optional absolute fixed-tick deadline. The request is expired when the
    /// runtime tick is greater than or equal to this value.
    pub expires_tick: Option<u64>,
}

impl GameplayAbilityRequest {
    pub fn new(actor: Entity, ability: AbilityId, order: ActorOrder) -> Self {
        Self {
            actor,
            ability,
            order,
            target: None,
            expires_tick: None,
        }
    }

    pub fn target(mut self, target: Entity) -> Self {
        self.target = Some(target);
        self
    }

    pub fn expires_tick(mut self, tick: u64) -> Self {
        self.expires_tick = Some(tick);
        self
    }
}

/// Structured reason a gameplay request or transition was rejected.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum AbilityFailureReason {
    UnknownAbility,
    ActorUnavailable,
    AbilityNotGranted,
    StateNotAllowed,
    MissingRequiredTag,
    BlockedTag,
    AttributeRequirementNotMet(AttributeId),
    ResourceInsufficient(AttributeId),
    OnCooldown(CooldownKind),
    GlobalCooldown,
    InvalidTarget,
    TargetExpired,
    RequestExpired,
    DuplicateOrder,
}

/// Why an active ability was interrupted instead of finishing normally.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum AbilityInterruptReason {
    Cancelled,
    Death,
    ResourceDepleted(AttributeId),
    TargetLost,
    CooldownBlocked(CooldownKind),
    InternalError,
    StateLost,
    Replaced,
}

/// Diagnostic for a post-commit runtime failure that is not a request
/// rejection. The committed costs are kept; active casts are interrupted and
/// cleaned up as the recovery policy.
#[derive(Clone, Debug, PartialEq)]
pub enum AbilityInternalError {
    CooldownEffectMissing {
        kind: CooldownKind,
    },
    CooldownRejected {
        kind: CooldownKind,
        error: EffectError,
    },
}

/// Message emitted for ability lifecycle and rejections.
#[derive(Clone, Debug, Message, PartialEq)]
pub struct GameplayAbilityEvent {
    pub actor: Entity,
    pub ability: AbilityId,
    pub order: Option<ActorOrder>,
    pub kind: GameplayAbilityEventKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum GameplayAbilityEventKind {
    Rejected(AbilityFailureReason),
    Started {
        action: ActionInstanceId,
    },
    Executed {
        action: ActionInstanceId,
    },
    PhaseChanged {
        action: ActionInstanceId,
        phase: AbilityPhase,
    },
    Finished {
        action: ActionInstanceId,
    },
    Interrupted {
        action: ActionInstanceId,
        reason: AbilityInterruptReason,
    },
    CostCommitted {
        action: ActionInstanceId,
        attribute: AttributeId,
        amount: f32,
    },
    CooldownStarted {
        action: ActionInstanceId,
        kind: CooldownKind,
        ticks: u64,
    },
    EffectTriggered {
        action: ActionInstanceId,
        effect: EffectId,
        target: Entity,
    },
    InternalError {
        action: ActionInstanceId,
        error: AbilityInternalError,
    },
}

/// One reserved cost owned by a pending or active ability cast.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReservedCost {
    pub attribute: AttributeId,
    pub amount: f32,
    pub timing: super::CostTiming,
    pub committed: bool,
    pub released: bool,
}

/// Active effect reference created by a lifecycle binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoundEffectRuntime {
    pub effect: EffectId,
    pub target: Entity,
    pub trigger: super::AbilityEffectTrigger,
    pub remove_on_end: bool,
    pub applied: bool,
    pub instance: Option<EffectInstanceId>,
}

/// Public runtime view of one active cast, tied to its state-machine action.
#[derive(Clone, Debug, PartialEq)]
pub struct ActiveAbilityRuntime {
    pub action: ActionInstanceId,
    pub ability: AbilityId,
    pub target: Option<Entity>,
    pub phase: AbilityPhase,
    pub started_tick: u64,
    pub executed_tick: Option<u64>,
    pub costs: Box<[ReservedCost]>,
    pub periodic_next_tick: Option<u64>,
    pub bound_effects: Box<[BoundEffectRuntime]>,
    /// Cooldown rules whose requests have already been created for this cast.
    pub(crate) started_cooldown_rules: Vec<usize>,
    /// Confirmed cooldown effect instances owned by this cast. Used to exclude
    /// the cast's own cooldowns when revalidating at execution time.
    pub(crate) cooldown_instances: Vec<EffectInstanceId>,
}

impl ActiveAbilityRuntime {
    pub fn reserved(&self, attribute: AttributeId) -> f32 {
        self.costs
            .iter()
            .filter(|cost| !cost.committed && !cost.released && cost.attribute == attribute)
            .map(|cost| cost.amount)
            .sum()
    }

    pub fn committed(&self, attribute: AttributeId) -> f32 {
        self.costs
            .iter()
            .filter(|cost| cost.committed && cost.attribute == attribute)
            .map(|cost| cost.amount)
            .sum()
    }
}

#[derive(Clone, Debug)]
pub(crate) struct PendingActivation {
    pub ability: AbilityId,
    pub target: Option<Entity>,
    pub order: ActorOrder,
    pub costs: Vec<ReservedCost>,
}

#[derive(Clone, Debug)]
pub(crate) struct PendingStop {
    pub action: ActionInstanceId,
    pub reason: AbilityInterruptReason,
}

/// Per-actor runtime state for reservations, active casts and effect bindings.
///
/// The component is attached lazily only to actors that issue gameplay ability
/// requests; actors using only legacy abilities never receive it.
#[derive(Component, Clone, Debug, Default)]
pub struct GameplayAbilityState {
    pub(crate) pending: Vec<PendingActivation>,
    pub(crate) active: Vec<ActiveAbilityRuntime>,
    pub(crate) pending_stops: Vec<PendingStop>,
    /// Resource spent during the current tick before attribute settlement.
    pub(crate) spent_this_tick: Vec<(AttributeId, f32)>,
}

impl GameplayAbilityState {
    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    pub fn active_count(&self) -> usize {
        self.active.len()
    }

    pub fn is_idle(&self) -> bool {
        self.pending.is_empty() && self.active.is_empty()
    }

    pub fn active(&self) -> Option<&ActiveAbilityRuntime> {
        self.active.first()
    }

    pub fn active_abilities(&self) -> &[ActiveAbilityRuntime] {
        &self.active
    }

    pub fn active_by_action(&self, action: ActionInstanceId) -> Option<&ActiveAbilityRuntime> {
        self.active.iter().find(|active| active.action == action)
    }

    /// Total resources currently reserved (but not yet committed) by this
    /// actor's pending and active casts.
    pub fn reserved(&self, attribute: AttributeId) -> f32 {
        let pending: f32 = self
            .pending
            .iter()
            .flat_map(|pending| pending.costs.iter())
            .filter(|cost| !cost.committed && !cost.released && cost.attribute == attribute)
            .map(|cost| cost.amount)
            .sum();
        let active: f32 = self
            .active
            .iter()
            .map(|active| active.reserved(attribute))
            .sum();
        pending + active
    }

    /// Current settled resource value minus all outstanding reservations.
    pub fn available(&self, attribute: AttributeId, attributes: &crate::AttributeSet) -> f32 {
        (attributes.current(attribute) - self.reserved(attribute)).max(0.0)
    }

    /// Committed cost total for one attribute, excluding AttributeSet effects.
    pub fn committed(&self, attribute: AttributeId) -> f32 {
        self.active
            .iter()
            .map(|active| active.committed(attribute))
            .sum()
    }

    pub(crate) fn spent_this_tick(&self, attribute: AttributeId) -> f32 {
        self.spent_this_tick
            .iter()
            .filter(|(id, _)| *id == attribute)
            .map(|(_, amount)| *amount)
            .sum()
    }

    pub(crate) fn record_spent_this_tick(&mut self, attribute: AttributeId, amount: f32) {
        if let Some((_, total)) = self
            .spent_this_tick
            .iter_mut()
            .find(|(id, _)| *id == attribute)
        {
            *total += amount;
        } else {
            self.spent_this_tick.push((attribute, amount));
        }
    }

    pub(crate) fn clear_spent_this_tick(&mut self) {
        self.spent_this_tick.clear();
    }

    pub(crate) fn remove_active(
        &mut self,
        action: ActionInstanceId,
    ) -> Option<ActiveAbilityRuntime> {
        let index = self
            .active
            .iter()
            .position(|active| active.action == action)?;
        Some(self.active.remove(index))
    }
}

/// One effect request waiting for its `EffectEvent` so cleanup can remove the
/// exact active instance later.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PendingEffectBinding {
    pub actor: Entity,
    pub action: ActionInstanceId,
    pub target: Entity,
    pub effect: EffectId,
    pub bound_index: usize,
    pub remove_when_applied: bool,
}

/// One cooldown apply request waiting for its `EffectReceipt`. `CooldownStarted`
/// is only published once the receipt confirms the protected cooldown effect
/// was actually applied.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PendingCooldown {
    pub actor: Entity,
    pub action: ActionInstanceId,
    pub ability: AbilityId,
    pub kind: CooldownKind,
    pub ticks: u64,
}

/// One remove-on-end binding whose effect instance must remain removable even
/// if the owning actor loses its runtime state (death, despawn, or isolation).
#[derive(Clone, Copy, Debug)]
pub(crate) struct TrackedBinding {
    pub actor: Entity,
    pub action: ActionInstanceId,
    pub bound_index: usize,
    pub target: Entity,
    pub effect: EffectId,
    pub order: ActorOrder,
    pub instance: Option<EffectInstanceId>,
}

/// Persistent index of lifecycle-bound effects that must be cleaned up even
/// after the owning actor's components are removed or invalidated.
#[derive(bevy::prelude::Resource, Default)]
pub(crate) struct GameplayBindingIndex {
    pub bindings: Vec<TrackedBinding>,
}

impl GameplayBindingIndex {
    pub(crate) fn track(&mut self, binding: TrackedBinding) {
        self.bindings.push(binding);
    }

    pub(crate) fn record_instance(
        &mut self,
        actor: Entity,
        action: ActionInstanceId,
        bound_index: usize,
        instance: EffectInstanceId,
    ) {
        if let Some(binding) = self.bindings.iter_mut().find(|binding| {
            binding.actor == actor
                && binding.action == action
                && binding.bound_index == bound_index
                && binding.instance.is_none()
        }) {
            binding.instance = Some(instance);
        }
    }

    pub(crate) fn remove_action(&mut self, actor: Entity, action: ActionInstanceId) {
        self.bindings
            .retain(|binding| !(binding.actor == actor && binding.action == action));
    }

    pub(crate) fn remove_binding(
        &mut self,
        actor: Entity,
        action: ActionInstanceId,
        bound_index: usize,
    ) {
        self.bindings.retain(|binding| {
            !(binding.actor == actor
                && binding.action == action
                && binding.bound_index == bound_index)
        });
    }
}

/// Internal runtime structures used by the plugin's exclusive systems.
#[derive(bevy::prelude::Resource, Default)]
pub(crate) struct GameplayAbilityScratch {
    pub requests: Vec<GameplayAbilityRequest>,
    pub pending_bindings: BTreeMap<(u64, ActorOrder), PendingEffectBinding>,
    pub pending_cooldowns: BTreeMap<(u64, ActorOrder), PendingCooldown>,
    pub receipt_cursor: bevy::ecs::message::MessageCursor<EffectReceipt>,
    pub request_cursor: bevy::ecs::message::MessageCursor<GameplayAbilityRequest>,
}

#[derive(bevy::prelude::Resource, Default)]
pub(crate) struct GameplayAbilityProducer(pub(crate) Option<crate::ActorProducer>);
