//! Structured errors for Parts capture, validation, and restoration.

use bevy::prelude::Entity;
use thiserror::Error;

#[cfg(feature = "attributes")]
use crate::attributes::AttributeId;
#[cfg(feature = "tags")]
use crate::tags::TagId;
#[cfg(feature = "ability-gameplay")]
use crate::{AbilityId, ActionInstanceId};
#[cfg(feature = "effects")]
use crate::{EffectInstanceId, SourceToken};

/// Why a set of runtime Parts could not be validated or restored.
///
/// Restoration is transactional: a `RestoreError` never leaves a target World
/// partially restored. Module-specific variants retain the owning runtime,
/// actor, resource, and field path where available.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum RestoreError {
    #[error("invalid actor state")]
    InvalidActor,

    #[error("unknown archetype")]
    UnknownArchetype,

    #[error("invalid machine snapshot")]
    InvalidMachine,

    #[error("invalid timer state")]
    InvalidTimer,

    #[error("unresolved entity reference")]
    UnresolvedEntity,

    #[error("duplicate instance id")]
    DuplicateInstance,

    #[error("incompatible runtime definition")]
    IncompatibleRuntime,

    #[error("invalid {module} parts at {path}: {message}")]
    Parts {
        module: &'static str,
        path: String,
        message: String,
    },

    #[cfg(feature = "attributes")]
    #[error("invalid attribute parts{} at {path}: {message}", attribute.map(|id| format!(" for {id:?}")).unwrap_or_default())]
    Attribute {
        attribute: Option<AttributeId>,
        path: String,
        message: String,
    },

    #[cfg(feature = "tags")]
    #[error("invalid tag parts{} at {path}: {message}", tag.map(|id| format!(" for {id:?}")).unwrap_or_default())]
    Tag {
        tag: Option<TagId>,
        path: String,
        message: String,
    },

    #[error("invalid permission parts for actor {actor:?} at {path}: {message}")]
    Permission {
        actor: Option<Entity>,
        path: String,
        message: String,
    },

    #[error("invalid allocator parts at {path}: {message}")]
    Allocator { path: String, message: String },

    #[cfg(feature = "effects")]
    #[error(
        "invalid effect parts for actor {actor:?}, instance {instance:?}, source {source_token:?} at {path}: {message}"
    )]
    Effect {
        actor: Entity,
        instance: Option<EffectInstanceId>,
        source_token: Option<SourceToken>,
        path: String,
        message: String,
    },

    #[cfg(feature = "ability-gameplay")]
    #[error(
        "invalid ability parts for actor {actor:?}, ability {ability:?}, action {instance:?} at {path}: {message}"
    )]
    Ability {
        actor: Entity,
        ability: Option<AbilityId>,
        instance: Option<ActionInstanceId>,
        path: String,
        message: String,
    },

    #[error("invalid runtime parts at {path}: {message}")]
    Runtime { path: String, message: String },
}

impl RestoreError {
    /// Construct a module-agnostic parts error with a field path.
    pub fn parts(
        module: &'static str,
        path: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self::Parts {
            module,
            path: path.into(),
            message: message.into(),
        }
    }

    pub(crate) fn runtime(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Runtime {
            path: path.into(),
            message: message.into(),
        }
    }

    pub(crate) fn allocator(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Allocator {
            path: path.into(),
            message: message.into(),
        }
    }

    #[cfg(feature = "attributes")]
    pub(crate) fn attribute(
        attribute: Option<AttributeId>,
        path: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self::Attribute {
            attribute,
            path: path.into(),
            message: message.into(),
        }
    }

    #[cfg(feature = "tags")]
    pub(crate) fn tag(
        tag: Option<TagId>,
        path: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self::Tag {
            tag,
            path: path.into(),
            message: message.into(),
        }
    }

    pub(crate) fn permission(
        actor: Option<Entity>,
        path: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self::Permission {
            actor,
            path: path.into(),
            message: message.into(),
        }
    }
}

/// Why a live World could not be captured into [`WorldParts`](super::WorldParts).
///
/// Capture is only defined at a stable fixed-tick boundary. A busy runtime or
/// unaccepted host message must be reported to the caller rather than sampled
/// inconsistently.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Error)]
#[non_exhaustive]
pub enum CaptureError {
    #[error("runtime is busy; capture is only valid at a fixed-tick boundary")]
    RuntimeBusy,

    #[error("host messages are still pending outside the runtime inbox")]
    PendingExternalMessages,

    #[error("collected event or permission source is invalid for this runtime")]
    InvalidInbox,

    #[error("an actor entry is invalid or not owned by this runtime")]
    InvalidActor,

    #[error("runtime state is not supported by the Parts API")]
    UnsupportedState,
}

/// Module-local convenience aliases retained for callers that name the module
/// error type; all restoration APIs return the unified [`RestoreError`].
pub type AttributePartsError = RestoreError;
/// See [`RestoreError`].
pub type TagPartsError = RestoreError;
/// See [`RestoreError`].
pub type PermissionPartsError = RestoreError;
/// See [`RestoreError`].
pub type AllocatorPartsError = RestoreError;
/// See [`RestoreError`].
pub type MachinePartsError = RestoreError;
/// See [`RestoreError`].
pub type EffectPartsError = RestoreError;
/// See [`RestoreError`].
pub type AbilityPartsError = RestoreError;
