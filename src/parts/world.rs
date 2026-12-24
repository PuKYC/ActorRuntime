use super::PreparedRuntime;
use crate::*;
use bevy::prelude::*;

/// One host entity. Non-actor targets may also hold effects, attributes and tags.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct EntityParts<E = Entity> {
    pub entity: E,
    pub actor: Option<ActorParts>,
    #[cfg(feature = "attributes")]
    pub attributes: Option<AttributeParts>,
    #[cfg(feature = "tags")]
    pub tags: Option<TagParts>,
    #[cfg(feature = "effects")]
    pub effects: Option<ActiveEffectsParts<E>>,
    #[cfg(feature = "ability-gameplay")]
    pub gameplay: Option<GameplayAbilityParts<E>>,
}
impl<E> EntityParts<E> {
    pub fn new(entity: E) -> Self {
        Self {
            entity,
            actor: None,
            #[cfg(feature = "attributes")]
            attributes: None,
            #[cfg(feature = "tags")]
            tags: None,
            #[cfg(feature = "effects")]
            effects: None,
            #[cfg(feature = "ability-gameplay")]
            gameplay: None,
        }
    }
    pub fn try_map_entities<T, X>(
        self,
        mut f: impl FnMut(E) -> Result<T, X>,
    ) -> Result<EntityParts<T>, X> {
        Ok(EntityParts {
            entity: f(self.entity)?,
            actor: self.actor,
            #[cfg(feature = "attributes")]
            attributes: self.attributes,
            #[cfg(feature = "tags")]
            tags: self.tags,
            #[cfg(feature = "effects")]
            effects: self
                .effects
                .map(|v| v.try_map_entities(&mut f))
                .transpose()?,
            #[cfg(feature = "ability-gameplay")]
            gameplay: self
                .gameplay
                .map(|v| v.try_map_entities(&mut f))
                .transpose()?,
        })
    }
}

