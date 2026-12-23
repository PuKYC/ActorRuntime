//! Runtime state, request/event messages, and structured failure reasons.

use std::collections::BTreeMap;

use bevy::prelude::{Component, Entity, Message};

use crate::{
    AbilityId, AbilityPhase, ActionInstanceId, ActorOrder, AttributeId, CooldownKind, EffectError,
    EffectId, EffectInstanceId, EffectReceipt,
};

use super::targeting::{AbilityTargets, ResolvedTargets};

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

/// Extended request carrying self, multi-entity, position, or direction
/// target data. The original [`GameplayAbilityRequest`] remains source
/// compatible for single-target and no-target abilities.
#[derive(Clone, Debug, Message, PartialEq)]
pub struct GameplayAbilityTargetRequest {
    pub actor: Entity,
    pub ability: AbilityId,
    pub order: ActorOrder,
    pub targets: AbilityTargets,
    pub expires_tick: Option<u64>,
}

impl GameplayAbilityTargetRequest {
    pub fn new(
        actor: Entity,
        ability: AbilityId,
        order: ActorOrder,
        targets: AbilityTargets,
    ) -> Self {
        Self {
            actor,
            ability,
            order,
            targets,
            expires_tick: None,
        }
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
    PermissionRevoked,
    InternalError,
    StateLost,
    Isolation,
    Despawned,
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
    CooldownChanged {
        kind: CooldownKind,
        remaining_ticks: u64,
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
    /// Primary entity target, retained for compatibility with single-target
    /// callers. Multi-target abilities list all entities in `targets`.
    pub target: Option<Entity>,
    /// Deterministically ordered, duplicate-free entity targets.
    pub targets: Vec<Entity>,
    /// Optional ground/world position target.
    pub position: Option<[f32; 3]>,
    /// Optional direction target.
    pub direction: Option<[f32; 3]>,
    pub phase: AbilityPhase,
    pub started_tick: u64,
    pub executed_tick: Option<u64>,
    pub costs: Box<[ReservedCost]>,
    pub periodic_next_tick: Option<u64>,
    /// Currently tracked lifecycle-bound effects. Entries are removed as soon
    /// as their effect instance is consumed, rejected, or no longer live.
    pub bound_effects: Vec<BoundEffectRuntime>,
    /// Parallel stable binding IDs for `bound_effects`.
    pub(crate) bound_ids: Vec<u64>,
    /// Cooldown rules whose requests have already been created for this cast.
    pub(crate) started_cooldown_rules: Vec<usize>,
    /// Confirmed cooldown effect instances owned by this cast. Used to exclude
    /// the cast's own cooldowns when revalidating at execution time.
    pub(crate) cooldown_instances: Vec<EffectInstanceId>,
}

impl ActiveAbilityRuntime {
    pub(crate) fn binding_index(&self, binding_id: u64) -> Option<usize> {
        self.bound_ids.iter().position(|&id| id == binding_id)
    }

    pub(crate) fn remove_binding(&mut self, binding_id: u64) -> Option<BoundEffectRuntime> {
        let index = self.binding_index(binding_id)?;
        self.bound_ids.remove(index);
        Some(self.bound_effects.remove(index))
    }

    pub(crate) fn push_binding(&mut self, binding_id: u64, bound: BoundEffectRuntime) {
        self.bound_ids.push(binding_id);
        self.bound_effects.push(bound);
    }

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
    pub targets: ResolvedTargets,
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
#[component(on_discard = super::plugin::gameplay_state_discarded)]
pub struct GameplayAbilityState {
    pub(crate) pending: Vec<PendingActivation>,
    pub(crate) active: Vec<ActiveAbilityRuntime>,
    pub(crate) pending_stops: Vec<PendingStop>,
    /// Resource spent during the current tick before attribute settlement.
    pub(crate) spent_this_tick: Vec<(AttributeId, f32)>,
    /// Monotonic ID source for lifecycle effect bindings owned by this actor.
    pub(crate) next_binding_id: u64,
}

impl GameplayAbilityState {
    pub(crate) fn allocate_binding_id(&mut self) -> u64 {
        let id = self.next_binding_id;
        self.next_binding_id = self
            .next_binding_id
            .checked_add(1)
            .expect("gameplay binding ID exhausted");
        id
    }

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

/// One effect request waiting for its `EffectReceipt` so cleanup can remove
/// the exact active instance later. `binding_id` is stable across removals of
/// other bindings owned by the same action.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PendingEffectBinding {
    pub actor: Entity,
    pub action: ActionInstanceId,
    pub target: Entity,
    pub effect: EffectId,
    pub binding_id: u64,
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
    pub binding_id: u64,
    pub target: Entity,
    pub effect: EffectId,
    pub order: ActorOrder,
    pub instance: Option<EffectInstanceId>,
}

type BindingKey = (u64, u64, u64);

fn binding_key(actor: Entity, action: ActionInstanceId, binding_id: u64) -> BindingKey {
    (actor.to_bits(), action.0, binding_id)
}

/// Persistent, incrementally indexed set of lifecycle-bound effects that must
/// be cleaned up even after the owning actor's components are removed or
/// invalidated. The reverse instance index allows effect lifecycle events to
/// release bindings in logarithmic time without scanning every active cast.
#[derive(bevy::prelude::Resource, Default)]
pub(crate) struct GameplayBindingIndex {
    pub bindings: BTreeMap<BindingKey, TrackedBinding>,
    by_instance: BTreeMap<(u64, EffectInstanceId), BindingKey>,
}

impl GameplayBindingIndex {
    pub(crate) fn track(&mut self, binding: TrackedBinding) {
        let key = binding_key(binding.actor, binding.action, binding.binding_id);
        if let Some(previous) = self.bindings.insert(key, binding)
            && let Some(instance) = previous.instance
        {
            self.by_instance
                .remove(&(previous.target.to_bits(), instance));
        }
    }

    pub(crate) fn record_instance(
        &mut self,
        actor: Entity,
        action: ActionInstanceId,
        binding_id: u64,
        target: Entity,
        instance: EffectInstanceId,
    ) {
        let key = binding_key(actor, action, binding_id);
        if let Some(binding) = self.bindings.get_mut(&key) {
            if let Some(previous) = binding.instance
                && previous != instance
            {
                self.by_instance
                    .remove(&(binding.target.to_bits(), previous));
            }
            binding.instance = Some(instance);
            self.by_instance.insert((target.to_bits(), instance), key);
        }
    }

    pub(crate) fn remove_actor(&mut self, actor: Entity) -> Vec<TrackedBinding> {
        let actor_bits = actor.to_bits();
        let mut removed = Vec::new();
        let mut keys = Vec::new();
        for (key, binding) in &self.bindings {
            if key.0 == actor_bits {
                keys.push(*key);
                removed.push(*binding);
            }
        }
        for key in keys {
            if let Some(binding) = self.bindings.remove(&key)
                && let Some(instance) = binding.instance
            {
                self.by_instance
                    .remove(&(binding.target.to_bits(), instance));
            }
        }
        removed
    }

    pub(crate) fn remove_action(
        &mut self,
        actor: Entity,
        action: ActionInstanceId,
    ) -> Vec<TrackedBinding> {
        let actor_bits = actor.to_bits();
        let mut removed = Vec::new();
        let mut keys = Vec::new();
        for (key, binding) in &self.bindings {
            if key.0 == actor_bits && key.1 == action.0 {
                keys.push(*key);
                removed.push(*binding);
            }
        }
        for key in keys {
            if let Some(binding) = self.bindings.remove(&key)
                && let Some(instance) = binding.instance
            {
                self.by_instance
                    .remove(&(binding.target.to_bits(), instance));
            }
        }
        removed
    }

    pub(crate) fn remove_binding(
        &mut self,
        actor: Entity,
        action: ActionInstanceId,
        binding_id: u64,
    ) -> Option<TrackedBinding> {
        let key = binding_key(actor, action, binding_id);
        let binding = self.bindings.remove(&key)?;
        if let Some(instance) = binding.instance {
            self.by_instance
                .remove(&(binding.target.to_bits(), instance));
        }
        Some(binding)
    }

    /// Remove the binding that owns an exact effect instance after the effect
    /// ended, expired, was removed, dispelled, or replaced.
    pub(crate) fn unbind_instance(
        &mut self,
        target: Entity,
        instance: EffectInstanceId,
    ) -> Option<TrackedBinding> {
        let key = self.by_instance.remove(&(target.to_bits(), instance))?;
        self.bindings.remove(&key)
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PeriodicJob {
    pub actor: Entity,
    pub action: ActionInstanceId,
    pub ability: AbilityId,
    pub interval: u64,
}

/// Sparse activity bookkeeping for actors that currently have gameplay work.
/// Idle actors that once used abilities stay out of the per-tick maintenance
/// sets.
#[derive(bevy::prelude::Resource, Default)]
pub(crate) struct GameplayActivityIndex {
    pub active: BTreeMap<u64, Entity>,
    pub pending: BTreeMap<u64, Entity>,
    pub spent: BTreeMap<u64, Entity>,
    pub periodic: BTreeMap<(u64, u64, u64), PeriodicJob>,
    pub periodic_by_action: BTreeMap<(u64, u64), u64>,
}

impl GameplayActivityIndex {
    pub(crate) fn refresh_actor(&mut self, actor: Entity, active: bool, pending: bool) {
        let key = actor.to_bits();
        if active {
            self.active.insert(key, actor);
        } else {
            self.active.remove(&key);
        }
        if pending {
            self.pending.insert(key, actor);
        } else {
            self.pending.remove(&key);
        }
    }

    pub(crate) fn mark_spent(&mut self, actor: Entity) {
        self.spent.insert(actor.to_bits(), actor);
    }

    pub(crate) fn schedule_periodic(
        &mut self,
        actor: Entity,
        action: ActionInstanceId,
        ability: AbilityId,
        due_tick: u64,
        interval: u64,
    ) {
        self.remove_periodic_action(actor, action);
        let key = (due_tick, actor.to_bits(), action.0);
        self.periodic.insert(
            key,
            PeriodicJob {
                actor,
                action,
                ability,
                interval,
            },
        );
        self.periodic_by_action
            .insert((actor.to_bits(), action.0), due_tick);
    }

    pub(crate) fn remove_periodic_action(&mut self, actor: Entity, action: ActionInstanceId) {
        let action_key = (actor.to_bits(), action.0);
        if let Some(due) = self.periodic_by_action.remove(&action_key) {
            self.periodic.remove(&(due, actor.to_bits(), action.0));
        }
    }

    pub(crate) fn pop_next_due(&mut self, now: u64) -> Option<((u64, u64, u64), PeriodicJob)> {
        let key = *self.periodic.keys().next()?;
        if key.0 > now {
            return None;
        }
        let job = self.periodic.remove(&key)?;
        self.periodic_by_action.remove(&(key.1, key.2));
        Some((key, job))
    }

    pub(crate) fn remove_actor_aux(&mut self, actor: Entity) {
        let bits = actor.to_bits();
        self.active.remove(&bits);
        self.pending.remove(&bits);
        self.spent.remove(&bits);
        let actions: Vec<_> = self
            .periodic_by_action
            .keys()
            .filter(|(actor_bits, _)| *actor_bits == bits)
            .copied()
            .collect();
        for action_key in actions {
            if let Some(due) = self.periodic_by_action.remove(&action_key) {
                self.periodic.remove(&(due, action_key.0, action_key.1));
            }
        }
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
    pub target_request_cursor: bevy::ecs::message::MessageCursor<GameplayAbilityTargetRequest>,
    pub cooldown_request_cursor: bevy::ecs::message::MessageCursor<super::GameplayCooldownRequest>,
    pub effect_event_cursor: bevy::ecs::message::MessageCursor<crate::EffectEvent>,
}

#[derive(bevy::prelude::Resource, Default)]
pub(crate) struct GameplayAbilityProducer(pub(crate) Option<crate::ActorProducer>);
