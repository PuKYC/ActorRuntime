//! Validated, typed lowering shared by Rust definitions and the asset loader.

use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, OnceLock},
    time::Duration,
};

use bevy::prelude::Resource;
use fixedbitset::FixedBitSet;
use plusthree::{
    Envelope, Machine, Snapshot, StateBuilder, TransitionBuilder,
    ir::{StateId, StateSet},
};
use thiserror::Error;

use crate::abilities::{AbilityDef, AbilityRegistry};
use crate::adapter::{self, ActorContext, Kernel, KernelEvent, KernelEventKind};
use crate::permissions::{PermissionScratch, PermissionView, StateContribution};
use crate::{
    AbilityId, AbilitySpec, ActionIntent, ActorEvent, ArchetypeId, CapabilityId, EventId, GuardFn,
    MovementModifiers, PermissionSource, RegisteredAction, SourceToken, StateKey,
};

#[derive(Debug, Error)]
#[error("{item}: {reason}")]
pub struct BuildError {
    pub(crate) section: BuildSection,
    pub(crate) item: String,
    pub(crate) reason: String,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum BuildSection {
    Machine,
    State,
    Transition,
    Capability,
    Ability,
    Event,
    Archetype,
    #[cfg(feature = "effects")]
    Effect,
    #[cfg(feature = "ability-gameplay")]
    GameplayAbility,
}

impl BuildError {
    pub(crate) fn new(
        section: BuildSection,
        item: impl Into<String>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            section,
            item: item.into(),
            reason: reason.into(),
        }
    }
}

pub(crate) struct Definition {
    pub(crate) machine_id: String,
    pub(crate) capabilities: Vec<String>,
    pub(crate) abilities: Vec<(String, AbilityDef)>,
    pub(crate) events: Vec<String>,
    pub(crate) states: Vec<StateDef>,
    pub(crate) transitions: Vec<TransitionDef>,
    pub(crate) archetypes: Vec<(String, PermissionSource)>,
    #[cfg(feature = "attributes")]
    pub(crate) attributes: crate::attributes::AttributeRegistry,
    #[cfg(feature = "tags")]
    pub(crate) tags: crate::tags::TagRegistry,
    #[cfg(feature = "effects")]
    pub(crate) effects: crate::effects::EffectRegistry,
    #[cfg(feature = "ability-gameplay")]
    pub(crate) gameplay_abilities: Vec<crate::ability_gameplay::GameplayAbilityBuilder>,
}

pub(crate) struct StateDef {
    pub(crate) name: String,
    pub(crate) parent: Option<StateKey>,
    pub(crate) kind: StateKind,
    pub(crate) requires: Vec<CapabilityId>,
    pub(crate) blocks: Vec<CapabilityId>,
    pub(crate) modifiers: MovementModifiers,
    pub(crate) entry: Vec<RegisteredAction>,
    pub(crate) exit: Vec<RegisteredAction>,
    pub(crate) fallback: Option<StateKey>,
    pub(crate) executes_ability: bool,
}

#[derive(Clone, Copy)]
pub(crate) enum StateKind {
    Atomic,
    Compound { initial: StateKey },
    Parallel,
}

pub(crate) struct TransitionDef {
    pub(crate) name: String,
    pub(crate) source: StateKey,
    pub(crate) target: Option<StateKey>,
    pub(crate) trigger: Trigger,
    pub(crate) priority: i32,
    pub(crate) guard: Option<(GuardFn, u64)>,
    pub(crate) actions: Vec<RegisteredAction>,
}

#[derive(Clone, Copy)]
pub(crate) enum Trigger {
    Event(EventMatch),
    Always,
    After(Duration),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum EventMatch {
    Builtin(KernelEventKind),
    Custom(EventId),
}

impl EventMatch {
    pub(crate) fn named(id: EventId, name: &str) -> Option<Self> {
        use KernelEventKind as K;
        Some(Self::Builtin(match name {
            "move" => K::Move,
            "stop" => K::Stop,
            "fly" => K::Fly,
            "land" => K::Land,
            "swim" => K::Swim,
            "water.exit" => K::LeaveWater,
            "ability.request" => K::RequestAbility,
            "ability.phase" => K::AbilityPhase,
            "ability.finish" => K::AbilityFinish,
            "actor.die" => K::Die,
            "actor.revive" => K::Revive,
            "attack" | "attack.heavy" | "action.finished" | "capabilities.changed" => {
                return None;
            }
            _ => return Some(Self::Custom(id)),
        }))
    }

    fn kind(self) -> KernelEventKind {
        match self {
            Self::Builtin(kind) => kind,
            Self::Custom(_) => KernelEventKind::Custom,
        }
    }

