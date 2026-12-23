//! Project JSON schema, manifest merge, and Rust callback binding. Loading is
//! synchronous and all-or-nothing; call before publishing the runtime to Bevy.

use std::{
    collections::{BTreeMap, btree_map::Entry},
    fs,
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use serde::{Deserialize, de::DeserializeOwned};
use thiserror::Error;

use crate::abilities::AbilityDef;
use crate::graph::{
    BuildSection, Definition, EventMatch, StateDef, StateKind, TransitionDef, Trigger, compile,
    validate_event_names,
};
use crate::{
    AbilitySpec, AbilityTemplate, ActorRuntime, CapabilityId, EventId, GuardFn, MovementModifiers,
    PermissionSource, RegisteredAction, StateKey,
};

const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Error)]
#[error("cannot register {kind} {name:?}: {reason}")]
pub struct RegistryError {
    kind: &'static str,
    name: String,
    reason: &'static str,
}

type ValidateGuardArgs = fn(u64) -> Result<(), &'static str>;

#[derive(Clone, Copy)]
struct GuardBinding {
    callback: GuardFn,
    validate: ValidateGuardArgs,
}

/// Bind symbolic asset names to world-free Rust callbacks before loading.
/// Each namespace rejects duplicate registrations instead of replacing code.
#[derive(Default)]
pub struct CallbackRegistry {
    actions: BTreeMap<String, RegisteredAction>,
    guards: BTreeMap<String, GuardBinding>,
}

impl CallbackRegistry {
    pub fn demo() -> Self {
        let mut registry = Self::default();
        for &(name, action) in crate::prototype::demo_actions() {
            registry
                .register_action(name, action)
                .expect("unique demo action");
        }
        registry
    }

    pub fn register_action(
        &mut self,
        name: impl Into<String>,
        action: RegisteredAction,
    ) -> Result<(), RegistryError> {
        register(&mut self.actions, name.into(), action, "action")
    }

    pub fn register_guard(
        &mut self,
        name: impl Into<String>,
        guard: GuardFn,
    ) -> Result<(), RegistryError> {
        self.register_guard_checked(name, guard, |_| Ok(()))
    }

    /// The validator checks the guard's asset argument once during loading.
    pub fn register_guard_checked(
        &mut self,
        name: impl Into<String>,
        guard: GuardFn,
        validate: ValidateGuardArgs,
    ) -> Result<(), RegistryError> {
        register(
            &mut self.guards,
            name.into(),
            GuardBinding {
                callback: guard,
                validate,
            },
            "guard",
        )
    }
}

fn register<T>(
    entries: &mut BTreeMap<String, T>,
    name: String,
    value: T,
    kind: &'static str,
) -> Result<(), RegistryError> {
    if !valid_name(&name) {
        return Err(RegistryError {
            kind,
            name,
            reason: "name must not be empty or have surrounding whitespace",
        });
    }
    match entries.entry(name) {
        Entry::Vacant(slot) => {
            slot.insert(value);
            Ok(())
        }
        Entry::Occupied(slot) => Err(RegistryError {
            kind,
            name: slot.key().clone(),
            reason: "duplicate callback name",
        }),
    }
}

#[derive(Debug, Error)]
#[error("{}:{}: {reason}", .file.display(), .json_path)]
pub struct LoadError {
    file: PathBuf,
    json_path: String,
    reason: String,
}

impl LoadError {
    pub fn file(&self) -> &Path {
        &self.file
    }
    pub fn json_path(&self) -> &str {
        &self.json_path
    }
}

#[derive(Clone)]
struct Site {
    file: Arc<Path>,
    json_path: String,
}

impl Site {
    fn root(file: impl AsRef<Path>) -> Self {
        Self {
            file: Arc::from(file.as_ref()),
            json_path: "$".into(),
        }
    }

    fn field(&self, name: &str) -> Self {
        self.extend(format_args!(".{name}"))
    }

    fn index(&self, index: usize) -> Self {
        self.extend(format_args!("[{index}]"))
    }

    fn extend(&self, suffix: std::fmt::Arguments<'_>) -> Self {
        Self {
            file: self.file.clone(),
            json_path: format!("{}{suffix}", self.json_path),
        }
    }

    fn error(&self, reason: impl Into<String>) -> LoadError {
        LoadError {
            file: self.file.to_path_buf(),
            json_path: self.json_path.clone(),
            reason: reason.into(),
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum PathList {
    One(PathBuf),
    Many(Vec<PathBuf>),
}

impl Default for PathList {
    fn default() -> Self {
        Self::Many(Vec::new())
    }
}

impl PathList {
    fn iter(&self) -> Box<dyn Iterator<Item = &PathBuf> + '_> {
        match self {
            Self::One(path) => Box::new(std::iter::once(path)),
            Self::Many(paths) => Box::new(paths.iter()),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema_version: u32,
    machine_id: String,
    state_files: Vec<PathBuf>,
    #[serde(default)]
    archetype_files: Vec<PathBuf>,
    #[serde(default, alias = "attributes_file", alias = "attributes")]
    #[cfg_attr(not(feature = "attributes"), allow(dead_code))]
    attribute_files: PathList,
    #[serde(default, alias = "tags_file", alias = "tags")]
    #[cfg_attr(not(feature = "tags"), allow(dead_code))]
    tag_files: PathList,
    #[serde(default, alias = "effects_file", alias = "effects")]
    #[cfg_attr(not(feature = "effects"), allow(dead_code))]
    effect_files: PathList,
    #[serde(default, alias = "gameplay_files", alias = "ability_gameplay")]
    #[cfg_attr(not(feature = "ability-gameplay"), allow(dead_code))]
    gameplay_ability_files: PathList,
}

#[cfg(feature = "attributes")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAttributeFile {
    attributes: Vec<RawAttribute>,
}

#[cfg(feature = "attributes")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAttribute {
    name: String,
    kind: RawAttributeKind,
    #[serde(rename = "default")]
    default_value: f32,
    min: Option<f32>,
    max: Option<f32>,
    max_attribute: Option<String>,
}

#[cfg(feature = "attributes")]
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RawAttributeKind {
    Stat,
    Resource,
}

#[cfg(feature = "attributes")]
impl RawAttribute {
    fn bind(self) -> crate::attributes::AttributeBuilder {
        let kind = match self.kind {
            RawAttributeKind::Stat => crate::attributes::AttributeKind::Stat,
            RawAttributeKind::Resource => crate::attributes::AttributeKind::Resource,
        };
        let mut builder =
            crate::attributes::AttributeBuilder::new(self.name, kind, self.default_value);
        if let Some(min) = self.min {
            builder = builder.min(min);
        }
        if let Some(max) = self.max {
            builder = builder.max(max);
        }
        if let Some(max_attribute) = self.max_attribute {
            builder = builder.max_attribute(max_attribute);
        }
        builder
    }
}

#[cfg(feature = "tags")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTagFile {
    tags: Vec<String>,
}

#[cfg(feature = "effects")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEffectFile {
    effects: Vec<RawEffect>,
}

#[cfg(feature = "effects")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEffect {
    id: String,
    duration: RawEffectDuration,
    period: Option<RawEffectPeriod>,
    #[serde(default = "default_stacking")]
    stacking: RawEffectStacking,
    scope: Option<RawEffectScope>,
    #[serde(default)]
    modifiers: Vec<RawEffectModifier>,
    #[serde(default)]
    executions: Vec<RawEffectExecution>,
    execution_scaling: Option<RawEffectExecutionScaling>,
    #[serde(default)]
    granted_tags: Vec<String>,
    #[serde(default)]
    effect_tags: Vec<String>,
    #[serde(default)]
    requirements: RawEffectRequirements,
    permissions: Option<RawEffectPermissions>,
    cleanup: Option<RawEffectCleanup>,
}

