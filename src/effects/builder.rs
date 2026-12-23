//! Rust construction and build-time validation for gameplay effects.

use std::collections::BTreeMap;

use crate::{AttributeKind, AttributeRegistry, TagId, TagRegistry};

use super::{
    definition::{
        EffectDefinition, EffectModifier, EffectOwnership, EffectPermissions, EffectRequirements,
    },
    error::EffectBuildError,
    execution::{EffectExecution, ExecutionScaling},
    id::EffectId,
    registry::{EffectRegistry, EffectRegistryInner},
    stacking::{DurationPolicy, EffectCleanup, PeriodPolicy, StackScope, StackingPolicy},
};

/// Fluent definition declaration resolved and validated by
/// [`EffectRegistryBuilder::build`].
#[derive(Clone, Debug)]
pub struct EffectDefinitionBuilder {
    name: String,
    ownership: EffectOwnership,
    duration: DurationPolicy,
    period: Option<PeriodPolicy>,
    stacking: StackingPolicy,
    scope: StackScope,
    modifiers: Vec<EffectModifier>,
    executions: Vec<EffectExecution>,
    execution_scaling: ExecutionScaling,
    granted_tags: Vec<TagId>,
    effect_tags: Vec<TagId>,
    requirements: EffectRequirements,
    permissions: Option<EffectPermissions>,
    cleanup: EffectCleanup,
}

impl EffectDefinitionBuilder {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ownership: EffectOwnership::Public,
            duration: DurationPolicy::Infinite,
            period: None,
            stacking: StackingPolicy::Independent,
            scope: StackScope::ByTarget,
            modifiers: Vec::new(),
            executions: Vec::new(),
            execution_scaling: ExecutionScaling::Fixed,
            granted_tags: Vec::new(),
            effect_tags: Vec::new(),
            requirements: EffectRequirements::default(),
            permissions: None,
            cleanup: EffectCleanup::default(),
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn ownership(mut self, ownership: EffectOwnership) -> Self {
        self.ownership = ownership;
        self
    }

    pub fn duration(mut self, duration: DurationPolicy) -> Self {
        self.duration = duration;
        self
    }

    pub fn instant(self) -> Self {
        self.duration(DurationPolicy::Instant)
    }

    pub fn ticks(self, ticks: u64) -> Self {
        self.duration(DurationPolicy::Duration { ticks })
    }

    pub fn infinite(self) -> Self {
        self.duration(DurationPolicy::Infinite)
    }

    pub fn period(mut self, period: PeriodPolicy) -> Self {
        self.period = Some(period);
        self
    }

    pub fn stacking(mut self, stacking: StackingPolicy) -> Self {
        self.stacking = stacking;
        self
    }

    pub fn scope(mut self, scope: StackScope) -> Self {
        self.scope = scope;
        self
    }

    pub fn cleanup(mut self, cleanup: EffectCleanup) -> Self {
        self.cleanup = cleanup;
        self
    }

    pub fn modifier(mut self, modifier: EffectModifier) -> Self {
        self.modifiers.push(modifier);
        self
    }

    pub fn execution(mut self, execution: EffectExecution) -> Self {
        self.executions.push(execution);
        self
    }

    pub fn execution_scaling(mut self, scaling: ExecutionScaling) -> Self {
        self.execution_scaling = scaling;
        self
    }

    pub fn granted_tag(mut self, tag: TagId) -> Self {
        self.granted_tags.push(tag);
        self
    }

    pub fn effect_tag(mut self, tag: TagId) -> Self {
        self.effect_tags.push(tag);
        self
    }

    pub fn granted_tags(mut self, tags: impl IntoIterator<Item = TagId>) -> Self {
        self.granted_tags.extend(tags);
        self
    }

    pub fn effect_tags(mut self, tags: impl IntoIterator<Item = TagId>) -> Self {
        self.effect_tags.extend(tags);
        self
    }

    pub fn requirements(mut self, requirements: EffectRequirements) -> Self {
        self.requirements = requirements;
        self
    }