    fn matches(self, args: &plusthree::Args<'_, Kernel>, abilities: &AbilityRegistry) -> bool {
        match self {
            Self::Custom(expected) => {
                matches!(args.event, Envelope::Event(KernelEvent::Custom { id, .. }) if *id == expected)
            }
            Self::Builtin(KernelEventKind::RequestAbility) => {
                let Envelope::Event(KernelEvent::RequestAbility(id)) = args.event else {
                    return false;
                };
                let permissions = &args.context.permissions;
                if !abilities.requirements_satisfied(*id, permissions) {
                    return false;
                }
                match args.context.intents.action {
                    None => true,
                    Some(action) => {
                        action.ability == *id && abilities.repeat_allowed(*id, action.phase)
                    }
                }
            }
            Self::Builtin(KernelEventKind::AbilityPhase) => {
                let Envelope::Event(KernelEvent::AbilityPhase { instance, .. }) = args.event else {
                    return false;
                };
                args.context
                    .intents
                    .action
                    .is_some_and(|action| action.instance == *instance)
            }
            Self::Builtin(KernelEventKind::AbilityFinish) => {
                let Envelope::Event(KernelEvent::AbilityFinish(instance)) = args.event else {
                    return false;
                };
                args.context
                    .intents
                    .action
                    .is_some_and(|action| action.instance == *instance)
            }
            Self::Builtin(_) => true, // other builtins are already indexed by kind
        }
    }
}

#[derive(Default)]
struct Requirements {
    states: Vec<StateKey>,
    capabilities: Vec<CapabilityId>,
}

impl Requirements {
    fn satisfied(&self, permissions: &PermissionView) -> bool {
        self.states.iter().all(|&id| permissions.allows_state(id))
            && self
                .capabilities
                .iter()
                .all(|&id| permissions.has_capability(id))
    }
}

struct StateMetadata {
    blocks: Vec<CapabilityId>,
    modifiers: MovementModifiers,
    fallback: bool,
    executes_ability: bool,
}

pub(crate) type StateIds = Arc<OnceLock<Vec<StateId>>>;

/// One immutable, compiled statechart for all actors in a World. IDs and
/// archetypes belong to this particular compiled runtime. Removing or replacing
/// the resource permanently faults its existing actors, even if reinserted.
#[derive(Resource)]
#[component(immutable, on_discard = crate::dispatcher::runtime_discarded)]
pub struct ActorRuntime {
    pub(crate) machine: Machine<Kernel>,
    names: BTreeMap<String, StateKey>,
    capability_names: BTreeMap<String, CapabilityId>,
    abilities: Arc<AbilityRegistry>,
    ability_names: BTreeMap<String, AbilityId>,
    event_names: BTreeMap<String, EventId>,
    archetype_names: BTreeMap<String, ArchetypeId>,
    archetypes: Vec<PermissionSource>,
    #[cfg(feature = "attributes")]
    attributes: crate::attributes::AttributeRegistry,
    #[cfg(feature = "tags")]
    tags: crate::tags::TagRegistry,
    #[cfg(feature = "effects")]
    effects: crate::effects::EffectRegistry,
    #[cfg(feature = "ability-gameplay")]
    gameplay: crate::ability_gameplay::GameplayAbilityRegistry,
    pub(crate) state_ids: StateIds,
    keys_by_id: Vec<StateKey>,
    metadata: Vec<StateMetadata>,
    requirements: Arc<Vec<Requirements>>,
    // This mask uses compiled StateIds; defaults uses the original StateKey indices.
    contributing_states: StateSet,
    defaults: StateSet,
    dead_id: StateId,
}

impl ActorRuntime {
    pub(crate) fn valid_event(&self, event: ActorEvent) -> bool {
        match event {
            ActorEvent::RequestAbility(id) => self.ability_spec(id).is_some(),
            ActorEvent::Custom { id, .. } => self.event_names.iter().any(|(name, &key)| {
                key == id && matches!(EventMatch::named(id, name), Some(EventMatch::Custom(_)))
            }),
            _ => true,
        }
    }
    pub fn machine_id(&self) -> &str {
        self.machine.def().id()
    }
    pub fn state_key(&self, name: &str) -> Option<StateKey> {
        self.names.get(name).copied()
    }
    pub fn capability_id(&self, name: &str) -> Option<CapabilityId> {
        self.capability_names.get(name).copied()
    }
    pub fn ability_id(&self, name: &str) -> Option<AbilityId> {
        self.ability_names.get(name).copied()
    }
    pub fn ability_spec(&self, id: AbilityId) -> Option<&AbilitySpec> {
        self.abilities.get(id).map(|def| &def.spec)
    }

    /// Required capabilities for `id`, or `None` for an unknown ability.
    pub fn ability_requires(&self, id: AbilityId) -> Option<&[CapabilityId]> {
        self.abilities.get(id).map(|def| def.requires.as_slice())
    }

    /// Whether `id`'s repeat policy admits a repeat transition in any phase.
    /// Returns `false` for unknown abilities.
    pub fn ability_repeat_allowed(&self, id: AbilityId) -> bool {
        self.abilities.supports_repeat(id)
    }

    /// Whether starting or repeating `id` requires a gameplay activation grant.
    #[cfg(feature = "ability-gameplay")]
    pub(crate) fn ability_requires_gameplay_activation(&self, id: AbilityId) -> bool {
        self.gameplay.contains(id)
    }