#[cfg(feature = "effects")]
fn default_stacking() -> RawEffectStacking {
    RawEffectStacking::Name(RawEffectStackingName::Independent)
}

#[cfg(feature = "effects")]
#[derive(Deserialize)]
#[serde(untagged)]
enum RawEffectDuration {
    Name(String),
    Spec(RawTicksMs),
}

#[cfg(feature = "effects")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTicksMs {
    ticks: Option<u64>,
    ms: Option<u64>,
}

#[cfg(feature = "effects")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEffectPeriod {
    ticks: Option<u64>,
    ms: Option<u64>,
    #[serde(default)]
    execute_on_apply: bool,
    failure_policy: Option<RawPeriodFailurePolicy>,
}

#[cfg(feature = "effects")]
#[derive(Clone, Copy, Deserialize)]
enum RawPeriodFailurePolicy {
    #[serde(alias = "remove")]
    Remove,
    #[serde(alias = "skip_and_continue", alias = "skipAndContinue")]
    SkipAndContinue,
}

#[cfg(feature = "effects")]
#[derive(Deserialize, Clone, Copy)]
enum RawEffectStackingName {
    #[serde(alias = "independent")]
    Independent,
    #[serde(alias = "refresh")]
    Refresh,
    #[serde(alias = "replace")]
    Replace,
}

#[cfg(feature = "effects")]
#[derive(Deserialize)]
#[serde(untagged)]
enum RawEffectStacking {
    Name(RawEffectStackingName),
    Spec(RawEffectStackingSpec),
}

#[cfg(feature = "effects")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEffectStackingSpec {
    #[serde(rename = "type")]
    kind: String,
    max_stacks: Option<u16>,
    #[serde(default)]
    refresh_duration: bool,
    scope: Option<RawEffectScope>,
}

#[cfg(feature = "effects")]
#[derive(Clone, Copy, Deserialize, Eq, PartialEq)]
enum RawEffectScope {
    #[serde(alias = "by_target", alias = "bytarget")]
    ByTarget,
    #[serde(alias = "by_instigator", alias = "byinstigator")]
    ByInstigator,
}

#[cfg(feature = "effects")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEffectModifier {
    attribute: String,
    operation: RawEffectModifierOp,
    value: f32,
    #[serde(default)]
    priority: i16,
}

#[cfg(feature = "effects")]
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "PascalCase")]
enum RawEffectModifierOp {
    Add,
    AddPercent,
    Multiply,
    Override,
}

#[cfg(feature = "effects")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEffectExecution {
    operation: RawEffectExecutionOp,
    attribute: String,
    amount: f32,
}

#[cfg(feature = "effects")]
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "PascalCase")]
enum RawEffectExecutionOp {
    Consume,
    Restore,
}

#[cfg(feature = "effects")]
#[derive(Clone, Copy, Deserialize)]
enum RawEffectExecutionScaling {
    #[serde(alias = "fixed")]
    Fixed,
    #[serde(alias = "per_stack", alias = "perStack")]
    PerStack,
}

#[cfg(feature = "effects")]
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RawEffectRequirements {
    required_tags: Vec<String>,
    blocked_tags: Vec<String>,
}

#[cfg(feature = "effects")]
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RawEffectPermissions {
    grant_states: Vec<String>,
    block_states: Vec<String>,
    grant_capabilities: Vec<String>,
    block_capabilities: Vec<String>,
    deny: Vec<String>,
    speed_multiplier: Option<f32>,
    movement_locked: Option<bool>,
    #[serde(default)]
    modifiers: RawModifiers,
}

#[cfg(feature = "effects")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEffectCleanup {
    on_death: Option<RawRemovalPolicy>,
    on_instigator_lost: Option<RawRemovalPolicy>,
}

#[cfg(feature = "effects")]
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RawRemovalPolicy {
    #[serde(alias = "Remove")]
    Remove,
    #[serde(alias = "Keep")]
    Keep,
}

#[cfg(feature = "effects")]
fn resolve_raw_ticks(ticks: Option<u64>, ms: Option<u64>, at: &Site) -> Result<u64, LoadError> {
    match (ticks, ms) {
        (Some(ticks), None) => {
            if ticks == 0 {
                return Err(at.error("ticks must be greater than zero"));
            }
            Ok(ticks)
        }
        (None, Some(ms)) => {
            if ms == 0 {
                return Err(at.error("ms must be greater than zero"));
            }
            let step = crate::RuntimeSettings::default().fixed_timestep.as_nanos();
            let step = if step == 0 { 15_625_000 } else { step };
            let nanos = u128::from(ms)
                .checked_mul(1_000_000)
                .ok_or_else(|| at.error("duration milliseconds overflow"))?;
            let ticks = nanos.div_ceil(step);
            u64::try_from(ticks)
                .map_err(|_| at.error("duration is too large for a 64-bit tick count"))
        }
        (Some(_), Some(_)) => Err(at.error("specify either ticks or ms, not both")),
        (None, None) => Err(at.error("expected ticks or ms")),
    }
}

