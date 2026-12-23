//! Cooldown index, read-only queries, and deterministic cooldown controls.

use std::collections::HashMap;

use smallvec::SmallVec;

use bevy::prelude::{Entity, Message, Resource, World};

use crate::{
    AbilityId, ActorEffects, ActorOrder, CooldownKind, EffectCommand, EffectInstanceId,
    EffectRequest, TagId,
};

use super::plugin::{emit_event, next_order};
use super::registry::ResolvedCooldownKey;
use super::state::GameplayAbilityEventKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CooldownRecord {
    pub ability: AbilityId,
    pub key: ResolvedCooldownKey,
    pub kind: CooldownKind,
    pub instance: EffectInstanceId,
    pub expire_tick: Option<u64>,
    pub total_ticks: u64,
}

/// Incrementally maintained per-actor cooldown index. It is updated from
/// EffectReceipt/EffectEvent lifecycle data and cooldown control commands,
/// avoiding a full ActiveEffects scan on every query.
type ActorCooldownRecords = SmallVec<[(ResolvedCooldownKey, CooldownRecord); 2]>;

#[derive(Resource, Default, Debug)]
pub(crate) struct GameplayCooldownIndex {
    records: HashMap<u64, ActorCooldownRecords>,
    by_instance: HashMap<(u64, EffectInstanceId), (u64, ResolvedCooldownKey)>,
}

impl GameplayCooldownIndex {
    pub(crate) fn insert(&mut self, actor: Entity, record: CooldownRecord) {
        let actor_bits = actor.to_bits();
        let records = self.records.entry(actor_bits).or_default();
        let position = records.partition_point(|(key, _)| *key < record.key);
        if let Some((_, previous)) = records.get_mut(position)
            && previous.key == record.key
        {
            let previous = std::mem::replace(previous, record);
            self.by_instance.remove(&(actor_bits, previous.instance));
        } else {
            records.insert(position, (record.key, record));
        }
        self.by_instance
            .insert((actor_bits, record.instance), (actor_bits, record.key));
    }

    pub(crate) fn remove_key(
        &mut self,
        actor: Entity,
        key: ResolvedCooldownKey,
    ) -> Option<CooldownRecord> {
        let actor_bits = actor.to_bits();
        let records = self.records.get_mut(&actor_bits)?;
        let position = records.iter().position(|(existing, _)| *existing == key)?;
        let (_, record) = records.remove(position);
        self.by_instance.remove(&(actor_bits, record.instance));
        if records.is_empty() {
            self.records.remove(&actor_bits);
        }
        Some(record)
    }

    pub(crate) fn remove_instance(
        &mut self,
        target: Entity,
        instance: EffectInstanceId,
    ) -> Option<CooldownRecord> {
        let (actor_bits, key) = self.by_instance.remove(&(target.to_bits(), instance))?;
        let records = self.records.get_mut(&actor_bits)?;
        let position = records.iter().position(|(existing, _)| *existing == key)?;
        let (_, record) = records.remove(position);
        if records.is_empty() {
            self.records.remove(&actor_bits);
        }
        Some(record)
    }

    pub(crate) fn update_expiry(
        &mut self,
        actor: Entity,
        key: ResolvedCooldownKey,
        expire_tick: Option<u64>,
    ) -> Option<CooldownRecord> {
        let records = self.records.get_mut(&actor.to_bits())?;
        let (_, record) = records.iter_mut().find(|(existing, _)| *existing == key)?;
        record.expire_tick = expire_tick;
        Some(*record)
    }

    pub(crate) fn get(&self, actor: Entity, key: ResolvedCooldownKey) -> Option<&CooldownRecord> {
        self.records
            .get(&actor.to_bits())?
            .iter()
            .find(|(existing, _)| *existing == key)
            .map(|(_, record)| record)
    }

    pub(crate) fn actor_records(
        &self,
        actor: Entity,
    ) -> Option<&[(ResolvedCooldownKey, CooldownRecord)]> {
        self.records.get(&actor.to_bits()).map(SmallVec::as_slice)
    }