    /// Resolve an ability name once at an API boundary into a public request.
    pub fn request_ability(&self, name: &str) -> Option<ActorEvent> {
        self.ability_id(name).map(ActorEvent::RequestAbility)
    }

    pub fn state_count(&self) -> usize {
        self.names.len()
    }

    pub fn ability_count(&self) -> usize {
        self.abilities.len()
    }

    pub fn event_id(&self, name: &str) -> Option<EventId> {
        self.event_names.get(name).copied()
    }
    pub fn archetype_id(&self, name: &str) -> Option<ArchetypeId> {
        self.archetype_names.get(name).copied()
    }

    #[cfg(feature = "attributes")]
    pub fn attribute_registry(&self) -> &crate::attributes::AttributeRegistry {
        &self.attributes
    }

    #[cfg(feature = "attributes")]
    pub fn attribute_id(&self, name: &str) -> Option<crate::attributes::AttributeId> {
        self.attributes.id(name)
    }

    #[cfg(feature = "tags")]
    pub fn tag_registry(&self) -> &crate::tags::TagRegistry {
        &self.tags
    }

    #[cfg(feature = "tags")]
    pub fn tag_id(&self, name: &str) -> Option<crate::tags::TagId> {
        self.tags.id(name)
    }

    #[cfg(feature = "effects")]
    pub fn effect_registry(&self) -> &crate::effects::EffectRegistry {
        &self.effects
    }

    #[cfg(feature = "effects")]
    pub fn effect_id(&self, name: &str) -> Option<crate::effects::EffectId> {
        self.effects.id(name)
    }

    /// Resolve a custom event once at an API boundary; builtins use their own
    /// ActorEvent variant instead of a Custom payload.
    pub fn custom_event(&self, name: &str, payload: u64) -> Option<ActorEvent> {
        let id = self.event_id(name)?;
        matches!(EventMatch::named(id, name), Some(EventMatch::Custom(_)))
            .then_some(ActorEvent::Custom { id, payload })
    }

    #[cfg(feature = "ability-gameplay")]
    pub fn gameplay_ability_registry(&self) -> &crate::ability_gameplay::GameplayAbilityRegistry {
        &self.gameplay
    }

    #[cfg(feature = "ability-gameplay")]
    pub fn gameplay_ability(
        &self,
        id: AbilityId,
    ) -> Option<&crate::ability_gameplay::GameplayAbilityDefinition> {
        self.gameplay.get(id)
    }

    pub(crate) fn base(&self, id: ArchetypeId) -> Option<&PermissionSource> {
        self.archetypes.get(id.index())
    }
    pub(crate) fn state_id(&self, key: StateKey) -> Option<StateId> {
        self.state_ids.get()?.get(key.index()).copied()
    }
    pub(crate) fn dead(&self, snapshot: &Snapshot<Kernel>) -> bool {
        snapshot.config().contains(self.dead_id)
    }

    pub(crate) fn needs_fallback(&self, snapshot: &Snapshot<Kernel>) -> bool {
        let permissions = &snapshot.context().permissions;
        let action = snapshot.context().intents.action;
        snapshot.config().iter().any(|id| {
            let index = self.keys_by_id[id.index()].index();
            self.metadata[index].fallback
                && !self.state_requirements_satisfied(index, permissions, action)
        })
    }

    fn state_requirements_satisfied(
        &self,
        index: usize,
        permissions: &PermissionView,
        action: Option<ActionIntent>,
    ) -> bool {
        self.requirements[index].satisfied(permissions)
            && (!self.metadata[index].executes_ability
                || action.is_some_and(|action| {
                    self.abilities
                        .requirements_satisfied(action.ability, permissions)
                }))
    }

    pub(crate) fn contributions_changed(&self, before: &StateSet, after: &StateSet) -> bool {
        // Compare contributor membership, not just leaf/intent changes. A
        // retained parent still contributes exactly once in document order.
        !before
            .intersection(&self.contributing_states)
            .eq(after.intersection(&self.contributing_states))
    }

    pub(crate) fn derive_permissions<'scratch>(
        &self,
        base: &PermissionSource,
        sources: &BTreeMap<SourceToken, PermissionSource>,
        config: Option<&StateSet>,
        action: Option<ActionIntent>,
        scratch: &'scratch mut PermissionScratch,
    ) -> (&'scratch PermissionView, MovementModifiers) {
        let state_contributions = config
            .into_iter()
            .flat_map(|config| config.intersection(&self.contributing_states))
            .map(|id| {
                let state = &self.metadata[self.keys_by_id[id.index()].index()];
                StateContribution {
                    blocks: &state.blocks,
                    modifiers: state.modifiers,
                }
            });
        let ability = action
            .and_then(|action| self.abilities.get(action.ability))
            .filter(|def| def.contributes())
            .map(|def| StateContribution {
                blocks: &def.blocks,
                modifiers: def.modifiers,
            });
        let active = state_contributions.chain(ability);
        scratch.derive(&self.defaults, base, sources, active)
    }