#[cfg(feature = "effects")]
impl RawEffect {
    fn bind(
        self,
        at: &Site,
        states: &Names,
        capabilities: &Names,
        attributes: &crate::AttributeRegistry,
        tags: &crate::TagRegistry,
    ) -> Result<crate::EffectDefinitionBuilder, LoadError> {
        let duration = match self.duration {
            RawEffectDuration::Name(name) => match name.to_ascii_lowercase().as_str() {
                "instant" => crate::DurationPolicy::Instant,
                "infinite" => crate::DurationPolicy::Infinite,
                _ => {
                    return Err(at
                        .field("duration")
                        .error(format!("unknown duration {name:?}")));
                }
            },
            RawEffectDuration::Spec(spec) => crate::DurationPolicy::Duration {
                ticks: resolve_raw_ticks(spec.ticks, spec.ms, &at.field("duration"))?,
            },
        };
        let period = self
            .period
            .map(|raw| {
                let at = at.field("period");
                Ok(crate::PeriodPolicy {
                    ticks: resolve_raw_ticks(raw.ticks, raw.ms, &at)?,
                    execute_on_apply: raw.execute_on_apply,
                    failure_policy: match raw.failure_policy {
                        Some(RawPeriodFailurePolicy::SkipAndContinue) => {
                            crate::PeriodFailurePolicy::SkipAndContinue
                        }
                        Some(RawPeriodFailurePolicy::Remove) | None => {
                            crate::PeriodFailurePolicy::Remove
                        }
                    },
                })
            })
            .transpose()?;
        let (stacking, stack_scope) = match self.stacking {
            RawEffectStacking::Name(name) => (
                match name {
                    RawEffectStackingName::Independent => crate::StackingPolicy::Independent,
                    RawEffectStackingName::Refresh => crate::StackingPolicy::Refresh,
                    RawEffectStackingName::Replace => crate::StackingPolicy::Replace,
                },
                None,
            ),
            RawEffectStacking::Spec(raw) => {
                let at = at.field("stacking");
                let scope = raw.scope.map(|scope| match scope {
                    RawEffectScope::ByTarget => crate::StackScope::ByTarget,
                    RawEffectScope::ByInstigator => crate::StackScope::ByInstigator,
                });
                let policy = match raw.kind.as_str() {
                    "Independent" => {
                        if raw.max_stacks.is_some() || raw.refresh_duration {
                            return Err(at.error("only a Stack policy may set stack options"));
                        }
                        crate::StackingPolicy::Independent
                    }
                    "Refresh" => {
                        if raw.max_stacks.is_some() || raw.refresh_duration {
                            return Err(at.error("only a Stack policy may set stack options"));
                        }
                        crate::StackingPolicy::Refresh
                    }
                    "Replace" => {
                        if raw.max_stacks.is_some() || raw.refresh_duration {
                            return Err(at.error("only a Stack policy may set stack options"));
                        }
                        crate::StackingPolicy::Replace
                    }
                    "Stack" => {
                        let max_stacks = raw
                            .max_stacks
                            .ok_or_else(|| at.error("Stack policy requires max_stacks"))?;
                        crate::StackingPolicy::Stack {
                            max_stacks,
                            refresh_duration: raw.refresh_duration,
                        }
                    }
                    other => {
                        return Err(at.error(format!("unknown stacking policy {other:?}")));
                    }
                };
                (policy, scope)
            }
        };
        let scope = self
            .scope
            .map(|scope| match scope {
                RawEffectScope::ByTarget => crate::StackScope::ByTarget,
                RawEffectScope::ByInstigator => crate::StackScope::ByInstigator,
            })
            .or(stack_scope)
            .unwrap_or(crate::StackScope::ByTarget);

        let execution_scaling = match self.execution_scaling {
            Some(RawEffectExecutionScaling::PerStack) => crate::ExecutionScaling::PerStack,
            Some(RawEffectExecutionScaling::Fixed) | None => crate::ExecutionScaling::Fixed,
        };
        let mut builder = crate::EffectDefinitionBuilder::new(self.id.clone())
            .duration(duration)
            .stacking(stacking)
            .scope(scope)
            .execution_scaling(execution_scaling);
        if let Some(period) = period {
            builder = builder.period(period);
        }
        for (index, raw) in self.modifiers.into_iter().enumerate() {
            let at = at.field("modifiers").index(index);
            let attribute = attributes.id(&raw.attribute).ok_or_else(|| {
                at.field("attribute")
                    .error(format!("unknown attribute {:?}", raw.attribute))
            })?;
            let operation = match raw.operation {
                RawEffectModifierOp::Add => crate::ModifierOp::Add(raw.value),
                RawEffectModifierOp::AddPercent => crate::ModifierOp::AddPercent(raw.value),
                RawEffectModifierOp::Multiply => crate::ModifierOp::Multiply(raw.value),
                RawEffectModifierOp::Override => crate::ModifierOp::Override(raw.value),
            };
            builder = builder.modifier(crate::EffectModifier {
                attribute,
                operation,
                priority: raw.priority,
            });
        }
        for (index, raw) in self.executions.into_iter().enumerate() {
            let at = at.field("executions").index(index);
            let attribute = attributes.id(&raw.attribute).ok_or_else(|| {
                at.field("attribute")
                    .error(format!("unknown attribute {:?}", raw.attribute))
            })?;
            let execution = match raw.operation {
                RawEffectExecutionOp::Consume => crate::EffectExecution::Consume {
                    attribute,
                    amount: raw.amount,
                },
                RawEffectExecutionOp::Restore => crate::EffectExecution::Restore {
                    attribute,
                    amount: raw.amount,
                },
            };
            builder = builder.execution(execution);
        }
        for (index, name) in self.granted_tags.into_iter().enumerate() {
            let tag = tags.id(&name).ok_or_else(|| {
                at.field("granted_tags")
                    .index(index)
                    .error(format!("unknown tag {name:?}"))
            })?;
            builder = builder.granted_tag(tag);
        }
        for (index, name) in self.effect_tags.into_iter().enumerate() {
            let tag = tags.id(&name).ok_or_else(|| {
                at.field("effect_tags")
                    .index(index)
                    .error(format!("unknown tag {name:?}"))
            })?;
            builder = builder.effect_tag(tag);
        }
        let requirements = crate::EffectRequirements {
            required_tags: crate::TagQuery::from_tags(
                tags,
                self.requirements.required_tags.iter().cloned(),
            )
            .map_err(|error| {
                at.field("requirements")
                    .field("required_tags")
                    .error(error.to_string())
            })?,
            blocked_tags: crate::TagQuery::from_tags(
                tags,
                self.requirements.blocked_tags.iter().cloned(),
            )
            .map_err(|error| {
                at.field("requirements")
                    .field("blocked_tags")
                    .error(error.to_string())
            })?,
        };
        builder = builder.requirements(requirements);
        if let Some(raw) = self.permissions {
            let at = at.field("permissions");
            let mut block_capabilities = capabilities.list(
                &raw.block_capabilities,
                &at.field("block_capabilities"),
                "capability",
                crate::CapabilityId,
            )?;
            let mut block_states = states.list(
                &raw.block_states,
                &at.field("block_states"),
                "state",
                crate::StateKey,
            )?;
            for (index, name) in raw.deny.iter().enumerate() {
                let deny_at = at.field("deny").index(index);
                if let Some((id, _)) = capabilities.entries.get(name) {
                    block_capabilities.push(crate::CapabilityId(*id));
                } else if let Some((id, _)) = states.entries.get(name) {
                    block_states.push(crate::StateKey(*id));
                } else {
                    return Err(deny_at.error(format!("unknown capability or state {name:?}")));
                }
            }
            let modifiers = crate::MovementModifiers {
                speed_multiplier: raw.speed_multiplier.or(raw.modifiers.speed).unwrap_or(1.0),
                movement_locked: raw
                    .movement_locked
                    .or(if raw.modifiers.locked {
                        Some(true)
                    } else {
                        None
                    })
                    .unwrap_or(false),
            };
            builder = builder.permissions(crate::EffectPermissions {
                grant_states: states.list(
                    &raw.grant_states,
                    &at.field("grant_states"),
                    "state",
                    crate::StateKey,
                )?,
                block_states,
                grant_capabilities: capabilities.list(
                    &raw.grant_capabilities,
                    &at.field("grant_capabilities"),
                    "capability",
                    crate::CapabilityId,
                )?,
                block_capabilities,
                modifiers,
            });
        }
        if let Some(raw) = self.cleanup {
            let policy = |raw: Option<RawRemovalPolicy>| match raw {
                Some(RawRemovalPolicy::Remove) | None => crate::RemovalPolicy::Remove,
                Some(RawRemovalPolicy::Keep) => crate::RemovalPolicy::Keep,
            };
            builder = builder.cleanup(crate::EffectCleanup {
                on_death: policy(raw.on_death),
                on_instigator_lost: policy(raw.on_instigator_lost),
            });
        }
        Ok(builder)
    }
}

#[cfg(feature = "ability-gameplay")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGameplayAbilityFile {
    #[serde(default)]
    gameplay_abilities: Vec<RawGameplayAbility>,
}

#[cfg(feature = "ability-gameplay")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGameplayAbility {
    #[serde(alias = "id")]
    ability: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    requirements: RawGameplayRequirements,
    #[serde(default)]
    costs: Vec<RawAbilityCost>,
    periodic: Option<RawPeriodicAbility>,
    #[serde(default)]
    cooldowns: Vec<RawCooldown>,
    #[serde(default)]
    target: RawTargetPolicy,
    #[serde(default)]
    effects: Vec<RawEffectBinding>,
}

#[cfg(feature = "ability-gameplay")]
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RawGameplayRequirements {
    #[serde(alias = "required_tags")]
    required_all: Vec<String>,
    #[serde(alias = "any_tags")]
    required_any: Vec<String>,
    #[serde(alias = "blocked_tags")]
    blocked: Vec<String>,
    attributes: Vec<RawAttributeRequirement>,
}

#[cfg(feature = "ability-gameplay")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAttributeRequirement {
    attribute: String,
    #[serde(default)]
    comparison: RawAttributeComparison,
    value: Option<f32>,
    #[serde(alias = "percent")]
    percent_of_max: Option<f32>,
}

