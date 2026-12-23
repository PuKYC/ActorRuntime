//! Deterministic gameplay ability target configuration, resolution, and
//! stage-specific revalidation.
//!
//! Position and direction values are opaque game data. Spatial queries,
//! collision checks, line of sight, and pathfinding are intentionally left to
//! host systems.

use std::any::TypeId;

use bevy::prelude::{Entity, World};

use crate::{ActorInstance, ActorRuntime, TagQuery, TagSet};

use super::state::AbilityFailureReason;

/// Supported target data classes.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum AbilityTargetKind {
    SelfTarget,
    /// One entity target.
    #[default]
    Entity,
    /// Zero or more entity targets.
    Entities,
    /// One ground/world position.
    Position,
    /// One direction vector.
    Direction,
}

/// Incoming target data attached to a request.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum AbilityTargets {
    SelfTarget,
    Entity(Entity),
    Entities(Vec<Entity>),
    Position([f32; 3]),
    Direction([f32; 3]),
    #[default]
    None,
}

impl AbilityTargets {
    pub fn self_target() -> Self {
        Self::SelfTarget
    }

    pub fn entity(target: Entity) -> Self {
        Self::Entity(target)
    }

    pub fn entities(targets: impl IntoIterator<Item = Entity>) -> Self {
        Self::Entities(targets.into_iter().collect())
    }

    pub fn position(position: [f32; 3]) -> Self {
        Self::Position(position)
    }

    pub fn direction(direction: [f32; 3]) -> Self {
        Self::Direction(direction)
    }
}

/// Business validation hook for a target entity. Arguments are
/// `(world, caster, target)`; returning `false` rejects that target.
pub type AbilityTargetValidator = fn(&World, Entity, Entity) -> bool;

/// Policy for a target that becomes invalid after ability activation.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub enum AbilityTargetInvalidation {
    /// Cancel the active ability when a target is lost. This is the default
    /// and preserves the v2.5.3 single-target behavior.
    #[default]
    Cancel,
    /// Drop invalid targets and continue with the remaining valid targets.
    SkipInvalid,
    /// Drop invalid targets and allow the ability to execute with no target.
    AllowEmpty,
    /// Keep the previously recorded position; only valid for position targets.
    KeepPosition,
}

/// Full compiled targeting policy. The legacy
/// [`AbilityTargetPolicy`](super::AbilityTargetPolicy) fields stay available on
/// [`GameplayAbilityDefinition`](super::GameplayAbilityDefinition) and remain
/// synchronized with this extended policy.
#[derive(Clone)]
pub struct AbilityTargeting {
    pub kind: AbilityTargetKind,
    pub required: bool,
    pub allow_self: bool,
    pub require_alive: bool,
    pub required_components: Box<[TypeId]>,
    pub required_tags: TagQuery,
    pub blocked_tags: TagQuery,
    pub min_targets: usize,
    /// `None` means no explicit upper bound. Entity/Self kinds still cap at 1
    /// during validation and compilation.
    pub max_targets: Option<usize>,
    pub invalidation: AbilityTargetInvalidation,
    pub validators: Box<[AbilityTargetValidator]>,
}

impl std::fmt::Debug for AbilityTargeting {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AbilityTargeting")
            .field("kind", &self.kind)
            .field("required", &self.required)
            .field("allow_self", &self.allow_self)
            .field("require_alive", &self.require_alive)
            .field("required_components", &self.required_components)
            .field("required_tags", &self.required_tags)
            .field("blocked_tags", &self.blocked_tags)
            .field("min_targets", &self.min_targets)
            .field("max_targets", &self.max_targets)
            .field("invalidation", &self.invalidation)
            .field("validator_count", &self.validators.len())
            .finish()
    }
}

impl Default for AbilityTargeting {
    fn default() -> Self {
        Self {
            kind: AbilityTargetKind::Entity,
            required: false,
            allow_self: true,
            require_alive: true,
            required_components: Box::default(),
            required_tags: TagQuery::default(),
            blocked_tags: TagQuery::default(),
            min_targets: 0,
            max_targets: None,
            invalidation: AbilityTargetInvalidation::Cancel,
            validators: Box::default(),
        }
    }
}

impl AbilityTargeting {
    pub fn new(kind: AbilityTargetKind) -> Self {
        let required = matches!(
            kind,
            AbilityTargetKind::Position | AbilityTargetKind::Direction
        );
        Self {
            kind,
            required,
            ..Self::default()
        }
    }
}

type ActiveTargetFields = (
    Option<Entity>,
    Vec<Entity>,
    Option<[f32; 3]>,
    Option<[f32; 3]>,
);