    pub fn permissions(mut self, permissions: EffectPermissions) -> Self {
        self.permissions = Some(permissions);
        self
    }
}

/// Collects effect declarations and validates references, kinds, and lifecycle
/// rules once at build time.
#[derive(Clone, Debug)]
pub struct EffectRegistryBuilder {
    attributes: AttributeRegistry,
    tags: TagRegistry,
    base_names: BTreeMap<String, EffectId>,
    base_name_by_id: Vec<String>,
    base_defs: Vec<EffectDefinition>,
    declarations: Vec<EffectDefinitionBuilder>,
}

impl EffectRegistryBuilder {
    pub fn new(attributes: &AttributeRegistry, tags: &TagRegistry) -> Self {
        Self {
            attributes: attributes.clone(),
            tags: tags.clone(),
            base_names: BTreeMap::new(),
            base_name_by_id: Vec::new(),
            base_defs: Vec::new(),
            declarations: Vec::new(),
        }
    }

    /// Start from an existing registry, preserving all existing definitions,
    /// IDs, names, and attribute/tag registries. Additional effects appended
    /// with [`effect`](Self::effect) receive subsequent IDs.
    pub fn from_registry(registry: &EffectRegistry) -> Self {
        let inner = registry.inner();
        Self {
            attributes: inner.attributes.clone(),
            tags: inner.tags.clone(),
            base_names: inner.names.clone(),
            base_name_by_id: inner.name_by_id.clone(),
            base_defs: inner.defs.clone(),
            declarations: Vec::new(),
        }
    }

    pub fn effect(mut self, builder: EffectDefinitionBuilder) -> Self {
        self.declarations.push(builder);
        self
    }

    pub fn define(self, builder: EffectDefinitionBuilder) -> Self {
        self.effect(builder)
    }