#[cfg(feature = "ability-gameplay")]
#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RawAttributeComparison {
    #[default]
    #[serde(alias = "atleast")]
    AtLeast,
    #[serde(alias = "greaterthan")]
    GreaterThan,
    #[serde(alias = "atmost")]
    AtMost,
    #[serde(alias = "lessthan")]
    LessThan,
}

#[cfg(feature = "ability-gameplay")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAbilityCost {
    attribute: String,
    amount: f32,
    #[serde(default)]
    timing: RawCostTiming,
}

#[cfg(feature = "ability-gameplay")]
#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RawCostTiming {
    Start,
    #[default]
    Execute,
    Periodic,
    End,
}

#[cfg(feature = "ability-gameplay")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPeriodicAbility {
    #[serde(alias = "interval_ticks")]
    ticks: Option<u64>,
    #[serde(alias = "interval_ms")]
    ms: Option<u64>,
    #[serde(default)]
    effects: Vec<RawEffectBinding>,
}

#[cfg(feature = "ability-gameplay")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCooldown {
    #[serde(default)]
    kind: RawCooldownKind,
    tag: Option<String>,
    ticks: Option<u64>,
    ms: Option<u64>,
    #[serde(default)]
    timing: RawCooldownTiming,
}

#[cfg(feature = "ability-gameplay")]
#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RawCooldownKind {
    #[default]
    Independent,
    Shared,
    Category,
    Global,
}

#[cfg(feature = "ability-gameplay")]
#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RawCooldownTiming {
    Start,
    #[default]
    Execute,
    End,
}

#[cfg(feature = "ability-gameplay")]
#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RawTargetKind {
    #[default]
    Entity,
    SelfTarget,
    Entities,
    Position,
    Direction,
}

#[cfg(feature = "ability-gameplay")]
#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RawTargetInvalidation {
    #[default]
    Cancel,
    SkipInvalid,
    AllowEmpty,
    KeepPosition,
}

#[cfg(feature = "ability-gameplay")]
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RawTargetPolicy {
    required: bool,
    allow_self: bool,
    require_alive: bool,
    kind: RawTargetKind,
    min_targets: Option<usize>,
    max_targets: Option<usize>,
    required_tags: Vec<String>,
    blocked_tags: Vec<String>,
    invalidation: RawTargetInvalidation,
}

#[cfg(feature = "ability-gameplay")]
impl Default for RawTargetPolicy {
    fn default() -> Self {
        Self {
            required: false,
            allow_self: true,
            require_alive: true,
            kind: RawTargetKind::Entity,
            min_targets: None,
            max_targets: None,
            required_tags: Vec::new(),
            blocked_tags: Vec::new(),
            invalidation: RawTargetInvalidation::Cancel,
        }
    }
}

#[cfg(feature = "ability-gameplay")]
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEffectBinding {
    trigger: RawEffectTrigger,
    effect: String,
    #[serde(default)]
    target: RawEffectTarget,
    #[serde(default = "default_true")]
    remove_on_end: bool,
}

#[cfg(feature = "ability-gameplay")]
fn default_true() -> bool {
    true
}

#[cfg(feature = "ability-gameplay")]
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RawEffectTrigger {
    Start,
    Execute,
    Recover,
    End,
    Stop,
    Interrupt,
    Periodic,
}

#[cfg(feature = "ability-gameplay")]
#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RawEffectTarget {
    #[default]
    Caster,
    Target,
}

#[cfg(feature = "ability-gameplay")]
impl RawGameplayAbility {
    fn bind(
        self,
        at: &Site,
        attributes: &crate::AttributeRegistry,
        tags: &crate::TagRegistry,
        effects: &crate::EffectRegistry,
    ) -> Result<crate::GameplayAbilityBuilder, LoadError> {
        let attribute_id = |name: &str, path: &Site| {
            attributes
                .id(name)
                .ok_or_else(|| path.error(format!("unknown attribute {name:?}")))
        };
        let tag_id = |name: &str, path: &Site| {
            tags.id(name)
                .ok_or_else(|| path.error(format!("unknown tag {name:?}")))
        };

        let mut builder = crate::GameplayAbilityBuilder::new(self.ability);
        let tags_at = at.field("tags");
        for (i, name) in self.tags.iter().enumerate() {
            builder = builder.tag(tag_id(name, &tags_at.index(i))?);
        }

        let req_at = at.field("requirements");
        let required_all = crate::TagQuery::from_tags(tags, &self.requirements.required_all)
            .map_err(|error| req_at.field("required_all").error(error.to_string()))?;
        let required_any = crate::TagQuery::from_tags(tags, &self.requirements.required_any)
            .map_err(|error| req_at.field("required_any").error(error.to_string()))?;
        let blocked = crate::TagQuery::from_tags(tags, &self.requirements.blocked)
            .map_err(|error| req_at.field("blocked").error(error.to_string()))?;
        builder = builder.tag_requirements(
            crate::AbilityTagRequirements::new()
                .require_all(required_all)
                .require_any(required_any)
                .block(blocked),
        );
        for (i, requirement) in self.requirements.attributes.iter().enumerate() {
            let path = req_at.field("attributes").index(i);
            let attribute = attribute_id(&requirement.attribute, &path.field("attribute"))?;
            let comparison = match requirement.comparison {
                RawAttributeComparison::AtLeast => crate::AttributeComparison::AtLeast,
                RawAttributeComparison::GreaterThan => crate::AttributeComparison::GreaterThan,
                RawAttributeComparison::AtMost => crate::AttributeComparison::AtMost,
                RawAttributeComparison::LessThan => crate::AttributeComparison::LessThan,
            };
            let requirement = match (requirement.value, requirement.percent_of_max) {
                (Some(value), None) => {
                    crate::AttributeRequirement::new(attribute, comparison, value)
                }
                (None, Some(percent)) => {
                    crate::AttributeRequirement::percent_of_max(attribute, comparison, percent)
                }
                (Some(_), Some(_)) => {
                    return Err(path.error("specify either value or percent_of_max, not both"));
                }
                (None, None) => {
                    return Err(path.error("expected value or percent_of_max"));
                }
            };
            builder = builder.add_attribute_requirement(requirement);
        }

        for (i, cost) in self.costs.iter().enumerate() {
            let path = at.field("costs").index(i);
            let attribute = attribute_id(&cost.attribute, &path.field("attribute"))?;
            if !cost.amount.is_finite() || cost.amount < 0.0 {
                return Err(path
                    .field("amount")
                    .error("cost amount must be finite and non-negative"));
            }
            let timing = match cost.timing {
                RawCostTiming::Start => crate::CostTiming::Start,
                RawCostTiming::Execute => crate::CostTiming::Execute,
                RawCostTiming::Periodic => crate::CostTiming::Periodic,
                RawCostTiming::End => crate::CostTiming::End,
            };
            builder = builder.cost_at(timing, attribute, cost.amount);
        }

        if let Some(periodic) = self.periodic {
            let path = at.field("periodic");
            let ticks = resolve_raw_ticks(periodic.ticks, periodic.ms, &path)?;
            builder = builder.periodic(ticks);
            for (i, binding) in periodic.effects.into_iter().enumerate() {
                let binding =
                    bind_raw_effect_binding(binding, &path.field("effects").index(i), effects)?;
                builder = builder.periodic_binding(binding);
            }
        }

        for (i, cooldown) in self.cooldowns.iter().enumerate() {
            let path = at.field("cooldowns").index(i);
            let ticks = resolve_raw_ticks(cooldown.ticks, cooldown.ms, &path)?;
            let cooldown_tag = || -> Result<crate::TagId, LoadError> {
                let name = cooldown.tag.as_deref().ok_or_else(|| {
                    path.field("tag")
                        .error("shared and category cooldowns require a tag")
                })?;
                tag_id(name, &path.field("tag"))
            };
            let kind = match cooldown.kind {
                RawCooldownKind::Independent => crate::CooldownKind::Independent,
                RawCooldownKind::Shared => crate::CooldownKind::Shared(cooldown_tag()?),
                RawCooldownKind::Category => crate::CooldownKind::Category(cooldown_tag()?),
                RawCooldownKind::Global => crate::CooldownKind::Global,
            };
            let timing = match cooldown.timing {
                RawCooldownTiming::Start => crate::CooldownStartTiming::Start,
                RawCooldownTiming::Execute => crate::CooldownStartTiming::Execute,
                RawCooldownTiming::End => crate::CooldownStartTiming::End,
            };
            builder = builder.cooldown_at(timing, kind, ticks);
        }

        let target_at = at.field("target");
        let kind = match self.target.kind {
            RawTargetKind::Entity => crate::AbilityTargetKind::Entity,
            RawTargetKind::SelfTarget => crate::AbilityTargetKind::SelfTarget,
            RawTargetKind::Entities => crate::AbilityTargetKind::Entities,
            RawTargetKind::Position => crate::AbilityTargetKind::Position,
            RawTargetKind::Direction => crate::AbilityTargetKind::Direction,
        };
        builder = builder.target_kind(kind);
        if let Some(min) = self.target.min_targets {
            builder = builder.min_targets(min);
        }
        if let Some(max) = self.target.max_targets {
            builder = builder.max_targets(max);
        }
        let invalidation = match self.target.invalidation {
            RawTargetInvalidation::Cancel => crate::AbilityTargetInvalidation::Cancel,
            RawTargetInvalidation::SkipInvalid => crate::AbilityTargetInvalidation::SkipInvalid,
            RawTargetInvalidation::AllowEmpty => crate::AbilityTargetInvalidation::AllowEmpty,
            RawTargetInvalidation::KeepPosition => crate::AbilityTargetInvalidation::KeepPosition,
        };
        builder = builder.target_invalidation(invalidation);
        let required_tags = crate::TagQuery::from_tags(tags, &self.target.required_tags)
            .map_err(|error| target_at.field("required_tags").error(error.to_string()))?;
        let blocked_tags = crate::TagQuery::from_tags(tags, &self.target.blocked_tags)
            .map_err(|error| target_at.field("blocked_tags").error(error.to_string()))?;
        builder = builder
            .require_target_tags(required_tags)
            .block_target_tags(blocked_tags);
        builder = builder.target_policy(crate::AbilityTargetPolicy {
            required: self.target.required,
            allow_self: self.target.allow_self,
            require_alive: self.target.require_alive,
        });

        for (i, binding) in self.effects.into_iter().enumerate() {
            let binding = bind_raw_effect_binding(binding, &at.field("effects").index(i), effects)?;
            builder = builder.effect_binding(binding);
        }
        Ok(builder)
    }
}