/// Fully resolved and deterministically ordered target data for one ability
/// instance.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ResolvedTargets {
    pub entities: Vec<Entity>,
    pub position: Option<[f32; 3]>,
    pub direction: Option<[f32; 3]>,
}

impl ResolvedTargets {
    pub(crate) fn from_legacy(target: Option<Entity>) -> AbilityTargets {
        match target {
            Some(target) => AbilityTargets::Entity(target),
            None => AbilityTargets::None,
        }
    }

    pub(crate) fn primary_target(&self) -> Option<Entity> {
        self.entities.first().copied()
    }

    pub(crate) fn into_active_fields(self) -> ActiveTargetFields {
        let primary = self.primary_target();
        (primary, self.entities, self.position, self.direction)
    }
}

fn validate_position(value: [f32; 3]) -> Result<[f32; 3], AbilityFailureReason> {
    if value.iter().all(|component| component.is_finite()) {
        Ok(value)
    } else {
        Err(AbilityFailureReason::InvalidTarget)
    }
}

fn validate_direction(value: [f32; 3]) -> Result<[f32; 3], AbilityFailureReason> {
    if !value.iter().all(|component| component.is_finite()) {
        return Err(AbilityFailureReason::InvalidTarget);
    }
    let length_squared = value[0] * value[0] + value[1] * value[1] + value[2] * value[2];
    if !length_squared.is_finite() || length_squared <= 1e-12 {
        return Err(AbilityFailureReason::InvalidTarget);
    }
    Ok(value)
}

fn validate_candidate(
    world: &World,
    runtime: &ActorRuntime,
    actor: Entity,
    targeting: &AbilityTargeting,
    target: Entity,
) -> Result<(), AbilityFailureReason> {
    if target == actor && !targeting.allow_self {
        return Err(AbilityFailureReason::InvalidTarget);
    }
    let Ok(entity_ref) = world.get_entity(target) else {
        return Err(AbilityFailureReason::TargetExpired);
    };
    if let Some(instance) = world.get::<ActorInstance>(target) {
        if instance.fault().is_some() {
            return Err(AbilityFailureReason::TargetExpired);
        }
        if targeting.require_alive && instance.is_dead(runtime) {
            return Err(AbilityFailureReason::TargetExpired);
        }
    }
    for &type_id in targeting.required_components.iter() {
        if !entity_ref.contains_type_id(type_id) {
            return Err(AbilityFailureReason::InvalidTarget);
        }
    }
    if !targeting.required_tags.is_empty() || !targeting.blocked_tags.is_empty() {
        let tags = world.get::<TagSet>(target);
        if !targeting.required_tags.is_empty()
            && !tags.is_some_and(|tags| tags.has_all(&targeting.required_tags))
        {
            return Err(AbilityFailureReason::InvalidTarget);
        }
        if !targeting.blocked_tags.is_empty()
            && tags.is_some_and(|tags| !tags.has_none(&targeting.blocked_tags))
        {
            return Err(AbilityFailureReason::InvalidTarget);
        }
    }
    for validator in targeting.validators.iter() {
        if !validator(world, actor, target) {
            return Err(AbilityFailureReason::InvalidTarget);
        }
    }
    Ok(())
}

fn resolve_entities(
    world: &World,
    runtime: &ActorRuntime,
    actor: Entity,
    targeting: &AbilityTargeting,
    mut candidates: Vec<Entity>,
) -> Result<ResolvedTargets, AbilityFailureReason> {
    // Deterministic order: ascending Entity bits, duplicate-free.
    candidates.sort_unstable_by_key(|entity| entity.to_bits());
    candidates.dedup();
    let mut valid = Vec::with_capacity(candidates.len());
    let mut first_failure = None;
    for candidate in candidates {
        match validate_candidate(world, runtime, actor, targeting, candidate) {
            Ok(()) => valid.push(candidate),
            Err(reason) => {
                if first_failure.is_none() {
                    first_failure = Some(reason);
                }
                if targeting.invalidation == AbilityTargetInvalidation::Cancel {
                    return Err(reason);
                }
                // KeepPosition is rejected at build time for entity targets.
            }
        }
    }
    if let Some(max) = targeting.max_targets {
        valid.truncate(max);
    }
    let min = if targeting.required {
        targeting.min_targets.max(1)
    } else {
        targeting.min_targets
    };
    if valid.len() < min && targeting.invalidation != AbilityTargetInvalidation::AllowEmpty {
        return Err(first_failure.unwrap_or(AbilityFailureReason::InvalidTarget));
    }
    Ok(ResolvedTargets {
        entities: valid,
        position: None,
        direction: None,
    })
}