    pub(crate) fn validate_source(&self, source: &PermissionSource) -> Result<(), &'static str> {
        source.validate(self.names.len(), self.capability_names.len())
    }

    #[cfg(feature = "effects")]
    pub(crate) fn validate_permission_lists(
        &self,
        grant_states: &[StateKey],
        block_states: &[StateKey],
        grant_capabilities: &[CapabilityId],
        block_capabilities: &[CapabilityId],
        modifiers: MovementModifiers,
    ) -> Result<(), &'static str> {
        crate::permissions::validate_permission_lists(
            self.names.len(),
            self.capability_names.len(),
            grant_states,
            block_states,
            grant_capabilities,
            block_capabilities,
            modifiers,
        )
    }
}

const MAX_HIERARCHY_DEPTH: usize = 64;
const MAX_MICROSTEPS: u32 = 128;

/// Validate that every declared event name can be classified by the shared
/// compiler (public builtin, internal builtin, or custom), rejecting legacy
/// names reserved by the dispatcher. JSON and Rust Builder both call this
/// before resolving transition references.
pub(crate) fn validate_event_names(names: &[String]) -> Result<(), BuildError> {
    for name in names {
        if EventMatch::named(EventId(0), name).is_none() {
            return Err(BuildError::new(
                BuildSection::Event,
                name,
                format!("event {name:?} is reserved for the dispatcher"),
            ));
        }
    }
    Ok(())
}

pub(crate) fn index_event_names(names: &[String]) -> Result<BTreeMap<String, EventId>, BuildError> {
    validate_event_names(names)?;
    index_names(
        names.iter().map(String::as_str),
        EventId,
        BuildSection::Event,
    )
}

pub(crate) fn index_names<'a, I: Copy>(
    names: impl IntoIterator<Item = &'a str>,
    id: impl Fn(u32) -> I,
    section: BuildSection,
) -> Result<BTreeMap<String, I>, BuildError> {
    let mut map = BTreeMap::new();
    for (index, name) in names.into_iter().enumerate() {
        if name.is_empty() || name.trim() != name {
            return Err(BuildError::new(
                section,
                name,
                "ID must not be empty or have surrounding whitespace",
            ));
        }
        let index =
            u32::try_from(index).map_err(|_| BuildError::new(section, name, "too many IDs"))?;
        if map.insert(name.to_owned(), id(index)).is_some() {
            return Err(BuildError::new(
                section,
                name,
                "duplicate ID in the same namespace",
            ));
        }
    }
    Ok(map)
}

struct Topology {
    root: StateKey,
    alive: StateKey,
    dead: StateKey,
    children: Vec<Vec<StateKey>>,
    paths: Vec<Vec<StateKey>>,
    regions: Vec<Vec<(StateKey, StateKey)>>,
    defaults: FixedBitSet,
    requirements: Arc<Vec<Requirements>>,
}

