//! Actor instance lifecycle: spawning, component discard hooks, and runtime
//! replacement isolation.

use std::{collections::BTreeMap, sync::Arc};

use bevy::{
    ecs::{entity::EntityHashSet, lifecycle::HookContext, world::DeferredWorld},
    prelude::*,
};
use plusthree::Snapshot;
use thiserror::Error;

use crate::{
    ActionIntent, ActorRuntime, ArchetypeId, MovementIntent, MovementModifiers, PermissionSource,
    SourceToken, StateKey, adapter::Kernel, graph::StateIds, model::Intents,
};

#[cfg(feature = "ability-gameplay")]
use crate::{AbilityId, ActionInstanceId, ActorOrder};

use super::{
    ActorEffects, Tick,
    reconcile::{Reconciler, Stabilizer},
};

pub(super) const RUNTIME_DISCARDED: &str = "ActorRuntime was removed or replaced";
pub(super) const ACTOR_DETACHED: &str = "ActorInstance was detached";

/// One pre-validated ability activation grant consumed at the lowest ability
/// start boundary. Grants are keyed by the exact ordered request so unrelated
/// requests in the same tick cannot borrow a valid activation.
#[cfg(feature = "ability-gameplay")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AbilityActivationKind {
    Start,
    Control { action: ActionInstanceId },
}

#[cfg(feature = "ability-gameplay")]
#[derive(Clone, Copy, Debug)]
pub(crate) struct AbilityActivationGrant {
    pub(crate) order: ActorOrder,
    pub(crate) ability: AbilityId,
    pub(crate) kind: AbilityActivationKind,
    pub(crate) tick: u64,
}

/// An actor installed by [`spawn_actor`]. Removing or replacing the component
/// unloads it; a value returned by Bevy's `take` cannot be reinserted as a live actor.
#[derive(Component)]
#[component(on_discard = actor_discarded)]
pub struct ActorInstance {
    pub(super) archetype: ArchetypeId,
    pub(super) runtime_ids: StateIds,
    pub(super) snapshot: Option<Snapshot<Kernel>>,
    pub(super) sources: BTreeMap<SourceToken, PermissionSource>,
    pub(super) modifiers: MovementModifiers,
    pub(super) spawn_tick: u64,
    pub(super) fault: Option<String>,
    #[cfg(feature = "ability-gameplay")]
    pub(super) activation_grants: Vec<AbilityActivationGrant>,
    #[cfg(feature = "ability-gameplay")]
    pub(super) denied_ability_activations: Vec<(ActorOrder, AbilityId, u64)>,
}

#[cfg(feature = "ability-gameplay")]
pub(crate) fn consume_ability_activation(
    grants: &mut Vec<AbilityActivationGrant>,
    order: ActorOrder,
    ability: AbilityId,
    tick: u64,
    current_action: Option<ActionIntent>,
) -> bool {
    let Some(index) = grants
        .iter()
        .position(|grant| grant.order == order && grant.ability == ability && grant.tick == tick)
    else {
        return false;
    };
    let grant = grants.remove(index);
    match grant.kind {
        AbilityActivationKind::Start => current_action.is_none(),
        AbilityActivationKind::Control { action } => current_action
            .is_some_and(|current| current.instance == action && current.ability == ability),
    }
}

#[cfg(feature = "ability-gameplay")]
pub(crate) fn clear_ability_activations(grants: &mut Vec<AbilityActivationGrant>) {
    grants.clear();
}

#[cfg(feature = "ability-gameplay")]
pub(crate) fn take_ability_denial(
    denials: &mut Vec<(ActorOrder, AbilityId, u64)>,
    order: ActorOrder,
    ability: AbilityId,
    tick: u64,
) -> bool {
    let Some(index) = denials
        .iter()
        .position(|&(denied_order, denied_ability, denied_tick)| {
            denied_order == order && denied_ability == ability && denied_tick == tick
        })
    else {
        return false;
    };
    denials.remove(index);
    true
}

impl ActorInstance {
    /// Authorize one ordered ability request to pass the core start boundary.
    /// Gameplay integration calls this only after its own validation succeeds.
    #[cfg(feature = "ability-gameplay")]
    pub(crate) fn grant_ability_activation(&mut self, grant: AbilityActivationGrant) {
        // Replacing an earlier grant for the same key is deterministic: the
        // latest validation for the exact order wins only if the key itself is
        // valid, and duplicate request orders are rejected by the caller.
        self.activation_grants
            .retain(|existing| existing.order != grant.order || existing.ability != grant.ability);
        self.activation_grants.push(grant);
    }