pub(crate) fn resolve_targets(
    world: &World,
    runtime: &ActorRuntime,
    actor: Entity,
    targeting: &AbilityTargeting,
    incoming: &AbilityTargets,
) -> Result<ResolvedTargets, AbilityFailureReason> {
    match targeting.kind {
        AbilityTargetKind::SelfTarget => {
            if matches!(
                incoming,
                AbilityTargets::Position(_) | AbilityTargets::Direction(_)
            ) {
                return Err(AbilityFailureReason::InvalidTarget);
            }
            resolve_entities(world, runtime, actor, targeting, vec![actor])
        }
        AbilityTargetKind::Entity | AbilityTargetKind::Entities => {
            let candidates = match incoming {
                AbilityTargets::SelfTarget => vec![actor],
                AbilityTargets::Entity(entity) => vec![*entity],
                AbilityTargets::Entities(entities) => entities.clone(),
                AbilityTargets::None => Vec::new(),
                AbilityTargets::Position(_) | AbilityTargets::Direction(_) => {
                    return Err(AbilityFailureReason::InvalidTarget);
                }
            };
            if targeting.kind == AbilityTargetKind::Entity && candidates.len() > 1 {
                return Err(AbilityFailureReason::InvalidTarget);
            }
            resolve_entities(world, runtime, actor, targeting, candidates)
        }
        AbilityTargetKind::Position => match incoming {
            AbilityTargets::Position(position) => Ok(ResolvedTargets {
                entities: Vec::new(),
                position: Some(validate_position(*position)?),
                direction: None,
            }),
            AbilityTargets::None
                if targeting.invalidation == AbilityTargetInvalidation::AllowEmpty =>
            {
                Ok(ResolvedTargets::default())
            }
            _ => Err(AbilityFailureReason::InvalidTarget),
        },
        AbilityTargetKind::Direction => match incoming {
            AbilityTargets::Direction(direction) => Ok(ResolvedTargets {
                entities: Vec::new(),
                position: None,
                direction: Some(validate_direction(*direction)?),
            }),
            AbilityTargets::None
                if targeting.invalidation == AbilityTargetInvalidation::AllowEmpty =>
            {
                Ok(ResolvedTargets::default())
            }
            _ => Err(AbilityFailureReason::InvalidTarget),
        },
    }
}

/// Revalidate targets recorded on an active ability. Returns the updated
/// target set (filtering invalid entities for SkipInvalid/AllowEmpty).
pub(crate) fn revalidate_targets(
    world: &World,
    runtime: &ActorRuntime,
    actor: Entity,
    targeting: &AbilityTargeting,
    previous: &ResolvedTargets,
) -> Result<ResolvedTargets, AbilityFailureReason> {
    match targeting.kind {
        AbilityTargetKind::SelfTarget => {
            validate_candidate(world, runtime, actor, targeting, actor)?;
            Ok(ResolvedTargets {
                entities: vec![actor],
                position: None,
                direction: None,
            })
        }
        AbilityTargetKind::Entity | AbilityTargetKind::Entities => {
            let mut valid = Vec::with_capacity(previous.entities.len());
            let mut first_failure = None;
            for &entity in &previous.entities {
                match validate_candidate(world, runtime, actor, targeting, entity) {
                    Ok(()) => valid.push(entity),
                    Err(reason) => {
                        if first_failure.is_none() {
                            first_failure = Some(reason);
                        }
                        if targeting.invalidation == AbilityTargetInvalidation::Cancel {
                            return Err(reason);
                        }
                    }
                }
            }
            if valid.len() < previous.entities.len()
                && valid.is_empty()
                && targeting.invalidation != AbilityTargetInvalidation::AllowEmpty
            {
                return Err(first_failure.unwrap_or(AbilityFailureReason::TargetExpired));
            }
            Ok(ResolvedTargets {
                entities: valid,
                position: None,
                direction: None,
            })
        }
        AbilityTargetKind::Position => {
            if let Some(position) = previous.position {
                Ok(ResolvedTargets {
                    entities: Vec::new(),
                    position: Some(validate_position(position)?),
                    direction: None,
                })
            } else if matches!(
                targeting.invalidation,
                AbilityTargetInvalidation::AllowEmpty | AbilityTargetInvalidation::KeepPosition
            ) {
                Ok(ResolvedTargets::default())
            } else {
                Err(AbilityFailureReason::InvalidTarget)
            }
        }
        AbilityTargetKind::Direction => {
            if let Some(direction) = previous.direction {
                Ok(ResolvedTargets {
                    entities: Vec::new(),
                    position: None,
                    direction: Some(validate_direction(direction)?),
                })
            } else if targeting.invalidation == AbilityTargetInvalidation::AllowEmpty {
                Ok(ResolvedTargets::default())
            } else {
                Err(AbilityFailureReason::InvalidTarget)
            }
        }
    }
}
