//! Public, validated Rust construction API for Actor statecharts.
//!
//! Builders resolve names to typed IDs in declaration order and then run the
//! same validation and lowering as the JSON loader. The resulting
//! [`ActorRuntime`] is independent of the `assets-json` feature.

use std::{collections::BTreeMap, time::Duration};

use crate::{
    AbilitySpec, ActorRuntime, CapabilityId, GuardFn, MovementModifiers, PermissionSource,
    RegisteredAction, StateKey,
    abilities::AbilityDef,
    graph::{
        BuildError, BuildSection, Definition, EventMatch, StateDef, StateKind, TransitionDef,
        Trigger, compile, index_event_names, index_names,
    },
};

/// Entry point for constructing an [`ActorRuntime`] from Rust definitions.
///
/// IDs are names declared in deterministic order. Transitions and archetypes
/// may refer to states, capabilities, and events by name; unknown or duplicate
/// names are reported as [`BuildError`] before any runtime is returned.
#[derive(Clone, Debug)]
pub struct ActorBuilder {
    machine_id: String,
    capabilities: Vec<String>,
    abilities: Vec<AbilityBuilder>,
    events: Vec<String>,
    states: Vec<StateBuilder>,
    transitions: Vec<TransitionBuilder>,
    archetypes: Vec<ArchetypeBuilder>,
    #[cfg(feature = "attributes")]
    attributes: crate::attributes::AttributeRegistry,
    #[cfg(feature = "tags")]
    tags: crate::tags::TagRegistry,
    #[cfg(feature = "effects")]
    effects: crate::effects::EffectRegistry,
    #[cfg(feature = "ability-gameplay")]
    gameplay_abilities: Vec<crate::ability_gameplay::GameplayAbilityBuilder>,
}

impl ActorBuilder {
    pub fn new(machine_id: impl Into<String>) -> Self {
        Self {
            machine_id: machine_id.into(),
            capabilities: Vec::new(),
            abilities: Vec::new(),
            events: Vec::new(),
            states: Vec::new(),
            transitions: Vec::new(),
            archetypes: Vec::new(),
            #[cfg(feature = "attributes")]
            attributes: crate::attributes::AttributeRegistry::default(),
            #[cfg(feature = "tags")]
            tags: crate::tags::TagRegistry::default(),
            #[cfg(feature = "effects")]
            effects: crate::effects::EffectRegistry::default(),
            #[cfg(feature = "ability-gameplay")]
            gameplay_abilities: Vec::new(),
        }
    }

    /// Attach shared attribute definitions to this runtime.
    #[cfg(feature = "attributes")]
    pub fn attributes(mut self, attributes: crate::attributes::AttributeRegistry) -> Self {
        self.attributes = attributes;
        self
    }

    /// Attach shared gameplay tag definitions to this runtime.
    #[cfg(feature = "tags")]
    pub fn tags(mut self, tags: crate::tags::TagRegistry) -> Self {
        self.tags = tags;
        self
    }

    /// Attach validated gameplay effect definitions to this runtime.
    #[cfg(feature = "effects")]
    pub fn effects(mut self, effects: crate::effects::EffectRegistry) -> Self {
        self.effects = effects;
        self
    }

    /// Attach one gameplay ability declaration linked to an existing ability name.
    #[cfg(feature = "ability-gameplay")]
    pub fn gameplay_ability(
        mut self,
        ability: crate::ability_gameplay::GameplayAbilityBuilder,
    ) -> Self {
        self.gameplay_abilities.push(ability);
        self
    }

    /// Attach several gameplay ability declarations in deterministic order.
    #[cfg(feature = "ability-gameplay")]
    pub fn gameplay_abilities(
        mut self,
        abilities: impl IntoIterator<Item = crate::ability_gameplay::GameplayAbilityBuilder>,
    ) -> Self {
        self.gameplay_abilities.extend(abilities);
        self
    }

    pub fn capability(mut self, name: impl Into<String>) -> Self {
        self.capabilities.push(name.into());
        self
    }

    pub fn event(mut self, name: impl Into<String>) -> Self {
        self.events.push(name.into());
        self
    }

    pub fn ability(mut self, ability: AbilityBuilder) -> Self {
        self.abilities.push(ability);
        self
    }

    pub fn state(mut self, state: StateBuilder) -> Self {
        self.states.push(state);
        self
    }