    pub(crate) fn remove_actor(&mut self, actor: Entity) {
        let actor_bits = actor.to_bits();
        if let Some(records) = self.records.remove(&actor_bits) {
            for (_, record) in records {
                self.by_instance.remove(&(actor_bits, record.instance));
            }
        }
    }
}

fn matching_cooldowns(
    world: &World,
    actor: Entity,
    target: CooldownTarget,
) -> SmallVec<[(ResolvedCooldownKey, CooldownRecord); 2]> {
    let Some(index) = world.get_resource::<GameplayCooldownIndex>() else {
        return SmallVec::new();
    };
    let mut matches = SmallVec::new();
    match target {
        CooldownTarget::Ability(ability) => {
            let key = ResolvedCooldownKey::Ability(ability);
            if let Some(record) = index.get(actor, key) {
                matches.push((key, *record));
            }
        }
        CooldownTarget::Shared(tag) => {
            let key = ResolvedCooldownKey::Shared(tag);
            if let Some(record) = index.get(actor, key) {
                matches.push((key, *record));
            }
        }
        CooldownTarget::Global => {
            let key = ResolvedCooldownKey::Global;
            if let Some(record) = index.get(actor, key) {
                matches.push((key, *record));
            }
        }
        CooldownTarget::Category(tag) => {
            let key = ResolvedCooldownKey::Category(tag);
            if let Some(record) = index.get(actor, key) {
                matches.push((key, *record));
            }
        }
    }
    matches
}

fn emit_cooldown_changed(
    world: &mut World,
    actor: Entity,
    record: &CooldownRecord,
    remaining_ticks: u64,
    order: ActorOrder,
) {
    emit_event(
        world,
        actor,
        record.ability,
        Some(order),
        GameplayAbilityEventKind::CooldownChanged {
            kind: record.kind,
            remaining_ticks,
        },
    );
}

fn remove_cooldown_record(
    world: &mut World,
    actor: Entity,
    key: ResolvedCooldownKey,
    request: &GameplayCooldownRequest,
) {
    let Some(record) = world
        .resource_mut::<GameplayCooldownIndex>()
        .remove_key(actor, key)
    else {
        return;
    };
    let order = next_order(world);
    let _ = world.write_message(EffectRequest {
        target: actor,
        order,
        command: EffectCommand::Remove {
            instance: record.instance,
        },
    });
    emit_cooldown_changed(world, actor, &record, 0, request.order);
}

pub(super) fn apply_cooldown_command(
    world: &mut World,
    request: &GameplayCooldownRequest,
    now: u64,
) {
    let actor = request.actor;
    let actor_exists = world.get_entity(actor).is_ok();
    if !actor_exists {
        return;
    }
    match request.command {
        CooldownCommand::Reset { target } => {
            for (key, _) in matching_cooldowns(world, actor, target) {
                remove_cooldown_record(world, actor, key, request);
            }
        }
        CooldownCommand::SetRemaining { target, ticks } => {
            for (key, record) in matching_cooldowns(world, actor, target) {
                if ticks == 0 {
                    remove_cooldown_record(world, actor, key, request);
                    continue;
                }
                let expire = now.saturating_add(ticks);
                if crate::effects::retime_effect_expiry(world, actor, record.instance, Some(expire))
                {
                    world.resource_mut::<GameplayCooldownIndex>().update_expiry(
                        actor,
                        key,
                        Some(expire),
                    );
                    emit_cooldown_changed(world, actor, &record, ticks, request.order);
                } else {
                    world
                        .resource_mut::<GameplayCooldownIndex>()
                        .remove_key(actor, key);
                }
            }
        }
        CooldownCommand::AdjustRemaining { target, delta } => {
            for (key, record) in matching_cooldowns(world, actor, target) {
                let current = record
                    .expire_tick
                    .map_or(0, |expire| expire.saturating_sub(now))
                    .min(i64::MAX as u64) as i64;
                let next = current.saturating_add(delta).max(0) as u64;
                if next == 0 {
                    remove_cooldown_record(world, actor, key, request);
                    continue;
                }
                let expire = now.saturating_add(next);
                if crate::effects::retime_effect_expiry(world, actor, record.instance, Some(expire))
                {
                    world.resource_mut::<GameplayCooldownIndex>().update_expiry(
                        actor,
                        key,
                        Some(expire),
                    );
                    emit_cooldown_changed(world, actor, &record, next, request.order);
                } else {
                    world
                        .resource_mut::<GameplayCooldownIndex>()
                        .remove_key(actor, key);
                }
            }
        }
    }
}

