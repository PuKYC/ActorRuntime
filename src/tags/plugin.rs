//! Bevy integration for gameplay tags.

use bevy::prelude::*;

/// Tags are pure immediate data: grant/remove mutate the component directly
/// and queries never scan the world. The plugin exists as the optional module
/// hook so hosts can install tags independently of attributes or the chart.
#[derive(Default)]
pub struct TagPlugin;

impl Plugin for TagPlugin {
    fn build(&self, app: &mut App) {
        // No ECS system is required: TagSet operations are deterministic and
        // immediate. Still expose the compiled registry as a shared Resource
        // whenever the compiled runtime is already present.
        if app.world().get_resource::<super::TagRegistry>().is_none() {
            let registry = app
                .world()
                .get_resource::<crate::ActorRuntime>()
                .map(|runtime| runtime.tag_registry().clone());
            if let Some(registry) = registry {
                app.insert_resource(registry);
            }
        }
    }
}

/// Plural alias for [`TagPlugin`].
pub type TagsPlugin = TagPlugin;