    pub fn transition(mut self, transition: TransitionBuilder) -> Self {
        self.transitions.push(transition);
        self
    }

    pub fn archetype(mut self, archetype: ArchetypeBuilder) -> Self {
        self.archetypes.push(archetype);
        self
    }

    /// Resolve names and validate the complete chart.
    pub fn build(self) -> Result<ActorRuntime, BuildError> {
        let state_keys = index_names(
            self.states.iter().map(|state| state.name.as_str()),
            StateKey,
            BuildSection::State,
        )?;
        let capability_ids = index_names(
            self.capabilities.iter().map(String::as_str),
            CapabilityId,
            BuildSection::Capability,
        )?;
        let event_ids = index_event_names(&self.events)?;

        let states = self
            .states
            .into_iter()
            .map(|builder| {
                let StateBuilder {
                    name,
                    parent,
                    kind,
                    requires,
                    blocks,
                    modifiers,
                    entry,
                    exit,
                    fallback,
                    executes_ability,
                } = builder;
                let resolve_state = |reference: &str, what: &str| {
                    lookup(&state_keys, reference, BuildSection::State, &name, what)
                };
                let parent = parent
                    .as_deref()
                    .map(|reference| resolve_state(reference, "parent state"))
                    .transpose()?;
                let kind = match kind {
                    StateKindBuilder::Atomic => StateKind::Atomic,
                    StateKindBuilder::Compound { initial } => StateKind::Compound {
                        initial: resolve_state(&initial, "initial state")?,
                    },
                    StateKindBuilder::Parallel => StateKind::Parallel,
                };
                let fallback = fallback
                    .as_deref()
                    .map(|reference| resolve_state(reference, "fallback state"))
                    .transpose()?;
                let requires = resolve_list(
                    &capability_ids,
                    &requires,
                    BuildSection::State,
                    &name,
                    "capability",
                )?;
                let blocks = resolve_list(
                    &capability_ids,
                    &blocks,
                    BuildSection::State,
                    &name,
                    "capability",
                )?;
                Ok(StateDef {
                    name,
                    parent,
                    kind,
                    requires,
                    blocks,
                    modifiers,
                    entry,
                    exit,
                    fallback,
                    executes_ability,
                })
            })
            .collect::<Result<Vec<_>, BuildError>>()?;

        let abilities = self
            .abilities
            .into_iter()
            .map(|builder| {
                let AbilityBuilder {
                    name,
                    spec,
                    requires,
                    blocks,
                    modifiers,
                } = builder;
                let requires = resolve_list(
                    &capability_ids,
                    &requires,
                    BuildSection::Ability,
                    &name,
                    "capability",
                )?;
                let blocks = resolve_list(
                    &capability_ids,
                    &blocks,
                    BuildSection::Ability,
                    &name,
                    "capability",
                )?;
                Ok((
                    name,
                    AbilityDef {
                        spec,
                        requires,
                        blocks,
                        modifiers,
                    },
                ))
            })
            .collect::<Result<Vec<_>, BuildError>>()?;

        let transitions = self
            .transitions
            .into_iter()
            .map(|builder| {
                let TransitionBuilder {
                    name,
                    source,
                    target,
                    trigger,
                    priority,
                    guard,
                    actions,
                } = builder;
                let source = lookup(
                    &state_keys,
                    &source,
                    BuildSection::Transition,
                    &name,
                    "source state",
                )?;
                let target = target
                    .as_deref()
                    .map(|reference| {
                        lookup(
                            &state_keys,
                            reference,
                            BuildSection::Transition,
                            &name,
                            "target state",
                        )
                    })
                    .transpose()?;
                let trigger = match trigger {
                    TriggerBuilder::Event(event) => {
                        let id =
                            lookup(&event_ids, &event, BuildSection::Transition, &name, "event")?;
                        let event = EventMatch::named(id, &event)
                            .expect("event names are validated before transition resolution");
                        Trigger::Event(event)
                    }
                    TriggerBuilder::Always => Trigger::Always,
                    TriggerBuilder::After(delay) => Trigger::After(delay),
                };
                Ok(TransitionDef {
                    name,
                    source,
                    target,
                    trigger,
                    priority,
                    guard,
                    actions,
                })
            })
            .collect::<Result<Vec<_>, BuildError>>()?;

        let archetypes = self
            .archetypes
            .into_iter()
            .map(|builder| {
                let ArchetypeBuilder {
                    name,
                    grant_capabilities,
                    block_capabilities,
                    grant_states,
                    block_states,
                    modifiers,
                } = builder;
                Ok((
                    name.clone(),
                    PermissionSource {
                        grant_states: resolve_list(
                            &state_keys,
                            &grant_states,
                            BuildSection::Archetype,
                            &name,
                            "state",
                        )?,
                        block_states: resolve_list(
                            &state_keys,
                            &block_states,
                            BuildSection::Archetype,
                            &name,
                            "state",
                        )?,
                        grant_capabilities: resolve_list(
                            &capability_ids,
                            &grant_capabilities,
                            BuildSection::Archetype,
                            &name,
                            "capability",
                        )?,
                        block_capabilities: resolve_list(
                            &capability_ids,
                            &block_capabilities,
                            BuildSection::Archetype,
                            &name,
                            "capability",
                        )?,
                        modifiers,
                    },
                ))
            })
            .collect::<Result<Vec<_>, BuildError>>()?;

        compile(Definition {
            machine_id: self.machine_id,
            capabilities: self.capabilities,
            abilities,
            events: self.events,
            states,
            transitions,
            archetypes,
            #[cfg(feature = "attributes")]
            attributes: self.attributes,
            #[cfg(feature = "tags")]
            tags: self.tags,
            #[cfg(feature = "effects")]
            effects: self.effects,
            #[cfg(feature = "ability-gameplay")]
            gameplay_abilities: self.gameplay_abilities,
        })
    }
}