    pub fn build(self) -> Result<EffectRegistry, EffectBuildError> {
        let offset = self.base_defs.len();
        let mut names = self.base_names;
        let mut name_by_id = self.base_name_by_id;
        name_by_id.reserve(self.declarations.len());
        let mut ids = Vec::with_capacity(self.declarations.len());
        for (index, declaration) in self.declarations.iter().enumerate() {
            let name = declaration.name.as_str();
            if name.is_empty() || name.trim() != name {
                return Err(EffectBuildError::new(
                    name,
                    "effect name must not be empty or have surrounding whitespace",
                ));
            }
            if names.contains_key(name) {
                return Err(EffectBuildError::new(name, "duplicate effect name"));
            }
            let id =
                EffectId(u32::try_from(offset + index).map_err(|_| {
                    EffectBuildError::new(name, "too many effects for a 32-bit ID")
                })?);
            names.insert(name.to_owned(), id);
            name_by_id.push(name.to_owned());
            ids.push(id);
        }

        let mut definitions = self.base_defs;
        definitions.reserve(self.declarations.len());
        for (declaration, id) in self.declarations.into_iter().zip(ids) {
            let name = declaration.name.clone();
            if matches!(declaration.duration, DurationPolicy::Duration { ticks: 0 }) {
                return Err(EffectBuildError::new(
                    name,
                    "duration ticks must be greater than zero",
                ));
            }
            if let Some(period) = declaration.period {
                if period.ticks == 0 {
                    return Err(EffectBuildError::new(
                        name,
                        "period ticks must be greater than zero",
                    ));
                }
                if matches!(declaration.duration, DurationPolicy::Instant) {
                    return Err(EffectBuildError::new(
                        name,
                        "instant effects cannot have a period",
                    ));
                }
            }
            if let StackingPolicy::Stack { max_stacks: 0, .. } = declaration.stacking {
                return Err(EffectBuildError::new(
                    name,
                    "stack max_stacks must be greater than zero",
                ));
            }
            if matches!(declaration.duration, DurationPolicy::Instant) {
                if !declaration.modifiers.is_empty() {
                    return Err(EffectBuildError::new(
                        name,
                        "instant effects cannot have persistent modifiers",
                    ));
                }
                if !declaration.granted_tags.is_empty() {
                    return Err(EffectBuildError::new(
                        name,
                        "instant effects cannot grant persistent tags",
                    ));
                }
                if declaration
                    .permissions
                    .as_ref()
                    .is_some_and(EffectPermissions::is_effective)
                {
                    return Err(EffectBuildError::new(
                        name,
                        "instant effects cannot have persistent permissions",
                    ));
                }
            }

            for modifier in &declaration.modifiers {
                let Some(definition) = self.attributes.get(modifier.attribute) else {
                    return Err(EffectBuildError::new(
                        name,
                        format!(
                            "modifier references unknown attribute {:?}",
                            modifier.attribute
                        ),
                    ));
                };
                if definition.kind != AttributeKind::Stat {
                    return Err(EffectBuildError::new(
                        name,
                        format!(
                            "modifier targets resource {:?}; only stats may be modified",
                            self.attributes
                                .name(modifier.attribute)
                                .unwrap_or("<unknown>")
                        ),
                    ));
                }
                if !modifier.operation.valid() {
                    return Err(EffectBuildError::new(name, "modifier value must be finite"));
                }
            }
            for execution in &declaration.executions {
                let attribute = execution.attribute();
                let Some(definition) = self.attributes.get(attribute) else {
                    return Err(EffectBuildError::new(
                        name,
                        format!("execution references unknown attribute {:?}", attribute),
                    ));
                };
                if definition.kind != AttributeKind::Resource {
                    return Err(EffectBuildError::new(
                        name,
                        format!(
                            "execution targets stat {:?}; only resources may be consumed or restored",
                            self.attributes.name(attribute).unwrap_or("<unknown>")
                        ),
                    ));
                }
                let amount = execution.amount();
                if !amount.is_finite() || amount < 0.0 {
                    return Err(EffectBuildError::new(
                        name,
                        "execution amount must be finite and non-negative",
                    ));
                }
                if declaration.execution_scaling == ExecutionScaling::PerStack {
                    let max_stacks = match declaration.stacking {
                        StackingPolicy::Stack { max_stacks, .. } => max_stacks,
                        _ => 1,
                    };
                    let scaled = amount * f32::from(max_stacks);
                    if !scaled.is_finite() {
                        return Err(EffectBuildError::new(
                            name,
                            "per-stack execution amount must remain finite at max stacks",
                        ));
                    }
                }
            }
            for tag in declaration
                .granted_tags
                .iter()
                .chain(&declaration.effect_tags)
                .copied()
                .chain(
                    declaration
                        .requirements
                        .required_tags
                        .ones()
                        .map(|i| TagId(i as u32)),
                )
                .chain(
                    declaration
                        .requirements
                        .blocked_tags
                        .ones()
                        .map(|i| TagId(i as u32)),
                )
            {
                if self.tags.get(tag).is_none() {
                    return Err(EffectBuildError::new(
                        name,
                        format!("references unknown tag {tag:?}"),
                    ));
                }
            }
            if let Some(permissions) = &declaration.permissions
                && !permissions.modifiers.valid()
            {
                return Err(EffectBuildError::new(
                    name,
                    "speed_multiplier must be finite and in 0..=8",
                ));
            }

            definitions.push(EffectDefinition {
                id,
                ownership: declaration.ownership,
                duration: declaration.duration,
                period: declaration.period,
                stacking: declaration.stacking,
                scope: declaration.scope,
                modifiers: declaration.modifiers.into_boxed_slice(),
                executions: declaration.executions.into_boxed_slice(),
                execution_scaling: declaration.execution_scaling,
                granted_tags: declaration.granted_tags.into_boxed_slice(),
                effect_tags: declaration.effect_tags.into_boxed_slice(),
                requirements: declaration.requirements,
                permissions: declaration.permissions,
                cleanup: declaration.cleanup,
            });
        }

        Ok(EffectRegistry::from_inner(EffectRegistryInner {
            attributes: self.attributes,
            tags: self.tags,
            names,
            name_by_id,
            defs: definitions,
        }))
    }
}
