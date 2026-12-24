//! Public Runtime Parts and restoration contracts.
//!
//! The framework owns logical runtime state. Hosts decide how to encode,
//! transport, store, and version those values.
//!
//! 1. Call [`WorldParts::capture`] between fixed updates. If requests haven't
//!    been collected yet, let their normal reader run first. Published outputs,
//!    scratch buffers, and derived indexes are excluded.
//! 2. Use [`WorldParts::try_map_entities`] to translate every reference to a
//!    stable host key, then back to a live entity in the destination. Use the
//!    same mapping for repeated references. The host owns schema compatibility:
//!    compiled IDs are local to the same chart and registry definitions.
//!    Dispatch groups are ordered by destination `Entity`. Preserve relative
//!    entity order when replay depends on cross-actor publication order.
//! 3. Install the same plugins and settings in a fresh destination and create
//!    the target entities without runtime components. [`WorldParts::prepare`]
//!    checks the entire batch before [`RestorePlan::apply`] installs it.
//!    [`WorldParts::restore`] combines these operations.
//!
//! The retained tick is the logical actor clock. The host owns Bevy time,
//! unrelated ECS components, external producer state, and message delivery.

pub mod error;
mod world;
#[cfg(feature = "ability-gameplay")]
pub use crate::ability_gameplay::{
    ActiveAbilityParts, BoundEffectParts, GameplayAbilityParts, PendingActivationParts,
    ResolvedTargetsParts,
};
pub use crate::dispatcher::parts::*;
#[cfg(feature = "effects")]
pub use crate::effects::{ActiveEffectParts, ActiveEffectsParts, EffectRuntimeParts};
pub use crate::permissions::{
    ActorProducerParts, ExtensionIdAllocatorParts, PermissionParts, PermissionSourceParts,
    SourceAllocatorParts, SourceTokenAllocatorParts,
};
pub use world::*;

pub use error::{
    AbilityPartsError, AllocatorPartsError, AttributePartsError, CaptureError, EffectPartsError,
    MachinePartsError, PermissionPartsError, RestoreError, TagPartsError,
};

#[cfg(feature = "attributes")]
pub use crate::attributes::{
    AttributeModifierParts, AttributeParts, AttributeValueParts, AttributeView,
};
#[cfg(feature = "tags")]
pub use crate::tags::{TagContributionParts, TagParts, TagSetView};