/// A state declaration for [`ActorBuilder`].
#[derive(Clone, Debug)]
pub struct StateBuilder {
    name: String,
    parent: Option<String>,
    kind: StateKindBuilder,
    requires: Vec<String>,
    blocks: Vec<String>,
    modifiers: MovementModifiers,
    entry: Vec<RegisteredAction>,
    exit: Vec<RegisteredAction>,
    fallback: Option<String>,
    executes_ability: bool,
}

#[derive(Clone, Debug)]
pub enum StateKindBuilder {
    Atomic,
    Compound { initial: String },
    Parallel,
}

impl StateBuilder {
    fn new(name: impl Into<String>, kind: StateKindBuilder) -> Self {
        Self {
            name: name.into(),
            parent: None,
            kind,
            requires: Vec::new(),
            blocks: Vec::new(),
            modifiers: MovementModifiers::default(),
            entry: Vec::new(),
            exit: Vec::new(),
            fallback: None,
            executes_ability: false,
        }
    }

    pub fn atomic(name: impl Into<String>) -> Self {
        Self::new(name, StateKindBuilder::Atomic)
    }

    pub fn compound(name: impl Into<String>, initial: impl Into<String>) -> Self {
        Self::new(
            name,
            StateKindBuilder::Compound {
                initial: initial.into(),
            },
        )
    }

    pub fn parallel(name: impl Into<String>) -> Self {
        Self::new(name, StateKindBuilder::Parallel)
    }

    pub fn parent(mut self, parent: impl Into<String>) -> Self {
        self.parent = Some(parent.into());
        self
    }

    pub fn requires<I, S>(mut self, capabilities: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.requires
            .extend(capabilities.into_iter().map(Into::into));
        self
    }

    pub fn blocks<I, S>(mut self, capabilities: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.blocks.extend(capabilities.into_iter().map(Into::into));
        self
    }

    pub fn modifiers(mut self, modifiers: MovementModifiers) -> Self {
        self.modifiers = modifiers;
        self
    }

    pub fn entry(mut self, action: RegisteredAction) -> Self {
        self.entry.push(action);
        self
    }

    pub fn exit(mut self, action: RegisteredAction) -> Self {
        self.exit.push(action);
        self
    }

    pub fn fallback(mut self, state: impl Into<String>) -> Self {
        self.fallback = Some(state.into());
        self
    }

    pub fn executes_ability(mut self, executes_ability: bool) -> Self {
        self.executes_ability = executes_ability;
        self
    }
}

/// A transition declaration for [`ActorBuilder`].
#[derive(Clone, Debug)]
pub struct TransitionBuilder {
    name: String,
    source: String,
    target: Option<String>,
    trigger: TriggerBuilder,
    priority: i32,
    guard: Option<(GuardFn, u64)>,
    actions: Vec<RegisteredAction>,
}