fn topology(def: &Definition, states: &BTreeMap<String, StateKey>) -> Result<Topology, BuildError> {
    let fail = |i: usize, why: &str| BuildError::new(BuildSection::State, &def.states[i].name, why);
    let Some(&root) = states.get(&def.machine_id) else {
        return Err(BuildError::new(
            BuildSection::Machine,
            &def.machine_id,
            "machine_id must name the unique root state",
        ));
    };
    let (&alive, &dead) = states
        .get(&format!("{}.alive", def.machine_id))
        .zip(states.get(&format!("{}.dead", def.machine_id)))
        .ok_or_else(|| {
            BuildError::new(
                BuildSection::Machine,
                &def.machine_id,
                "root requires .alive and .dead states",
            )
        })?;
    let len = def.states.len();
    let mut children = vec![Vec::new(); len];
    for (i, state) in def.states.iter().enumerate() {
        match state.parent {
            Some(parent) if parent.index() < len => {
                children[parent.index()].push(StateKey(i as u32))
            }
            Some(_) => return Err(fail(i, "unknown parent state")),
            None if i == root.index() => {}
            None => return Err(fail(i, "only the machine root may omit parent")),
        }
    }
    if def.states[root.index()].parent.is_some() {
        return Err(fail(root.index(), "the root cannot have a parent"));
    }
    if !matches!(def.states[root.index()].kind, StateKind::Compound { initial } if initial == alive)
        || children[root.index()].len() != 2
        || def.states[alive.index()].parent != Some(root)
        || def.states[dead.index()].parent != Some(root)
        || !matches!(def.states[alive.index()].kind, StateKind::Parallel)
        || !matches!(def.states[dead.index()].kind, StateKind::Atomic)
    {
        return Err(fail(
            root.index(),
            "root must default to its parallel .alive child, with an atomic .dead sibling",
        ));
    }
    let mut paths = Vec::with_capacity(len);
    let mut regions = Vec::with_capacity(len);
    let mut defaults = FixedBitSet::with_capacity(len);
    // Only the root and implicit entries bypass state grants. Entering an
    // optional container, with or without an explicit descendant target,
    // still requires permission for the container itself.
    defaults.insert(root.index());
    defaults.insert(dead.index());
    for (i, state) in def.states.iter().enumerate() {
        let child = &children[i];
        match state.kind {
            StateKind::Atomic if !child.is_empty() => {
                return Err(fail(i, "an atomic state cannot have children"));
            }
            StateKind::Atomic => {}
            StateKind::Compound { initial } => {
                if !child.contains(&initial) {
                    return Err(fail(i, "initial must name a direct child"));
                }
                defaults.insert(initial.index());
            }
            StateKind::Parallel => {
                if child.is_empty() {
                    return Err(fail(i, "a parallel state must have at least one region"));
                }
                for id in child {
                    defaults.insert(id.index());
                }
            }
        }
        let mut path = vec![StateKey(i as u32)];
        while let Some(parent) = def.states[path.last().expect("nonempty path").index()].parent {
            if path.contains(&parent) {
                return Err(fail(i, "parent cycle"));
            }
            if path.len() == MAX_HIERARCHY_DEPTH {
                return Err(fail(i, "hierarchy exceeds 64 levels"));
            }
            path.push(parent);
        }
        if path.last() != Some(&root) {
            return Err(fail(i, "unreachable state"));
        }
        path.reverse();
        regions.push(
            path.windows(2)
                .filter_map(|p| {
                    matches!(def.states[p[0].index()].kind, StateKind::Parallel)
                        .then_some((p[0], p[1]))
                })
                .collect::<Vec<_>>(),
        );
        paths.push(path);
    }
    let mut requirements = Vec::with_capacity(len);
    for (i, state) in def.states.iter().enumerate() {
        if state
            .requires
            .iter()
            .chain(&state.blocks)
            .any(|id| id.index() >= def.capabilities.len())
        {
            return Err(fail(i, "unknown capability"));
        }
        if !state.modifiers.valid() {
            return Err(fail(
                i,
                "invalid movement speed multiplier; expected finite 0..=8",
            ));
        }
        if defaults.contains(i)
            && (!state.requires.is_empty() || state.fallback.is_some() || state.executes_ability)
        {
            return Err(fail(
                i,
                "structural/default states must be unconditionally enterable",
            ));
        }
        if state.executes_ability
            && (!matches!(state.kind, StateKind::Atomic) || state.fallback.is_none())
        {
            return Err(fail(
                i,
                "an ExecutingAbility state must be atomic and have a fallback target",
            ));
        }
        if (i == root.index() || i == dead.index())
            && (!state.blocks.is_empty() || state.modifiers != MovementModifiers::default())
        {
            return Err(fail(
                i,
                "root and Dead cannot contribute movement modifiers or capability blocks",
            ));
        }
        let mut caps: Vec<_> = paths[i]
            .iter()
            .flat_map(|id| def.states[id.index()].requires.iter().copied())
            .collect();
        caps.sort_unstable();
        caps.dedup();
        if state.blocks.iter().any(|id| caps.contains(id)) {
            return Err(fail(
                i,
                "state blocks one of its own or its ancestors' required capabilities",
            ));
        }
        if let Some(target) = state.fallback {
            let always_open = paths
                .get(target.index())
                .is_some_and(|path| path.iter().all(|id| defaults.contains(id.index())));
            if target == StateKey(i as u32)
                || !always_open
                || regions[i] != regions[target.index()]
                || target == root
                || target == alive
                || target == dead
            {
                return Err(fail(
                    i,
                    "fallback must target a distinct, unconditional state in the same region",
                ));
            }
        }
        requirements.push(Requirements {
            states: paths[i]
                .iter()
                .copied()
                .filter(|id| !defaults.contains(id.index()))
                .collect(),
            capabilities: caps,
        });
    }
    Ok(Topology {
        root,
        alive,
        dead,
        children,
        paths,
        regions,
        defaults,
        requirements: Arc::new(requirements),
    })
}

fn transitions(def: &Definition, topo: &Topology) -> Result<Vec<Vec<usize>>, BuildError> {
    index_names(
        def.transitions.iter().map(|t| t.name.as_str()),
        |n| n,
        BuildSection::Transition,
    )?;
    let len = def.states.len();
    let mut by_state = vec![Vec::new(); len];
    let mut lifecycle = (false, false);
    for (i, t) in def.transitions.iter().enumerate() {
        let fail = |why| BuildError::new(BuildSection::Transition, &t.name, why);
        if t.source.index() >= len || t.target.is_some_and(|id| id.index() >= len) {
            return Err(fail("unknown source or target state"));
        }
        if let Trigger::Event(EventMatch::Builtin(
            kind @ (KernelEventKind::Die | KernelEventKind::Revive),
        )) = t.trigger
        {
            let (source, target, found) = if kind == KernelEventKind::Die {
                (topo.alive, topo.dead, &mut lifecycle.0)
            } else {
                (topo.dead, topo.alive, &mut lifecycle.1)
            };
            if *found || t.source != source || t.target != Some(target) || t.guard.is_some() {
                return Err(fail(
                    "lifecycle events must have one unconditional Alive → Dead or Dead → Alive transition",
                ));
            }
            *found = true;
        } else {
            if t.source == topo.root || t.source == topo.dead {
                return Err(fail(
                    "ordinary transitions cannot originate at the root or Dead",
                ));
            }
            if let Some(target) = t.target {
                if target == topo.root
                    || target == topo.alive
                    || target == topo.dead
                    || topo.regions[t.source.index()] != topo.regions[target.index()]
                {
                    return Err(fail(
                        "ordinary transitions cannot cross parallel regions or target lifecycle nodes",
                    ));
                }
            } else if matches!(t.trigger, Trigger::Always) {
                return Err(fail("an eventless transition requires a target"));
            }
        }
        by_state[t.source.index()].push(i);
    }
    if lifecycle != (true, true) {
        return Err(BuildError::new(
            BuildSection::Machine,
            &def.machine_id,
            "missing actor.die or actor.revive transition",
        ));
    }
    for group in &mut by_state {
        group.sort_by_key(|&i| std::cmp::Reverse(def.transitions[i].priority));
    }
    check_eventless_cycles(def, topo, &by_state)?;
    Ok(by_state)
}

