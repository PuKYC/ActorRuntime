//! Bevy integration for attributes: settlement in `ActorSet::PostEffects` and
//! merged change notifications.

#[cfg(feature = "perf-effects")]
use crate::effects::EffectPerfStats;
use bevy::prelude::*;

use crate::ActorSet;

use super::{AttributeChange, AttributeId, AttributeSet};

/// Emitted once per attribute per settlement when its settled value changes.
#[derive(Message, Clone, Copy, Debug, PartialEq)]
pub struct AttributeChanged {
    pub entity: Entity,
    pub attribute: AttributeId,
    pub previous: f32,
    pub current: f32,
}

/// Settles dirty attribute sets after effects have been applied and publishes
/// one merged change notification per attribute.
pub fn settle_attributes(
    mut query: Query<(Entity, &mut AttributeSet), Changed<AttributeSet>>,
    mut changed: MessageWriter<AttributeChanged>,
    mut scratch: Local<Vec<AttributeChange>>,
    #[cfg(feature = "perf-effects")] mut stats: Option<ResMut<EffectPerfStats>>,
) {
    #[cfg(feature = "perf-effects")]
    let mark = std::time::Instant::now();
    for (entity, mut attributes) in &mut query {
        if !attributes.is_dirty() {
            continue;
        }
        scratch.clear();
        attributes.recalculate_into(&mut scratch);
        for change in scratch.iter().copied() {
            changed.write(AttributeChanged {
                entity,
                attribute: change.attribute,
                previous: change.previous,
                current: change.current,
            });
        }
    }
    #[cfg(feature = "perf-effects")]
    if let Some(stats) = stats.as_deref_mut() {
        stats.settlement_ns = stats
            .settlement_ns
            .saturating_add(mark.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64);
    }
}

/// Installs attribute settlement in `ActorSet::PostEffects` and registers the
/// [`AttributeChanged`] message. Pure `AttributeSet` APIs remain usable
/// without the plugin.
#[derive(Default)]
pub struct AttributePlugin;

impl Plugin for AttributePlugin {
    fn build(&self, app: &mut App) {
        if app
            .world()
            .get_resource::<super::AttributeRegistry>()
            .is_none()
        {
            let registry = app
                .world()
                .get_resource::<crate::ActorRuntime>()
                .map(|runtime| runtime.attribute_registry().clone());
            if let Some(registry) = registry {
                app.insert_resource(registry);
            }
        }
        app.add_message::<AttributeChanged>()
            .add_systems(FixedUpdate, settle_attributes.in_set(ActorSet::PostEffects));
    }
}

/// Plural alias for [`AttributePlugin`].
pub type AttributesPlugin = AttributePlugin;