/// One active (or just expired, reported as zero remaining) cooldown entry.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CooldownInfo {
    pub ability: AbilityId,
    pub key: ResolvedCooldownKey,
    pub kind: CooldownKind,
    pub remaining_ticks: u64,
    pub total_ticks: u64,
    pub completion_ratio: f32,
    pub earliest_usable_tick: u64,
}

/// Aggregate cooldown view for one ability on one actor.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CooldownStatus {
    pub on_cooldown: bool,
    pub independent_remaining: u64,
    pub shared_remaining: u64,
    pub category_remaining: u64,
    pub global_remaining: u64,
    pub total_ticks: u64,
    pub total_remaining: u64,
    pub completion_ratio: f32,
    pub earliest_usable_tick: u64,
}

/// Read-only cooldown query interface over the incremental cooldown index.
#[derive(Clone, Copy)]
pub struct CooldownQuery<'w> {
    world: &'w World,
}

impl<'w> CooldownQuery<'w> {
    pub fn new(world: &'w World) -> Self {
        Self { world }
    }

    fn now(&self) -> u64 {
        self.world
            .get_resource::<ActorEffects>()
            .map_or(0, ActorEffects::tick)
    }

    fn remaining(record: &CooldownRecord, now: u64) -> u64 {
        record
            .expire_tick
            .map_or(0, |expire| expire.saturating_sub(now))
    }

    pub fn remaining_for_key(&self, actor: Entity, key: ResolvedCooldownKey) -> u64 {
        let Some(index) = self.world.get_resource::<GameplayCooldownIndex>() else {
            return 0;
        };
        let now = self.now();
        index
            .get(actor, key)
            .map_or(0, |record| Self::remaining(record, now))
    }

    pub fn independent_remaining(&self, actor: Entity, ability: AbilityId) -> u64 {
        self.remaining_for_key(actor, ResolvedCooldownKey::Ability(ability))
    }

    pub fn shared_remaining(&self, actor: Entity, group: TagId) -> u64 {
        self.remaining_for_key(actor, ResolvedCooldownKey::Shared(group))
    }

    pub fn category_remaining(&self, actor: Entity, category: TagId) -> u64 {
        self.remaining_for_key(actor, ResolvedCooldownKey::Category(category))
    }

    pub fn global_remaining(&self, actor: Entity) -> u64 {
        self.remaining_for_key(actor, ResolvedCooldownKey::Global)
    }

    /// Cooldown entries relevant to `ability` on `actor`, ordered by key.
    pub fn entries(&self, actor: Entity, ability: AbilityId) -> Vec<CooldownInfo> {
        let Some(index) = self.world.get_resource::<GameplayCooldownIndex>() else {
            return Vec::new();
        };
        let Some(records) = index.actor_records(actor) else {
            return Vec::new();
        };
        let now = self.now();
        let runtime = self.world.get_resource::<crate::ActorRuntime>();
        let mut relevant = std::collections::BTreeSet::new();
        relevant.insert(ResolvedCooldownKey::Global);
        if let Some(runtime) = runtime {
            let registry = runtime.gameplay_ability_registry();
            for rule in registry.cooldown_rules(ability) {
                relevant.insert(rule.key);
            }
            // Include an independent record owned by this ability if present.
            relevant.insert(ResolvedCooldownKey::Ability(ability));
        }
        records
            .iter()
            .filter(|(key, _)| relevant.contains(key))
            .map(|(_, record)| {
                let remaining = Self::remaining(record, now);
                let total = record.total_ticks.max(1);
                let completion = if remaining == 0 {
                    1.0
                } else {
                    (1.0 - remaining as f32 / total as f32).clamp(0.0, 1.0)
                };
                CooldownInfo {
                    ability: record.ability,
                    key: record.key,
                    kind: record.kind,
                    remaining_ticks: remaining,
                    total_ticks: record.total_ticks,
                    completion_ratio: completion,
                    earliest_usable_tick: now.saturating_add(remaining),
                }
            })
            .collect()
    }