fn check_eventless_cycles(
    def: &Definition,
    topo: &Topology,
    by_state: &[Vec<usize>],
) -> Result<(), BuildError> {
    let mut links = vec![Vec::new(); def.states.len()];
    let mut incoming = vec![0usize; links.len()];
    let has_always = |state: StateKey| {
        by_state[state.index()]
            .iter()
            .any(|&i| matches!(def.transitions[i].trigger, Trigger::Always))
    };
    for t in def
        .transitions
        .iter()
        .filter(|t| matches!(t.trigger, Trigger::Always))
    {
        let target = t.target.expect("validated eventless target");
        let mut entered = topo.paths[target.index()].clone();
        defaults_below(def, topo, target, &mut entered);
        let out = &mut links[t.source.index()];
        for state in entered.into_iter().filter(|&key| has_always(key)) {
            if !out.contains(&state) {
                out.push(state);
                incoming[state.index()] += 1;
            }
        }
    }
    let mut ready: VecDeque<_> = (0..links.len()).filter(|&i| incoming[i] == 0).collect();
    while let Some(i) = ready.pop_front() {
        for state in &links[i] {
            incoming[state.index()] -= 1;
            if incoming[state.index()] == 0 {
                ready.push_back(state.index());
            }
        }
    }
    if let Some(i) = incoming.iter().position(|&n| n != 0) {
        let transition = by_state[i]
            .iter()
            .find(|&&k| matches!(def.transitions[k].trigger, Trigger::Always))
            .expect("eventless cycle candidate");
        return Err(BuildError::new(
            BuildSection::Transition,
            &def.transitions[*transition].name,
            "possible eventless transition cycle (including default entries)",
        ));
    }
    Ok(())
}

fn defaults_below(def: &Definition, topo: &Topology, key: StateKey, out: &mut Vec<StateKey>) {
    match def.states[key.index()].kind {
        StateKind::Atomic => {}
        StateKind::Compound { initial } => {
            out.push(initial);
            defaults_below(def, topo, initial, out);
        }
        StateKind::Parallel => {
            for &child in &topo.children[key.index()] {
                out.push(child);
                defaults_below(def, topo, child, out);
            }
        }
    }
}

fn local_key(key: StateKey) -> String {
    format!("s{}", key.index())
}
fn target_ref(def: &Definition, key: StateKey) -> String {
    format!("#{}", def.states[key.index()].name)
}
fn bound_ids(ids: &StateIds) -> &[StateId] {
    ids.get()
        .expect("state IDs bound before publishing the Machine")
}

struct Lowering<'a> {
    def: &'a Definition,
    topo: &'a Topology,
    transitions: &'a [Vec<usize>],
    ids: &'a StateIds,
    abilities: Arc<AbilityRegistry>,
}

