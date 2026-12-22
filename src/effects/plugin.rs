//! Bevy plugin registration, resources, and FixedUpdate phase wiring.

use bevy::prelude::*;

use crate::{
    ActorProducer, ActorRuntime, ActorSet, EffectRegistry, ExtensionIdAllocator, SourceToken,
    SourceTokenAllocator,
};

use super::metrics;
use super::{
    EffectCounters, EffectEvent, EffectPerfStats, EffectRequest, EffectSchedule,
    dispatch::{apply_effects, collect_effect_requests, current_tick},
    lifecycle::{InstigatorIndex, PendingEffectCleanup, cleanup_lifecycle},
    periodic::handle_deadline,
    scheduler::compact_effect_schedule_if_needed,
    scratch::EffectScratch,
};

#[derive(Resource)]
pub(crate) struct PluginSourceTokens(pub(crate) SourceTokenAllocator);

/// Permission removals deferred so a one-tick control effect always reaches at
/// least one restricted dispatch before its permission source is withdrawn.
#[derive(Resource, Default)]
pub(crate) struct DeferredPermissionRemovals {
    pub(crate) entries: Vec<DeferredPermissionRemoval>,
}

pub(crate) struct DeferredPermissionRemoval {
    pub(crate) target: Entity,
    pub(crate) source: SourceToken,
}

#[derive(Resource)]
pub(crate) struct EffectPermissionProducer(pub(crate) ActorProducer);

#[derive(Resource, Default)]
pub(crate) struct EffectInstanceCounter(pub(crate) u64);

/// Gameplay effect system plugin. Installs tag and attribute support when
/// missing, registers effect messages, and schedules lifecycle work in
/// `PreCollect` / `ApplyEffects`.
#[derive(Default)]
pub struct EffectPlugin;

impl Plugin for EffectPlugin {
    fn build(&self, app: &mut App) {
        if app.world().get_resource::<EffectRegistry>().is_none() {
            let registry = app
                .world()
                .get_resource::<ActorRuntime>()
                .map(|runtime| runtime.effect_registry().clone())
                .unwrap_or_default();
            app.insert_resource(registry);
        }
        if !app.is_plugin_added::<crate::attributes::AttributePlugin>() {
            app.add_plugins(crate::attributes::AttributePlugin);
        }
        if !app.is_plugin_added::<crate::tags::TagPlugin>() {
            app.add_plugins(crate::tags::TagPlugin);
        }
        app.init_resource::<ExtensionIdAllocator>()
            .init_resource::<EffectSchedule>()
            .init_resource::<InstigatorIndex>()
            .init_resource::<PendingEffectCleanup>()
            .init_resource::<DeferredPermissionRemovals>()
            .init_resource::<EffectScratch>()
            .init_resource::<EffectInstanceCounter>()
            .init_resource::<EffectPerfStats>()
            .init_resource::<EffectCounters>()
            .add_message::<EffectRequest>()
            .add_message::<EffectEvent>();
        if app.world().get_resource::<PluginSourceTokens>().is_none() {
            let allocator = app
                .world_mut()
                .resource_mut::<ExtensionIdAllocator>()
                .allocate_source_token_allocator();
            app.insert_resource(PluginSourceTokens(allocator));
        }
        if app
            .world()
            .get_resource::<EffectPermissionProducer>()
            .is_none()
        {
            let producer = app
                .world_mut()
                .resource_mut::<ExtensionIdAllocator>()
                .allocate_producer();
            app.insert_resource(EffectPermissionProducer(ActorProducer::new(producer)));
        }
        app.add_systems(
            FixedUpdate,
            (
                pre_collect_effects.in_set(ActorSet::PreCollect),
                (collect_effect_requests, apply_effects)
                    .chain()
                    .in_set(ActorSet::ApplyEffects),
            ),
        );
    }
}

/// Plural alias for [`EffectPlugin`].
pub type EffectsPlugin = EffectPlugin;

fn pre_collect_effects(world: &mut World) {
    metrics::begin_tick(world);
    let now = current_tick(world);
    // Same-tick order: cleanup invalid instances, then natural expiry, then
    // periodic execution. Deadlines are sorted Expire before Period.
    world.resource_scope::<EffectScratch, _>(|world, mut scratch| {
        cleanup_lifecycle(world, &mut scratch);
        let mark = metrics::mark();
        if let Some(mut schedule) = world.get_resource_mut::<EffectSchedule>() {
            schedule.take_due_into(now, &mut scratch.deadlines);
        }
        metrics::add_count(
            world,
            |counters| &mut counters.processed_deadlines,
            scratch.deadlines.len() as u64,
        );
        for index in 0..scratch.deadlines.len() {
            let deadline = scratch.deadlines[index];
            handle_deadline(world, deadline, now);
        }
        scratch.deadlines.clear();
        metrics::finish(world, mark, |stats| &mut stats.deadline_ns);
    });
    compact_effect_schedule_if_needed(world);
}