/// Complete logical state for one runtime. `E` can be a host identity during storage.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct WorldParts<E = Entity> {
    pub machine_id: String,
    pub runtime: RuntimeParts<E>,
    pub entities: Vec<EntityParts<E>>,
    #[cfg(feature = "effects")]
    pub effects: Option<EffectRuntimeParts>,
    #[cfg(feature = "ability-gameplay")]
    pub gameplay_producer: Option<ActorProducerParts>,
}
impl<E> WorldParts<E> {
    pub fn new(machine_id: impl Into<String>, runtime: RuntimeParts<E>) -> Self {
        Self {
            machine_id: machine_id.into(),
            runtime,
            entities: vec![],
            #[cfg(feature = "effects")]
            effects: None,
            #[cfg(feature = "ability-gameplay")]
            gameplay_producer: None,
        }
    }
    /// Map every occurrence, including references to external host entities.
    pub fn try_map_entities<T, X>(
        self,
        mut f: impl FnMut(E) -> Result<T, X>,
    ) -> Result<WorldParts<T>, X> {
        Ok(WorldParts {
            machine_id: self.machine_id,
            runtime: self.runtime.try_map_entities(&mut f)?,
            entities: self
                .entities
                .into_iter()
                .map(|e| e.try_map_entities(&mut f))
                .collect::<Result<_, X>>()?,
            #[cfg(feature = "effects")]
            effects: self.effects,
            #[cfg(feature = "ability-gameplay")]
            gameplay_producer: self.gameplay_producer,
        })
    }
}
fn managed(w: &World) -> impl Iterator<Item = Entity> + '_ {
    w.archetypes()
        .iter()
        .filter(|a| {
            let has = |id: Option<_>| id.is_some_and(|id| a.contains(id));
            if has(w.component_id::<ActorInstance>()) {
                return true;
            }
            #[cfg(feature = "attributes")]
            if has(w.component_id::<AttributeSet>()) {
                return true;
            }
            #[cfg(feature = "tags")]
            if has(w.component_id::<TagSet>()) {
                return true;
            }
            #[cfg(feature = "effects")]
            if has(w.component_id::<ActiveEffects>()) {
                return true;
            }
            #[cfg(feature = "ability-gameplay")]
            if has(w.component_id::<GameplayAbilityState>()) {
                return true;
            }
            false
        })
        .flat_map(|a| a.entities().iter().map(|e| e.id()))
}
impl WorldParts {
    /// Capture between fixed updates. Unread external requests remain the host's responsibility.
    pub fn capture(w: &World) -> Result<Self, CaptureError> {
        let rt = w
            .get_resource::<ActorRuntime>()
            .ok_or(CaptureError::UnsupportedState)?;
        let mut p = Self::new(rt.machine_id(), RuntimeParts::capture(w)?);
        #[cfg(feature = "effects")]
        {
            p.effects = EffectRuntimeParts::capture(w)?;
        }
        #[cfg(feature = "ability-gameplay")]
        {
            p.gameplay_producer = crate::ability_gameplay::parts::producer(w)?;
        }
        for e in managed(w) {
            let mut item = EntityParts::new(e);
            if let Some(a) = w.get::<ActorInstance>(e) {
                if !a.owned_by(rt) {
                    return Err(CaptureError::InvalidActor);
                }
                item.actor = Some(a.to_parts()?);
            }
            #[cfg(feature = "attributes")]
            {
                item.attributes = w.get::<AttributeSet>(e).map(AttributeSet::to_parts);
            }
            #[cfg(feature = "tags")]
            {
                item.tags = w.get::<TagSet>(e).map(TagSet::to_parts);
            }
            #[cfg(feature = "effects")]
            {
                item.effects = w.get::<ActiveEffects>(e).map(ActiveEffects::to_parts);
            }
            #[cfg(feature = "ability-gameplay")]
            {
                item.gameplay = w
                    .get::<GameplayAbilityState>(e)
                    .map(|s| s.to_parts(rt.gameplay_ability_registry()))
                    .transpose()?;
                if let Some(s) = &mut item.gameplay {
                    if !s.pending.is_empty() {
                        return Err(CaptureError::RuntimeBusy);
                    }
                    for a in &mut s.active {
                        a.cooldown_instances.retain(|&id| {
                            w.get::<ActiveEffects>(e)
                                .is_some_and(|v| v.get(id).is_some())
                        });
                    }
                }
            }
            p.entities.push(item);
        }
        p.entities.sort_unstable_by_key(|e| e.entity);
        Ok(p)
    }
    /// Prepare a complete installation into a fresh runtime. The exclusive borrow
    /// prevents the destination changing between validation and commit.
    pub fn prepare(self, w: &mut World) -> Result<RestorePlan<'_>, RestoreError> {
        let rt = w
            .get_resource::<ActorRuntime>()
            .ok_or(RestoreError::IncompatibleRuntime)?;
        if rt.machine_id() != self.machine_id {
            return Err(RestoreError::IncompatibleRuntime);
        }
        if managed(w).next().is_some() {
            return Err(RestoreError::runtime(
                "destination",
                "runtime components already installed",
            ));
        }
        let dest = RuntimeParts::capture(w)
            .map_err(|e| RestoreError::runtime("destination", e.to_string()))?;
        if dest.fixed_timestep != self.runtime.fixed_timestep {
            return Err(RestoreError::runtime(
                "fixed_timestep",
                "destination step differs from captured step",
            ));
        }
        if dest.tick != 0
            || !dest.inbox.is_empty()
            || !dest.initial.is_empty()
            || !dest.timers.entries.is_empty()
        {
            return Err(RestoreError::runtime(
                "destination",
                "requires an unused runtime",
            ));
        }
        let mut allocator = ExtensionIdAllocator::from_parts(dest.allocator)?;
        allocator.restore_parts(self.runtime.allocator)?;
        let mut seen = std::collections::HashSet::new();
        for e in &self.entities {
            if w.get_entity(e.entity).is_err() {
                return Err(RestoreError::UnresolvedEntity);
            }
            if !seen.insert(e.entity) {
                return Err(RestoreError::DuplicateInstance);
            }
        }
        let tick = self.runtime.tick;
        #[cfg(feature = "effects")]
        let effects = crate::effects::parts::PreparedEffects::prepare(w, rt, &self)?;
        #[cfg(feature = "ability-gameplay")]
        let mut gameplay = crate::ability_gameplay::parts::PreparedGameplay::prepare(w, rt, &self)?;
        let runtime = self.runtime.prepare(rt, &self.entities, allocator)?;
        let mut entries = Vec::with_capacity(self.entities.len());
        for e in self.entities {
            entries.push(PreparedEntity {
                entity: e.entity,
                actor: e
                    .actor
                    .map(|a| ActorInstance::from_parts(rt, a))
                    .transpose()?,
                #[cfg(feature = "attributes")]
                attributes: e
                    .attributes
                    .map(|p| AttributeSet::from_parts(rt.attribute_registry(), p))
                    .transpose()?,
                #[cfg(feature = "tags")]
                tags: e
                    .tags
                    .map(|p| TagSet::from_parts(rt.tag_registry(), p))
                    .transpose()?,
                #[cfg(feature = "effects")]
                effects: e.effects.map(|p| p.into_component()),
                #[cfg(feature = "ability-gameplay")]
                gameplay: gameplay.states.remove(&e.entity),
            });
        }
        Ok(RestorePlan {
            world: w,
            tick,
            runtime,
            entries,
            #[cfg(feature = "effects")]
            effects,
            #[cfg(feature = "ability-gameplay")]
            gameplay,
        })
    }
    pub fn restore(self, w: &mut World) -> Result<RestoreReceipt, RestoreError> {
        Ok(self.prepare(w)?.apply())
    }
}
struct PreparedEntity {
    entity: Entity,
    actor: Option<ActorInstance>,
    #[cfg(feature = "attributes")]
    attributes: Option<AttributeSet>,
    #[cfg(feature = "tags")]
    tags: Option<TagSet>,
    #[cfg(feature = "effects")]
    effects: Option<ActiveEffects>,
    #[cfg(feature = "ability-gameplay")]
    gameplay: Option<GameplayAbilityState>,
}
/// Dropping the plan abandons the restore without writes.
#[must_use = "call apply to install the validated state"]
pub struct RestorePlan<'w> {
    world: &'w mut World,
    tick: u64,
    runtime: PreparedRuntime,
    entries: Vec<PreparedEntity>,
    #[cfg(feature = "effects")]
    effects: Option<crate::effects::parts::PreparedEffects>,
    #[cfg(feature = "ability-gameplay")]
    gameplay: crate::ability_gameplay::parts::PreparedGameplay,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct RestoreReceipt {
    pub tick: u64,
    pub entities: usize,
    pub actors: usize,
}
impl RestorePlan<'_> {
    /// Commit validated components and indexes. Host observers must not interfere
    /// with the installation (e.g. despawn a destination during insertion).
    pub fn apply(self) -> RestoreReceipt {
        let w = self.world;
        let mut receipt = RestoreReceipt {
            tick: self.tick,
            entities: self.entries.len(),
            actors: 0,
        };
        self.runtime.install(w);
        for entry in self.entries {
            let mut e = w.entity_mut(entry.entity);
            if let Some(a) = entry.actor {
                e.insert(a);
                receipt.actors += 1;
            }
            #[cfg(feature = "attributes")]
            if let Some(a) = entry.attributes {
                e.insert(a);
            }
            #[cfg(feature = "tags")]
            if let Some(t) = entry.tags {
                e.insert(t);
            }
            #[cfg(feature = "effects")]
            if let Some(a) = entry.effects {
                e.insert(a);
            }
            #[cfg(feature = "ability-gameplay")]
            if let Some(s) = entry.gameplay {
                e.insert(s);
            }
        }
        #[cfg(feature = "effects")]
        if let Some(p) = self.effects {
            p.install(w);
        }
        #[cfg(feature = "ability-gameplay")]
        self.gameplay.install(w);
        receipt
    }
}