impl Lowering<'_> {
    fn state(&self, key: StateKey, mut builder: StateBuilder<Kernel>) -> StateBuilder<Kernel> {
        let state = &self.def.states[key.index()];
        builder = builder.id(&state.name);
        match state.kind {
            StateKind::Atomic => {}
            StateKind::Compound { initial } => builder = builder.initial(local_key(initial)),
            StateKind::Parallel => builder = builder.parallel(),
        }
        if !state.entry.is_empty() || state.executes_ability {
            let mut actions = state.entry.clone();
            if state.executes_ability {
                actions.insert(0, adapter::begin_ability);
            }
            let ids = self.ids.clone();
            let abilities = self.abilities.clone();
            builder = builder.entry(move |a, enq| {
                adapter::run_actions(a, enq, key, bound_ids(&ids), &abilities, &actions)
            });
        }
        if !state.exit.is_empty() || state.executes_ability {
            let mut actions = state.exit.clone();
            if state.executes_ability {
                actions.push(adapter::end_ability);
            }
            let ids = self.ids.clone();
            let abilities = self.abilities.clone();
            builder = builder.exit(move |a, enq| {
                adapter::run_actions(a, enq, key, bound_ids(&ids), &abilities, &actions)
            });
        }
        if key == self.topo.root {
            builder = builder
                .on_with(KernelEventKind::Patch, |t| {
                    t.action(adapter::patch_permissions)
                })
                .on_with(KernelEventKind::ClearTimers, |t| {
                    t.action(adapter::clear_timers)
                });
        }
        if let Some(target) = state.fallback {
            let requirements = self.topo.requirements.clone();
            let abilities = self.abilities.clone();
            let executes_ability = state.executes_ability;
            builder = builder.on_with(KernelEventKind::Fallback, |t| {
                t.to(target_ref(self.def, target)).guard(move |a| {
                    let permissions = &a.context.permissions;
                    let action = a.context.intents.action;
                    let source_ok = requirements[key.index()].satisfied(permissions)
                        && (!executes_ability
                            || action.is_some_and(|action| {
                                abilities.requirements_satisfied(action.ability, permissions)
                            }));
                    !source_ok && requirements[target.index()].satisfied(permissions)
                })
            });
        }
        for &i in &self.transitions[key.index()] {
            let transition = &self.def.transitions[i];
            match transition.trigger {
                Trigger::Event(event) => {
                    builder = builder.on_with(event.kind(), |t| self.transition(t, transition))
                }
                Trigger::Always => {
                    builder = builder.always_with(|t| self.transition(t, transition))
                }
                Trigger::After(delay) => {
                    builder = builder.after_with(delay, |t| self.transition(t, transition))
                }
            }
        }
        for &child in &self.topo.children[key.index()] {
            builder = builder.state(local_key(child), |b| self.state(child, b));
        }
        builder
    }

    fn transition(
        &self,
        mut builder: TransitionBuilder<Kernel>,
        def: &TransitionDef,
    ) -> TransitionBuilder<Kernel> {
        if let Some(target) = def.target {
            builder = builder.to(target_ref(self.def, target));
        }
        let ids = self.ids.clone();
        let requirements = self.topo.requirements.clone();
        let abilities = self.abilities.clone();
        let source = def.source;
        let target = def.target;
        let guard = def.guard;
        let trigger = def.trigger;
        builder = builder.guard(move |a| {
            if let Trigger::Event(event) = trigger
                && !event.matches(a, &abilities)
            {
                return false;
            }
            target.is_none_or(|key| requirements[key.index()].satisfied(&a.context.permissions))
                && guard.is_none_or(|(guard, data)| {
                    guard(
                        &adapter::action_args(a, source, bound_ids(&ids), &abilities),
                        data,
                    )
                })
        });
        let mut actions = def.actions.clone();
        if let Trigger::Event(EventMatch::Builtin(
            KernelEventKind::RequestAbility
            | KernelEventKind::AbilityPhase
            | KernelEventKind::AbilityFinish,
        )) = trigger
        {
            actions.insert(0, adapter::ability_transition);
        }
        if !actions.is_empty() {
            let ids = self.ids.clone();
            let abilities = self.abilities.clone();
            builder = builder.action(move |a, enq| {
                adapter::run_actions(a, enq, source, bound_ids(&ids), &abilities, &actions)
            });
        }
        builder
    }
}