#[cfg(feature = "ability-gameplay")]
fn bind_raw_effect_binding(
    raw: RawEffectBinding,
    at: &Site,
    effects: &crate::EffectRegistry,
) -> Result<crate::AbilityEffectBinding, LoadError> {
    let effect = effects.id(&raw.effect).ok_or_else(|| {
        at.field("effect")
            .error(format!("unknown effect {:?}", raw.effect))
    })?;
    let trigger = match raw.trigger {
        RawEffectTrigger::Start => crate::AbilityEffectTrigger::Start,
        RawEffectTrigger::Execute => crate::AbilityEffectTrigger::Execute,
        RawEffectTrigger::Recover => crate::AbilityEffectTrigger::Recover,
        RawEffectTrigger::End => crate::AbilityEffectTrigger::End,
        RawEffectTrigger::Stop => crate::AbilityEffectTrigger::Stop,
        RawEffectTrigger::Interrupt => crate::AbilityEffectTrigger::Interrupt,
        RawEffectTrigger::Periodic => crate::AbilityEffectTrigger::Periodic,
    };
    let target = match raw.target {
        RawEffectTarget::Caster => crate::AbilityEffectTarget::Caster,
        RawEffectTarget::Target => crate::AbilityEffectTarget::Target,
    };
    Ok(crate::AbilityEffectBinding::new(trigger, effect, target).remove_on_end(raw.remove_on_end))
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Fragment {
    capabilities: Vec<String>,
    abilities: Vec<RawAbility>,
    events: Vec<String>,
    states: Vec<RawState>,
    transitions: Vec<RawTransition>,
    #[cfg(feature = "ability-gameplay")]
    #[serde(default)]
    gameplay_abilities: Vec<RawGameplayAbility>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawState {
    id: String,
    parent: Option<String>,
    kind: RawStateKind,
    initial: Option<String>,
    #[serde(default)]
    requires: Vec<String>,
    #[serde(default)]
    blocks: Vec<String>,
    #[serde(default)]
    modifiers: RawModifiers,
    #[serde(default)]
    entry: Vec<String>,
    #[serde(default)]
    exit: Vec<String>,
    on_revoke: Option<RawRevoke>,
    #[serde(default)]
    executes_ability: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum RawStateKind {
    Atomic,
    Compound,
    Parallel,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawModifiers {
    #[serde(rename = "movement.speed_multiplier")]
    speed: Option<f32>,
    #[serde(default, rename = "movement.locked")]
    locked: bool,
}

impl RawModifiers {
    fn bind(self, at: &Site) -> Result<MovementModifiers, LoadError> {
        let modifiers = MovementModifiers {
            speed_multiplier: self.speed.unwrap_or(1.0),
            movement_locked: self.locked,
        };
        if !modifiers.valid() {
            return Err(at
                .extend(format_args!("[\"movement.speed_multiplier\"]"))
                .error("expected a finite multiplier in 0..=8"));
        }
        Ok(modifiers)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAbility {
    id: String,
    #[serde(default)]
    template: RawAbilityTemplate,
    #[serde(default)]
    preparation_ms: u64,
    #[serde(default)]
    execution_ms: u64,
    #[serde(default)]
    recovery_ms: u64,
    #[serde(default)]
    requires: Vec<String>,
    #[serde(default)]
    blocks: Vec<String>,
    #[serde(default)]
    modifiers: RawModifiers,
}

#[derive(Default, Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum RawAbilityTemplate {
    Instant,
    #[default]
    Cast,
    Charge,
    Channel,
    Toggle,
}

impl From<RawAbilityTemplate> for AbilityTemplate {
    fn from(value: RawAbilityTemplate) -> Self {
        match value {
            RawAbilityTemplate::Instant => Self::Instant,
            RawAbilityTemplate::Cast => Self::Cast,
            RawAbilityTemplate::Charge => Self::Charge,
            RawAbilityTemplate::Channel => Self::Channel,
            RawAbilityTemplate::Toggle => Self::Toggle,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRevoke {
    policy: RevokePolicy,
    target: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum RevokePolicy {
    RejectEntry,
    Fallback,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTransition {
    id: String,
    source: String,
    target: Option<String>,
    #[serde(default, rename = "type")]
    kind: RawTrigger,
    event: Option<String>,
    delay_ms: Option<u64>,
    #[serde(default)]
    priority: i32,
    guard: Option<RawGuard>,
    #[serde(default)]
    actions: Vec<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum RawTrigger {
    #[default]
    Event,
    Always,
    After,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGuard {
    name: String,
    #[serde(default)]
    args: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawArchetype {
    id: String,
    #[serde(default)]
    grant_capabilities: Vec<String>,
    #[serde(default)]
    block_capabilities: Vec<String>,
    #[serde(default)]
    enable_states: Vec<String>,
    #[serde(default)]
    disable_states: Vec<String>,
    #[serde(default)]
    modifiers: RawModifiers,
}

fn read_json<T: DeserializeOwned>(at: &Site) -> Result<T, LoadError> {
    let source = fs::read(&at.file).map_err(|error| at.error(error.to_string()))?;
    let mut parser = serde_json::Deserializer::from_slice(&source);
    let value = serde_path_to_error::deserialize(&mut parser).map_err(|error| {
        let path = error.path().to_string();
        let site = if path == "." {
            at.clone()
        } else if path.starts_with('[') {
            at.extend(format_args!("{path}"))
        } else {
            at.field(&path)
        };
        site.error(error.inner().to_string())
    })?;
    parser.end().map_err(|error| at.error(error.to_string()))?;
    Ok(value)
}

fn asset_site(root: &Path, path: &Path, at: &Site) -> Result<Site, LoadError> {
    if path.as_os_str().is_empty()
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(at.error(format!(
            "expected a relative asset path without '..', got {}",
            path.display()
        )));
    }
    let file = root.join(path);
    let resolved = file
        .canonicalize()
        .map_err(|error| at.error(format!("{}: {error}", file.display())))?;
    if !resolved.starts_with(root) || !resolved.is_file() {
        return Err(at.error(format!(
            "{} is not a regular file inside the manifest directory",
            file.display()
        )));
    }
    Ok(Site::root(resolved))
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.trim() == name
}

/// Allocation order is declaration order, never tree-map order. The map is
/// only for reference resolution and diagnostics.
#[derive(Default)]
struct Names {
    entries: BTreeMap<String, (u32, Site)>,
    ordered: Vec<String>,
}

impl Names {
    fn declare(&mut self, name: &str, at: Site, repeated_ok: bool) -> Result<(), LoadError> {
        if !valid_name(name) {
            return Err(at.error("ID must not be empty or have surrounding whitespace"));
        }
        match self.entries.entry(name.to_owned()) {
            Entry::Occupied(_) if repeated_ok => Ok(()),
            Entry::Occupied(entry) => {
                let (_, first) = entry.get();
                Err(at.error(format!(
                    "duplicate ID {name:?}; first declared at {}:{}",
                    first.file.display(),
                    first.json_path
                )))
            }
            Entry::Vacant(slot) => {
                let id = u32::try_from(self.ordered.len()).map_err(|_| at.error("too many IDs"))?;
                self.ordered.push(name.to_owned());
                slot.insert((id, at));
                Ok(())
            }
        }
    }

    fn get(&self, name: &str, at: &Site, kind: &str) -> Result<u32, LoadError> {
        self.entries
            .get(name)
            .map(|(index, _)| *index)
            .ok_or_else(|| at.error(format!("unknown {kind} {name:?}")))
    }

    fn site(&self, name: &str) -> Option<&Site> {
        self.entries.get(name).map(|(_, site)| site)
    }

    fn list<T>(
        &self,
        names: &[String],
        at: &Site,
        kind: &str,
        to_id: impl Fn(u32) -> T,
    ) -> Result<Vec<T>, LoadError> {
        names
            .iter()
            .enumerate()
            .map(|(i, name)| self.get(name, &at.index(i), kind).map(&to_id))
            .collect()
    }
}

#[derive(Default)]
struct Merge {
    capabilities: Names,
    abilities: Names,
    events: Names,
    states: Names,
    transitions: Names,
    archetypes: Names,
    ability_defs: Vec<(Site, RawAbility)>,
    state_defs: Vec<(Site, RawState)>,
    transition_defs: Vec<(Site, RawTransition)>,
    archetype_defs: Vec<(Site, RawArchetype)>,
    #[cfg(feature = "attributes")]
    attributes: crate::attributes::AttributeRegistry,
    #[cfg(feature = "tags")]
    tags: crate::tags::TagRegistry,
    #[cfg(feature = "effects")]
    effect_defs: Vec<(Site, RawEffect)>,
    #[cfg(feature = "effects")]
    effect_sites: BTreeMap<String, Site>,
    #[cfg(feature = "ability-gameplay")]
    gameplay_defs: Vec<(Site, RawGameplayAbility)>,
    #[cfg(feature = "ability-gameplay")]
    gameplay_sites: BTreeMap<String, Site>,
}

impl Merge {
    fn add_fragment(&mut self, at: &Site, fragment: Fragment) -> Result<(), LoadError> {
        for (i, name) in fragment.capabilities.iter().enumerate() {
            self.capabilities
                .declare(name, at.field("capabilities").index(i), true)?;
        }
        for (i, ability) in fragment.abilities.into_iter().enumerate() {
            let at = at.field("abilities").index(i);
            self.abilities.declare(&ability.id, at.field("id"), false)?;
            self.ability_defs.push((at, ability));
        }
        for (i, name) in fragment.events.iter().enumerate() {
            self.events
                .declare(name, at.field("events").index(i), true)?;
        }
        for (i, state) in fragment.states.into_iter().enumerate() {
            let at = at.field("states").index(i);
            self.states.declare(&state.id, at.field("id"), false)?;
            self.state_defs.push((at, state));
        }
        for (i, transition) in fragment.transitions.into_iter().enumerate() {
            let at = at.field("transitions").index(i);
            self.transitions
                .declare(&transition.id, at.field("id"), false)?;
            self.transition_defs.push((at, transition));
        }
        #[cfg(feature = "ability-gameplay")]
        for (i, ability) in fragment.gameplay_abilities.into_iter().enumerate() {
            self.gameplay_defs
                .push((at.field("gameplay_abilities").index(i), ability));
        }
        Ok(())
    }

    fn add_archetype(&mut self, at: Site, archetype: RawArchetype) -> Result<(), LoadError> {
        self.archetypes
            .declare(&archetype.id, at.field("id"), false)?;
        self.archetype_defs.push((at, archetype));
        Ok(())
    }

    #[cfg(feature = "effects")]
    fn build_effects(&mut self, machine: &Site) -> Result<crate::EffectRegistry, LoadError> {
        let defs = std::mem::take(&mut self.effect_defs);
        let mut sites = BTreeMap::new();
        let mut builder = crate::EffectRegistry::builder(&self.attributes, &self.tags);
        for (at, raw) in defs {
            if !valid_name(&raw.id) {
                return Err(at
                    .field("id")
                    .error("effect ID must not be empty or have surrounding whitespace"));
            }
            if sites.contains_key(&raw.id) {
                return Err(at
                    .field("id")
                    .error(format!("duplicate effect ID {:?}", raw.id)));
            }
            sites.insert(raw.id.clone(), at.clone());
            let bound = raw.bind(
                &at,
                &self.states,
                &self.capabilities,
                &self.attributes,
                &self.tags,
            )?;
            builder = builder.effect(bound);
        }
        let registry = builder.build().map_err(|error| {
            sites
                .get(error.item())
                .unwrap_or(machine)
                .error(error.to_string())
        })?;
        self.effect_sites = sites;
        Ok(registry)
    }

    #[cfg_attr(not(feature = "effects"), allow(unused_mut))]
    fn compile(
        mut self,
        machine: &Site,
        machine_id: String,
        registry: &CallbackRegistry,
    ) -> Result<ActorRuntime, LoadError> {
        #[cfg(feature = "effects")]
        let effects = self.build_effects(machine)?;
        #[cfg(feature = "ability-gameplay")]
        let gameplay_abilities = {
            let defs = std::mem::take(&mut self.gameplay_defs);
            let mut sites = BTreeMap::new();
            let mut builders = Vec::with_capacity(defs.len());
            for (at, raw) in defs {
                let name = raw.ability.clone();
                if !valid_name(&name) {
                    return Err(at
                        .field("ability")
                        .error("ability ID must not be empty or have surrounding whitespace"));
                }
                if sites.contains_key(&name) {
                    return Err(at.field("ability").error(format!(
                        "duplicate gameplay ability definition for {name:?}"
                    )));
                }
                sites.insert(name, at.clone());
                builders.push(raw.bind(&at, &self.attributes, &self.tags, &effects)?);
            }
            self.gameplay_sites = sites;
            builders
        };
        if let Err(error) = validate_event_names(&self.events.ordered) {
            let at = self.events.site(&error.item).unwrap_or(machine);
            return Err(at.error(error.to_string()));
        }
        let resolve = Resolve {
            states: &self.states,
            capabilities: &self.capabilities,
            events: &self.events,
            registry,
        };
        let abilities = self
            .ability_defs
            .into_iter()
            .map(|(at, raw)| resolve.ability(&at, raw))
            .collect::<Result<_, _>>()?;
        let states = self
            .state_defs
            .into_iter()
            .map(|(at, raw)| resolve.state(&at, raw))
            .collect::<Result<_, _>>()?;
        let transitions = self
            .transition_defs
            .into_iter()
            .map(|(at, raw)| resolve.transition(&at, raw))
            .collect::<Result<_, _>>()?;
        let archetypes = self
            .archetype_defs
            .into_iter()
            .map(|(at, raw)| resolve.archetype(&at, raw))
            .collect::<Result<_, _>>()?;
        compile(Definition {
            machine_id,
            states,
            transitions,
            archetypes,
            capabilities: self.capabilities.ordered,
            abilities,
            events: self.events.ordered,
            #[cfg(feature = "attributes")]
            attributes: self.attributes,
            #[cfg(feature = "tags")]
            tags: self.tags,
            #[cfg(feature = "effects")]
            effects,
            #[cfg(feature = "ability-gameplay")]
            gameplay_abilities,
        })
        .map_err(|error| {
            let at = match error.section {
                BuildSection::Machine => None,
                BuildSection::State => self.states.site(&error.item),
                BuildSection::Transition => self.transitions.site(&error.item),
                BuildSection::Ability => self.abilities.site(&error.item),
                BuildSection::Archetype => self.archetypes.site(&error.item),
                BuildSection::Capability => self
                    .capabilities
                    .entries
                    .get(&error.item)
                    .map(|(_, site)| site),
                BuildSection::Event => self.events.entries.get(&error.item).map(|(_, site)| site),
                #[cfg(feature = "effects")]
                BuildSection::Effect => self.effect_sites.get(&error.item),
                #[cfg(feature = "ability-gameplay")]
                BuildSection::GameplayAbility => self.gameplay_sites.get(&error.item),
            }
            .unwrap_or(machine);
            at.error(error.to_string())
        })
    }
}

struct Resolve<'a> {
    states: &'a Names,
    capabilities: &'a Names,
    events: &'a Names,
    registry: &'a CallbackRegistry,
}

impl Resolve<'_> {
    fn state_id(&self, name: &str, at: &Site) -> Result<StateKey, LoadError> {
        self.states.get(name, at, "state").map(StateKey)
    }

    fn actions(&self, names: &[String], at: &Site) -> Result<Vec<RegisteredAction>, LoadError> {
        names
            .iter()
            .enumerate()
            .map(|(i, name)| {
                self.registry
                    .actions
                    .get(name)
                    .copied()
                    .ok_or_else(|| at.index(i).error(format!("unknown action {name:?}")))
            })
            .collect()
    }

    fn state(&self, at: &Site, raw: RawState) -> Result<StateDef, LoadError> {
        let parent = raw
            .parent
            .as_deref()
            .map(|id| self.state_id(id, &at.field("parent")))
            .transpose()?;
        let initial = at.field("initial");
        let kind = match (raw.kind, raw.initial.as_deref()) {
            (RawStateKind::Compound, Some(id)) => StateKind::Compound {
                initial: self.state_id(id, &initial)?,
            },
            (RawStateKind::Compound, None) => {
                return Err(initial.error("compound state requires an initial child"));
            }
            (RawStateKind::Parallel, None) => StateKind::Parallel,
            (RawStateKind::Atomic, None) => StateKind::Atomic,
            (_, Some(_)) => {
                return Err(initial.error("only a compound state may specify an initial child"));
            }
        };
        let fallback = if let Some(revoke) = raw.on_revoke {
            let at = at.field("on_revoke").field("target");
            match (revoke.policy, revoke.target.as_deref()) {
                (RevokePolicy::Fallback, Some(id)) => Some(self.state_id(id, &at)?),
                (RevokePolicy::Fallback, None) => {
                    return Err(at.error("fallback policy requires a target"));
                }
                (RevokePolicy::RejectEntry, Some(_)) => {
                    return Err(at.error("reject_entry policy cannot have a target"));
                }
                (RevokePolicy::RejectEntry, None) => None,
            }
        } else {
            None
        };
        Ok(StateDef {
            name: raw.id,
            parent,
            kind,
            fallback,
            requires: self.capabilities.list(
                &raw.requires,
                &at.field("requires"),
                "capability",
                CapabilityId,
            )?,
            blocks: self.capabilities.list(
                &raw.blocks,
                &at.field("blocks"),
                "capability",
                CapabilityId,
            )?,
            modifiers: raw.modifiers.bind(&at.field("modifiers"))?,
            entry: self.actions(&raw.entry, &at.field("entry"))?,
            exit: self.actions(&raw.exit, &at.field("exit"))?,
            executes_ability: raw.executes_ability,
        })
    }

    fn ability(&self, at: &Site, raw: RawAbility) -> Result<(String, AbilityDef), LoadError> {
        Ok((
            raw.id,
            AbilityDef {
                spec: AbilitySpec {
                    template: raw.template.into(),
                    preparation: Duration::from_millis(raw.preparation_ms),
                    execution: Duration::from_millis(raw.execution_ms),
                    recovery: Duration::from_millis(raw.recovery_ms),
                },
                requires: self.capabilities.list(
                    &raw.requires,
                    &at.field("requires"),
                    "capability",
                    CapabilityId,
                )?,
                blocks: self.capabilities.list(
                    &raw.blocks,
                    &at.field("blocks"),
                    "capability",
                    CapabilityId,
                )?,
                modifiers: raw.modifiers.bind(&at.field("modifiers"))?,
            },
        ))
    }

    fn transition(&self, at: &Site, raw: RawTransition) -> Result<TransitionDef, LoadError> {
        let trigger = match raw.kind {
            RawTrigger::Event => {
                if raw.delay_ms.is_some() {
                    return Err(at
                        .field("delay_ms")
                        .error("only 'after' transitions can specify a delay"));
                }
                let at = at.field("event");
                let name = raw
                    .event
                    .as_deref()
                    .ok_or_else(|| at.error("event transition requires an event name"))?;
                let id = self.events.get(name, &at, "event")?;
                Trigger::Event(
                    EventMatch::named(EventId(id), name)
                        .expect("event names are validated before transition resolution"),
                )
            }
            RawTrigger::Always | RawTrigger::After => {
                if raw.event.is_some() {
                    return Err(at
                        .field("event")
                        .error("only 'event' transitions can specify an event name"));
                }
                if matches!(raw.kind, RawTrigger::After) {
                    let ms = raw.delay_ms.ok_or_else(|| {
                        at.field("delay_ms")
                            .error("'after' transition requires a delay")
                    })?;
                    Trigger::After(Duration::from_millis(ms))
                } else {
                    if raw.delay_ms.is_some() {
                        return Err(at
                            .field("delay_ms")
                            .error("only 'after' transitions can specify a delay"));
                    }
                    Trigger::Always
                }
            }
        };
        let guard = if let Some(guard) = raw.guard {
            let at = at.field("guard");
            let binding = self.registry.guards.get(&guard.name).ok_or_else(|| {
                at.field("name")
                    .error(format!("unknown guard {:?}", guard.name))
            })?;
            (binding.validate)(guard.args).map_err(|reason| {
                at.field("args")
                    .error(format!("guard {:?}: {reason}", guard.name))
            })?;
            Some((binding.callback, guard.args))
        } else {
            None
        };
        Ok(TransitionDef {
            name: raw.id,
            source: self.state_id(&raw.source, &at.field("source"))?,
            target: raw
                .target
                .as_deref()
                .map(|id| self.state_id(id, &at.field("target")))
                .transpose()?,
            trigger,
            guard,
            priority: raw.priority,
            actions: self.actions(&raw.actions, &at.field("actions"))?,
        })
    }

    fn archetype(
        &self,
        at: &Site,
        raw: RawArchetype,
    ) -> Result<(String, PermissionSource), LoadError> {
        Ok((
            raw.id,
            PermissionSource {
                grant_states: self.states.list(
                    &raw.enable_states,
                    &at.field("enable_states"),
                    "state",
                    StateKey,
                )?,
                block_states: self.states.list(
                    &raw.disable_states,
                    &at.field("disable_states"),
                    "state",
                    StateKey,
                )?,
                grant_capabilities: self.capabilities.list(
                    &raw.grant_capabilities,
                    &at.field("grant_capabilities"),
                    "capability",
                    CapabilityId,
                )?,
                block_capabilities: self.capabilities.list(
                    &raw.block_capabilities,
                    &at.field("block_capabilities"),
                    "capability",
                    CapabilityId,
                )?,
                modifiers: raw.modifiers.bind(&at.field("modifiers"))?,
            },
        ))
    }
}

/// Read a manifest and its ordered JSON fragments. Returns a complete runtime
/// or a path-qualified error; does not modify any Bevy World on failure.
pub fn load_actor_runtime(
    manifest_path: impl AsRef<Path>,
    registry: &CallbackRegistry,
) -> Result<ActorRuntime, LoadError> {
    let manifest = Site::root(manifest_path);
    let raw: Manifest = read_json(&manifest)?;
    if raw.schema_version != SCHEMA_VERSION {
        return Err(manifest.field("schema_version").error(format!(
            "expected schema version {SCHEMA_VERSION}, got {}",
            raw.schema_version
        )));
    }
    let machine = manifest.field("machine_id");
    if !valid_name(&raw.machine_id) {
        return Err(machine.error("machine ID must not be empty or have surrounding whitespace"));
    }
    let state_files = manifest.field("state_files");
    if raw.state_files.is_empty() {
        return Err(state_files.error("expected at least one state file"));
    }
    let root = manifest
        .file
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let root = root
        .canonicalize()
        .map_err(|error| manifest.error(error.to_string()))?;
    let mut merge = Merge::default();
    for (i, path) in raw.state_files.iter().enumerate() {
        let at = asset_site(&root, path, &state_files.index(i))?;
        merge.add_fragment(&at, read_json(&at)?)?;
    }
    let archetype_files = manifest.field("archetype_files");
    for (i, path) in raw.archetype_files.iter().enumerate() {
        let at = asset_site(&root, path, &archetype_files.index(i))?;
        let value = read_json(&at)?;
        merge.add_archetype(at, value)?;
    }
    #[cfg(feature = "attributes")]
    {
        let files = manifest.field("attribute_files");
        let mut sites = BTreeMap::new();
        let mut builder = crate::attributes::AttributeRegistryBuilder::new();
        for (i, path) in raw.attribute_files.iter().enumerate() {
            let at = asset_site(&root, path, &files.index(i))?;
            let value: RawAttributeFile = read_json(&at)?;
            for (index, attribute) in value.attributes.into_iter().enumerate() {
                let item = at.field("attributes").index(index);
                if attribute.name.is_empty() || attribute.name.trim() != attribute.name {
                    return Err(item
                        .error("attribute name must not be empty or have surrounding whitespace"));
                }
                sites.insert(attribute.name.clone(), item);
                builder = builder.attribute(attribute.bind());
            }
        }
        merge.attributes = builder.build().map_err(|error| {
            sites
                .get(error.item())
                .unwrap_or(&manifest)
                .error(error.to_string())
        })?;
    }
    #[cfg(feature = "effects")]
    {
        let files = manifest.field("effect_files");
        for (i, path) in raw.effect_files.iter().enumerate() {
            let at = asset_site(&root, path, &files.index(i))?;
            let value: RawEffectFile = read_json(&at)?;
            for (index, effect) in value.effects.into_iter().enumerate() {
                merge
                    .effect_defs
                    .push((at.field("effects").index(index), effect));
            }
        }
    }
    #[cfg(feature = "ability-gameplay")]
    {
        let files = manifest.field("gameplay_ability_files");
        for (i, path) in raw.gameplay_ability_files.iter().enumerate() {
            let at = asset_site(&root, path, &files.index(i))?;
            let value: RawGameplayAbilityFile = read_json(&at)?;
            for (index, ability) in value.gameplay_abilities.into_iter().enumerate() {
                merge
                    .gameplay_defs
                    .push((at.field("gameplay_abilities").index(index), ability));
            }
        }
    }
    #[cfg(feature = "tags")]
    {
        let files = manifest.field("tag_files");
        let mut sites = BTreeMap::new();
        let mut builder = crate::tags::TagRegistryBuilder::new();
        for (i, path) in raw.tag_files.iter().enumerate() {
            let at = asset_site(&root, path, &files.index(i))?;
            let value: RawTagFile = read_json(&at)?;
            for (index, tag) in value.tags.into_iter().enumerate() {
                sites.insert(tag.clone(), at.field("tags").index(index));
                builder = builder.tag(tag);
            }
        }
        merge.tags = builder.build().map_err(|error| {
            sites
                .get(error.item())
                .unwrap_or(&manifest)
                .error(error.to_string())
        })?;
    }
    merge.compile(&machine, raw.machine_id, registry)
}

#[cfg(feature = "attributes")]
fn read_attribute_source(at: &Site) -> Result<Vec<RawAttribute>, LoadError> {
    Ok(read_json::<RawAttributeFile>(at)?.attributes)
}

/// Load a standalone `attributes.json` file into a shared registry.
#[cfg(feature = "attributes")]
pub fn load_attribute_registry(
    path: impl AsRef<Path>,
) -> Result<crate::attributes::AttributeRegistry, LoadError> {
    let at = Site::root(path);
    let mut builder = crate::attributes::AttributeRegistryBuilder::new();
    for attribute in read_attribute_source(&at)? {
        builder = builder.attribute(attribute.bind());
    }
    builder.build().map_err(|error| at.error(error.to_string()))
}

/// Load a standalone `tags.json` file into a shared hierarchical registry.
#[cfg(feature = "tags")]
pub fn load_tag_registry(path: impl AsRef<Path>) -> Result<crate::tags::TagRegistry, LoadError> {
    let at = Site::root(path);
    let value: RawTagFile = read_json(&at)?;
    let mut builder = crate::tags::TagRegistryBuilder::new();
    for tag in value.tags {
        builder = builder.tag(tag);
    }
    builder.build().map_err(|error| at.error(error.to_string()))
}
