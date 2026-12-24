//! Bevy plugin registration and the fixed-tick extension schedule.

use std::time::Duration;

use bevy::prelude::*;

use super::{
    ActorEffects, DEFAULT_TIMESTEP,
    dispatch::dispatch,
    inbox::{Inbox, begin_tick, collect, prepare_work},
};
use crate::{SourceToken, SourceTokenAllocator};

/// Deterministic fixed-tick phases. Producer systems run in `Collect`;
/// extension modules can attach work around dispatch and simulation using the
/// pre/post sets without changing the core dispatcher.
///
/// The fixed-tick order is:
/// `PreCollect` → `Collect` → `UpdateCapabilities` → `Dispatch` →
/// `ApplyEffects` → `PostEffects` → `Simulate` → `PostSimulate`.
///
/// The enum is non-exhaustive: new extension phases may be added without a
/// breaking release. Use variants as ordering anchors rather than matching on
/// every set exhaustively.
#[derive(SystemSet, Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum ActorSet {
    /// Expire effects, advance cooldowns, and update host-side state before
    /// producers emit this tick's messages.
    PreCollect,
    /// AI, input, and host systems emit `ActorMessage` / `CapabilityMessage`.
    Collect,
    /// The runtime drains messages and due timers into per-actor batches.
    UpdateCapabilities,
    /// The statechart and permission coordinator execute.
    Dispatch,
    /// Read this tick's intents and effects; messages written here are
    /// processed on the next tick.
    ApplyEffects,
    /// Attribute, effect, and other extension settlement.
    PostEffects,
    /// Movement, physics, combat, and other simulation.
    Simulate,
    /// Snapshots, debug views, and out-of-band presentation.
    PostSimulate,
}

#[derive(Resource, Clone, Copy, Debug)]
pub struct RuntimeSettings {
    /// Maximum permission patch/fallback rounds per external macrostep.
    pub max_coordination_rounds: usize,
    /// Maximum accepted messages and live timer firings per actor per tick.
    /// Exceeding the limit isolates the actor instead of silently dropping work.
    pub max_events_per_entity: usize,
    /// Used when Bevy has no `Time<Fixed>` resource. Zero uses the default.
    /// Timer delays are rounded up to at least one tick at scheduling time.
    pub fixed_timestep: Duration,
}

impl Default for RuntimeSettings {
    fn default() -> Self {
        Self {
            max_coordination_rounds: 8,
            max_events_per_entity: 256,
            fixed_timestep: DEFAULT_TIMESTEP,
        }
    }
}

/// How the dispatcher processes independent actors within a fixed tick.
/// This does not select or replace the host Bevy schedule executor.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ActorDispatchMode {
    #[default]
    Serial,
    /// Use Bevy's compute pool at or above this number of distinct targets.
    /// Needs at least two targets and two pool threads; otherwise runs serially.
    /// Guards and actions must not depend on execution order across actors.
    #[cfg(all(feature = "parallel-dispatch", not(target_arch = "wasm32")))]
    Parallel { min_actors: usize },
}

/// Host-owned allocator for extension identifiers.
///
/// `ActorOrder::producer` identifies a stable producer, while `SourceToken`
/// identifies one permission source on an actor. Reusing a producer ID for
/// unrelated producers can make their ordering keys collide, and sharing a
/// source token between two live sources makes `CapabilityUpdate::Set` replace
/// the earlier source. Allocate producer IDs and dynamic source-token
/// namespaces from this resource while the app is being built, keep the
/// returned values for the extension's lifetime, and use
/// [`ActorProducer`](crate::ActorProducer) for each producer's monotonic
/// `sequence` counter.
///
/// The allocator is monotonic and never reuses an ID. Manually chosen IDs may
/// be mixed with it only when the host reserves disjoint ranges. Allocation
/// should happen during setup rather than inside a scheduled system, because
/// Bevy does not order unrelated systems that contend for this resource.
#[derive(Resource, Debug, Default)]
pub struct ExtensionIdAllocator {
    pub(super) next_producer: u32,
    pub(super) next_source_token: u64,
}

impl ExtensionIdAllocator {
    /// Allocate a stable producer ID for one logical message producer.
    ///
    /// Panics if the producer ID space is exhausted.
    pub fn allocate_producer(&mut self) -> u32 {
        let id = self.next_producer;
        self.next_producer = self
            .next_producer
            .checked_add(1)
            .expect("extension producer ID space exhausted");
        id
    }

    /// Allocate a token for one live permission source instance (buff,
    /// equipment item, skill restriction, and so on) chosen while the app is
    /// being built.
    ///
    /// Panics if the source token space is exhausted.
    pub fn allocate_source_token(&mut self) -> SourceToken {
        let id = self.next_source_token;
        self.next_source_token = self
            .next_source_token
            .checked_add(1)
            .expect("extension source token space exhausted");
        SourceToken(id)
    }

    /// Reserve a disjoint namespace for runtime-created source tokens.
    ///
    /// Call this once per extension plugin while building the app, store the
    /// returned [`SourceTokenAllocator`] in a plugin-owned resource or
    /// `Local`, and allocate from it only inside that plugin's systems. Each
    /// namespace contains 2^32 tokens, so unrelated plugins cannot collide on
    /// an actor regardless of Bevy system ordering, and a plugin's token
    /// sequence depends only on its own deterministic work.
    ///
    /// Panics if the source token namespace space is exhausted.
    pub fn allocate_source_token_allocator(&mut self) -> SourceTokenAllocator {
        const BLOCK_SIZE: u64 = 1 << 32;
        let remainder = self.next_source_token % BLOCK_SIZE;
        let base = if remainder == 0 {
            self.next_source_token
        } else {
            self.next_source_token
                .checked_add(BLOCK_SIZE - remainder)
                .expect("extension source token space exhausted")
        };
        let end = base
            .checked_add(BLOCK_SIZE)
            .expect("extension source token space exhausted");
        self.next_source_token = end;
        SourceTokenAllocator::new(base, end)
    }
}

#[derive(Default)]
pub struct ActorRuntimePlugin;

impl Plugin for ActorRuntimePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<RuntimeSettings>()
            .init_resource::<ActorDispatchMode>()
            .init_resource::<ExtensionIdAllocator>()
            .init_resource::<Inbox>()
            .init_resource::<ActorEffects>()
            .add_message::<super::ActorMessage>()
            .add_message::<super::CapabilityMessage>()
            .configure_sets(
                FixedUpdate,
                (
                    ActorSet::PreCollect,
                    ActorSet::Collect,
                    ActorSet::UpdateCapabilities,
                    ActorSet::Dispatch,
                    ActorSet::ApplyEffects,
                    ActorSet::PostEffects,
                    ActorSet::Simulate,
                    ActorSet::PostSimulate,
                )
                    .chain(),
            )
            .add_systems(
                FixedUpdate,
                (
                    begin_tick.before(ActorSet::PreCollect),
                    (collect, prepare_work)
                        .chain()
                        .in_set(ActorSet::UpdateCapabilities),
                    dispatch.in_set(ActorSet::Dispatch),
                ),
            )
            .add_systems(Last, collect);
    }
}