pub(crate) fn compile(def: Definition) -> Result<ActorRuntime, BuildError> {
    #[cfg(feature = "ability-gameplay")]
    let mut def = def;
    let names = index_names(
        def.states.iter().map(|s| s.name.as_str()),
        StateKey,
        BuildSection::State,
    )?;
    let capability_names = index_names(
        def.capabilities.iter().map(String::as_str),
        CapabilityId,
        BuildSection::Capability,
    )?;
    let ability_names = index_names(
        def.abilities.iter().map(|(name, _)| name.as_str()),
        AbilityId,
        BuildSection::Ability,
    )?;
    for (name, ability) in &def.abilities {
        let invalid = |reason: &str| BuildError::new(BuildSection::Ability, name, reason);
        if ability
            .requires
            .iter()
            .chain(&ability.blocks)
            .any(|id| id.index() >= def.capabilities.len())
        {
            return Err(invalid("unknown capability"));
        }
        if !ability.modifiers.valid() {
            return Err(invalid(
                "invalid movement speed multiplier; expected finite 0..=8",
            ));
        }
        if ability
            .blocks
            .iter()
            .any(|id| ability.requires.contains(id))
        {
            return Err(invalid(
                "ability blocks one of its own required capabilities",
            ));
        }
    }
    let abilities = Arc::new(AbilityRegistry::new(
        def.abilities.iter().map(|(_, def)| def.clone()).collect(),
    ));
    let event_names = index_event_names(&def.events)?;
    let archetype_names = index_names(
        def.archetypes.iter().map(|(name, _)| name.as_str()),
        ArchetypeId,
        BuildSection::Archetype,
    )?;
    for (name, source) in &def.archetypes {
        source
            .validate(names.len(), capability_names.len())
            .map_err(|reason| BuildError::new(BuildSection::Archetype, name, reason))?;
    }
    #[cfg(feature = "ability-gameplay")]
    let gameplay = {
        let mut prepared = crate::ability_gameplay::prepare_gameplay_registry(
            std::mem::take(&mut def.gameplay_abilities),
            &ability_names,
            abilities.len(),
            &abilities,
            &def.attributes,
            &def.tags,
            &def.effects,
        )
        .map_err(|error| {
            BuildError::new(
                BuildSection::GameplayAbility,
                error.ability(),
                error.message(),
            )
        })?;
        def.effects = crate::ability_gameplay::PreparedGameplayRegistry::extend_effect_registry(
            prepared.cooldown_effects(),
            &def.effects,
        )
        .map_err(|error| {
            BuildError::new(BuildSection::Effect, "cooldown effect", error.to_string())
        })?;
        prepared.bind_effect_ids(&def.effects);
        prepared.finish()
    };
    #[cfg(feature = "effects")]
    for effect in def.effects.definitions() {
        if let Some(permissions) = &effect.permissions {
            permissions
                .to_source()
                .validate(names.len(), capability_names.len())
                .map_err(|reason| {
                    BuildError::new(
                        BuildSection::Effect,
                        def.effects.name(effect.id).unwrap_or("effect"),
                        reason,
                    )
                })?;
        }
    }
    let topo = topology(&def, &names)?;
    let grouped = transitions(&def, &topo)?;
    let state_ids = Arc::new(OnceLock::new());
    let lowering = Lowering {
        def: &def,
        topo: &topo,
        transitions: &grouped,
        ids: &state_ids,
        abilities: abilities.clone(),
    };
    let root =
        Machine::<Kernel>::builder_with(&def.machine_id, |view| ActorContext::new(view.clone()));
    let machine = lowering
        .state(topo.root, root)
        .build()
        .map_err(|error| {
            BuildError::new(BuildSection::Machine, &def.machine_id, error.to_string())
        })?
        .with_max_microsteps(MAX_MICROSTEPS);
    let mapping: Vec<_> = def
        .states
        .iter()
        .map(|s| {
            machine.def().state_by_id(&s.name).ok_or_else(|| {
                BuildError::new(BuildSection::State, &s.name, "compiled state ID missing")
            })
        })
        .collect::<Result<_, _>>()?;
    let dead_id = mapping[topo.dead.index()];
    let mut keys_by_id = vec![topo.root; machine.def().state_count()];
    for (i, &id) in mapping.iter().enumerate() {
        keys_by_id[id.index()] = StateKey(i as u32);
    }
    let contributing_states = def
        .states
        .iter()
        .zip(&mapping)
        .filter(|(s, _)| {
            s.executes_ability
                || !s.blocks.is_empty()
                || s.modifiers != MovementModifiers::default()
        })
        .map(|(_, &id)| id)
        .collect();
    let defaults = topo.defaults.ones().map(|i| StateId(i as u32)).collect();
    state_ids.set(mapping).expect("state IDs are bound once");
    Ok(ActorRuntime {
        machine,
        names,
        capability_names,
        abilities,
        ability_names,
        event_names,
        archetype_names,
        state_ids,
        keys_by_id,
        dead_id,
        archetypes: def
            .archetypes
            .into_iter()
            .map(|(_, source)| source)
            .collect(),
        #[cfg(feature = "attributes")]
        attributes: def.attributes,
        #[cfg(feature = "tags")]
        tags: def.tags,
        #[cfg(feature = "effects")]
        effects: def.effects,
        #[cfg(feature = "ability-gameplay")]
        gameplay,
        metadata: def
            .states
            .into_iter()
            .map(|s| StateMetadata {
                blocks: s.blocks,
                modifiers: s.modifiers,
                fallback: s.fallback.is_some(),
                executes_ability: s.executes_ability,
            })
            .collect(),
        contributing_states,
        defaults,
        requirements: topo.requirements,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_names_classify_public_internal_and_custom_events() {
        use KernelEventKind as K;
        for (name, kind) in [
            ("move", K::Move),
            ("stop", K::Stop),
            ("fly", K::Fly),
            ("land", K::Land),
            ("swim", K::Swim),
            ("water.exit", K::LeaveWater),
            ("ability.request", K::RequestAbility),
            ("ability.phase", K::AbilityPhase),
            ("ability.finish", K::AbilityFinish),
            ("actor.die", K::Die),
            ("actor.revive", K::Revive),
        ] {
            assert!(
                matches!(
                    EventMatch::named(EventId(0), name),
                    Some(EventMatch::Builtin(found)) if found == kind
                ),
                "{name} should map to {kind:?}"
            );
        }
        for name in [
            "attack",
            "attack.heavy",
            "action.finished",
            "capabilities.changed",
        ] {
            assert!(EventMatch::named(EventId(0), name).is_none(), "{name}");
        }
        assert!(matches!(
            EventMatch::named(EventId(7), "custom.event"),
            Some(EventMatch::Custom(EventId(7)))
        ));
    }
}
