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

use super::{
    ActorEffects, Tick,
    reconcile::{Reconciler, Stabilizer},
};

pub(super) const RUNTIME_DISCARDED: &str = "ActorRuntime was removed or replaced";
pub(super) const ACTOR_DETACHED: &str = "ActorInstance was detached";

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
    fault: Option<String>,
}

impl ActorInstance {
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