    pub fn is_on_cooldown(&self, actor: Entity, ability: AbilityId) -> bool {
        self.entries(actor, ability)
            .iter()
            .any(|entry| entry.remaining_ticks > 0)
    }

    pub fn total_remaining(&self, actor: Entity, ability: AbilityId) -> u64 {
        self.entries(actor, ability)
            .iter()
            .map(|entry| entry.remaining_ticks)
            .max()
            .unwrap_or(0)
    }

    pub fn earliest_usable_tick(&self, actor: Entity, ability: AbilityId) -> u64 {
        self.now()
            .saturating_add(self.total_remaining(actor, ability))
    }

    pub fn status(&self, actor: Entity, ability: AbilityId) -> CooldownStatus {
        let now = self.now();
        let entries = self.entries(actor, ability);
        let mut status = CooldownStatus {
            completion_ratio: 1.0,
            earliest_usable_tick: now,
            ..Default::default()
        };
        for entry in entries {
            if entry.remaining_ticks == 0 {
                continue;
            }
            status.on_cooldown = true;
            status.total_remaining = status.total_remaining.max(entry.remaining_ticks);
            status.total_ticks = status.total_ticks.max(entry.total_ticks);
            match entry.kind {
                CooldownKind::Independent => {
                    status.independent_remaining =
                        status.independent_remaining.max(entry.remaining_ticks);
                }
                CooldownKind::Shared(_) => {
                    status.shared_remaining = status.shared_remaining.max(entry.remaining_ticks);
                }
                CooldownKind::Category(_) => {
                    status.category_remaining =
                        status.category_remaining.max(entry.remaining_ticks);
                }
                CooldownKind::Global => {
                    status.global_remaining = status.global_remaining.max(entry.remaining_ticks);
                }
            }
        }
        status.earliest_usable_tick = now.saturating_add(status.total_remaining);
        status.completion_ratio = if status.total_remaining == 0 || status.total_ticks == 0 {
            1.0
        } else {
            (1.0 - status.total_remaining as f32 / status.total_ticks as f32).clamp(0.0, 1.0)
        };
        status
    }
}

/// Which cooldown key(s) a control request addresses.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum CooldownTarget {
    /// Independent cooldown owned by one ability.
    Ability(AbilityId),
    /// Shared cooldown group.
    Shared(TagId),
    /// All category cooldowns with this category tag.
    Category(TagId),
    Global,
}

/// Deterministic cooldown modification command. Reset removes the matching
/// cooldown instances; SetRemaining/AdjustRemaining reschedule the existing
/// protected effect in place without bypassing dispel protection.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum CooldownCommand {
    Reset { target: CooldownTarget },
    SetRemaining { target: CooldownTarget, ticks: u64 },
    AdjustRemaining { target: CooldownTarget, delta: i64 },
}

#[derive(Clone, Debug, Message, PartialEq)]
pub struct GameplayCooldownRequest {
    pub actor: Entity,
    pub order: ActorOrder,
    pub command: CooldownCommand,
}

impl GameplayCooldownRequest {
    pub fn new(actor: Entity, order: ActorOrder, command: CooldownCommand) -> Self {
        Self {
            actor,
            order,
            command,
        }
    }
}