    /// Drop all grants that were not consumed during the current dispatch tick.
    #[cfg(feature = "ability-gameplay")]
    pub(crate) fn clear_ability_activations(&mut self) {
        clear_ability_activations(&mut self.activation_grants);
    }

    #[cfg(feature = "ability-gameplay")]
    pub(crate) fn take_ability_denial(
        &mut self,
        order: ActorOrder,
        ability: AbilityId,
        tick: u64,
    ) -> bool {
        take_ability_denial(&mut self.denied_ability_activations, order, ability, tick)
    }
    pub fn is_active(&self, runtime: &ActorRuntime, state: StateKey) -> bool {
        self.belongs_to(runtime)
            && self.snapshot.as_ref().is_some_and(|snapshot| {
                runtime
                    .state_id(state)
                    .is_some_and(|id| snapshot.config().contains(id))
            })
    }

    pub fn movement(&self) -> MovementIntent {
        self.snapshot
            .as_ref()
            .map_or(MovementIntent::default(), |s| s.context().intents.movement)
    }

    pub fn action(&self) -> Option<ActionIntent> {
        self.snapshot
            .as_ref()
            .and_then(|s| s.context().intents.action)
    }

    pub fn modifiers(&self) -> MovementModifiers {
        self.modifiers
    }

    pub fn has_capability(&self, capability: crate::CapabilityId) -> bool {
        self.snapshot
            .as_ref()
            .is_some_and(|s| s.context().permissions.has_capability(capability))
    }

    /// An isolated actor no longer has a live Snapshot or accepts messages.
    pub fn fault(&self) -> Option<&str> {
        self.fault.as_deref()
    }

    /// Whether isolation came from removing or replacing the ActorRuntime
    /// rather than detaching the component instance.
    #[cfg(feature = "ability-gameplay")]
    pub(crate) fn is_runtime_isolated(&self) -> bool {
        self.fault.as_deref() == Some(RUNTIME_DISCARDED)
    }

    /// Whether this actor belongs to `runtime` and is currently in the
    /// compiler-marked dead state.
    pub fn is_dead(&self, runtime: &ActorRuntime) -> bool {
        self.belongs_to(runtime)
            && self
                .snapshot
                .as_ref()
                .is_some_and(|snapshot| runtime.dead(snapshot))
    }

    pub(super) fn belongs_to(&self, runtime: &ActorRuntime) -> bool {
        // Each compilation owns a distinct ID map, even for identical definitions.
        Arc::ptr_eq(&self.runtime_ids, &runtime.state_ids)
    }

    pub(super) fn isolate(&mut self, fault: String) {
        self.snapshot = None;
        self.sources.clear();
        self.modifiers = MovementModifiers::default();
        self.fault = Some(fault);
    }
}

fn actor_discarded(mut world: DeferredWorld, context: HookContext) {
    let entity = context.entity;
    // Bevy runs discard before extracting the value for take or a component move.
    if let Some(mut actor) = world.get_mut::<ActorInstance>(entity)
        && actor.snapshot.is_some()
    {
        actor.isolate(ACTOR_DETACHED.into());
    }
    if let Some(mut output) = world.get_resource_mut::<ActorEffects>() {
        output.timers.cancel_entity(entity);
        output.initial.retain(|(target, _)| *target != entity);
        output.effects.retain(|(target, _)| *target != entity);
    }
}