#[derive(Clone, Debug)]
pub enum TriggerBuilder {
    Event(String),
    Always,
    After(Duration),
}

impl TransitionBuilder {
    fn new(name: impl Into<String>, source: impl Into<String>, trigger: TriggerBuilder) -> Self {
        Self {
            name: name.into(),
            source: source.into(),
            target: None,
            trigger,
            priority: 0,
            guard: None,
            actions: Vec::new(),
        }
    }

    pub fn event(
        name: impl Into<String>,
        source: impl Into<String>,
        event: impl Into<String>,
    ) -> Self {
        Self::new(name, source, TriggerBuilder::Event(event.into()))
    }

    pub fn always(name: impl Into<String>, source: impl Into<String>) -> Self {
        Self::new(name, source, TriggerBuilder::Always)
    }

    pub fn after(name: impl Into<String>, source: impl Into<String>, delay: Duration) -> Self {
        Self::new(name, source, TriggerBuilder::After(delay))
    }

    pub fn target(mut self, target: impl Into<String>) -> Self {
        self.target = Some(target.into());
        self
    }

    pub fn priority(mut self, priority: i32) -> Self {
        self.priority = priority;
        self
    }

    pub fn guard(mut self, guard: GuardFn, args: u64) -> Self {
        self.guard = Some((guard, args));
        self
    }

    pub fn action(mut self, action: RegisteredAction) -> Self {
        self.actions.push(action);
        self
    }
}

/// A shared ability declaration for [`ActorBuilder`].
#[derive(Clone, Debug)]
pub struct AbilityBuilder {
    name: String,
    spec: AbilitySpec,
    requires: Vec<String>,
    blocks: Vec<String>,
    modifiers: MovementModifiers,
}

impl AbilityBuilder {
    pub fn new(name: impl Into<String>, spec: AbilitySpec) -> Self {
        Self {
            name: name.into(),
            spec,
            requires: Vec::new(),
            blocks: Vec::new(),
            modifiers: MovementModifiers::default(),
        }
    }

    pub fn requires<I, S>(mut self, capabilities: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.requires
            .extend(capabilities.into_iter().map(Into::into));
        self
    }

    pub fn blocks<I, S>(mut self, capabilities: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.blocks.extend(capabilities.into_iter().map(Into::into));
        self
    }

    pub fn modifiers(mut self, modifiers: MovementModifiers) -> Self {
        self.modifiers = modifiers;
        self
    }
}

/// An initial permission source for [`ActorBuilder`].
#[derive(Clone, Debug)]
pub struct ArchetypeBuilder {
    name: String,
    grant_capabilities: Vec<String>,
    block_capabilities: Vec<String>,
    grant_states: Vec<String>,
    block_states: Vec<String>,
    modifiers: MovementModifiers,
}

impl ArchetypeBuilder {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            grant_capabilities: Vec::new(),
            block_capabilities: Vec::new(),
            grant_states: Vec::new(),
            block_states: Vec::new(),
            modifiers: MovementModifiers::default(),
        }
    }

    pub fn grant_capabilities<I, S>(mut self, capabilities: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.grant_capabilities
            .extend(capabilities.into_iter().map(Into::into));
        self
    }

    pub fn block_capabilities<I, S>(mut self, capabilities: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.block_capabilities
            .extend(capabilities.into_iter().map(Into::into));
        self
    }

    pub fn grant_states<I, S>(mut self, states: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.grant_states.extend(states.into_iter().map(Into::into));
        self
    }

    pub fn block_states<I, S>(mut self, states: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.block_states.extend(states.into_iter().map(Into::into));
        self
    }

    pub fn modifiers(mut self, modifiers: MovementModifiers) -> Self {
        self.modifiers = modifiers;
        self
    }
}

fn resolve_list<T: Copy>(
    map: &BTreeMap<String, T>,
    names: &[String],
    section: BuildSection,
    item: &str,
    kind: &str,
) -> Result<Vec<T>, BuildError> {
    names
        .iter()
        .map(|name| lookup(map, name, section, item, kind))
        .collect()
}

fn lookup<T: Copy>(
    map: &BTreeMap<String, T>,
    name: &str,
    section: BuildSection,
    item: &str,
    kind: &str,
) -> Result<T, BuildError> {
    map.get(name)
        .copied()
        .ok_or_else(|| BuildError::new(section, item, format!("unknown {kind} {name:?}")))
}