pub(crate) fn runtime_discarded(mut world: DeferredWorld, context: HookContext) {
    let Some(runtime) = world.get::<ActorRuntime>(context.entity) else {
        return;
    };
    let Some(component) = world.component_id::<ActorInstance>() else {
        return;
    };
    // This scan only runs on removal/replacement. Use the archetype index so
    // disabled actors are included, even with custom Bevy query filters.
    let archetypes = world.archetypes();
    let Some(with_actors) = archetypes.component_index().get(&component) else {
        return;
    };
    let affected: EntityHashSet = with_actors
        .keys()
        .flat_map(|&id| archetypes[id].entities())
        .map(|entity| entity.id())
        .filter(|&entity| {
            world
                .get::<ActorInstance>(entity)
                .is_some_and(|actor| actor.snapshot.is_some() && actor.belongs_to(runtime))
        })
        .collect();
    for &entity in &affected {
        world
            .get_mut::<ActorInstance>(entity)
            .expect("actor still exists in the discard hook")
            .isolate(RUNTIME_DISCARDED.into());
    }
    if !affected.is_empty()
        && let Some(mut output) = world.get_resource_mut::<ActorEffects>()
    {
        for &entity in &affected {
            // Cancel through the live map, including any timers already in the inbox.
            output.timers.cancel_entity(entity);
        }
        output
            .initial
            .retain(|(target, _)| !affected.contains(target));
        output
            .effects
            .retain(|(target, _)| !affected.contains(target));
    }
}

#[derive(Debug, Error)]
pub enum SpawnError {
    #[error("ActorRuntime is not installed")]
    MissingRuntime,
    #[error("ActorRuntimePlugin is not installed")]
    MissingPlugin,
    #[error("unknown actor archetype {0:?}")]
    UnknownArchetype(ArchetypeId),
    #[error("failed to initialize actor: {0}")]
    Initialization(String),
}

/// Initializes an actor to its first stable configuration before inserting it.
/// A failed initialization installs neither an entity nor its effects/timers.
pub fn spawn_actor(world: &mut World, archetype: ArchetypeId) -> Result<Entity, SpawnError> {
    spawn_actor_with(world, archetype, |world, actor| world.spawn(actor).id())
}

pub(super) fn spawn_actor_with(
    world: &mut World,
    archetype: ArchetypeId,
    insert: impl FnOnce(&mut World, ActorInstance) -> Entity,
) -> Result<Entity, SpawnError> {
    let runtime = world
        .get_resource::<ActorRuntime>()
        .ok_or(SpawnError::MissingRuntime)?;
    let settings = *world
        .get_resource::<super::RuntimeSettings>()
        .ok_or(SpawnError::MissingPlugin)?;
    let output = world
        .get_resource::<ActorEffects>()
        .ok_or(SpawnError::MissingPlugin)?;
    let tick = Tick::new(output.tick, world.get_resource::<Time<Fixed>>(), &settings);
    let base = runtime
        .base(archetype)
        .ok_or(SpawnError::UnknownArchetype(archetype))?;
    let sources = BTreeMap::new();
    // Spawn is an exclusive World API; dispatched events share a Local scratch
    // buffer instead. No World resource is temporarily removed during spawn.
    let mut scratch = Reconciler::default();
    let (permission, mut modifiers) =
        runtime.derive_permissions(base, &sources, None, None, &mut scratch.permissions);
    let mut snapshot = runtime
        .machine
        .initial(permission.clone(), &mut scratch.kernel)
        .map_err(|error| SpawnError::Initialization(error.into()))?;
    let stable = Stabilizer {
        runtime,
        base,
        sources: &sources,
        tick,
    };
    scratch
        .capture(&snapshot, None, tick.now, tick.step)
        .and_then(|()| stable.reconcile(&mut snapshot, &mut modifiers, true, &mut scratch))
        .map_err(SpawnError::Initialization)?;
    let after = snapshot.context().intents;
    let dead = runtime.dead(&snapshot);

    let actor = ActorInstance {
        archetype,
        runtime_ids: Arc::clone(&runtime.state_ids),
        snapshot: Some(snapshot),
        sources,
        modifiers,
        spawn_tick: tick.now,
        fault: None,
        #[cfg(feature = "ability-gameplay")]
        activation_grants: Vec::new(),
        #[cfg(feature = "ability-gameplay")]
        denied_ability_activations: Vec::new(),
    };
    let entity = insert(world, actor);
    // Spawn observers can detach the instance or discard the runtime before
    // spawn returns. Neither case may publish the old actor's initial work.
    if world
        .get::<ActorInstance>(entity)
        .is_some_and(|actor| actor.snapshot.is_some())
    {
        let mut output = world.resource_mut::<ActorEffects>();
        let output = &mut *output;
        scratch.commit(
            entity,
            Intents::default(),
            after,
            dead,
            &mut output.timers,
            &mut output.initial,
            &mut output.deaths,
        );
    }
    Ok(entity)
}
