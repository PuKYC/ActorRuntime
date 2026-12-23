//! Gameplay Ability sparse-scheduling and allocation benchmark.
//!
//! Run with:
//! `cargo run --release --example gameplay_perf --features ability-gameplay -- [actors] [samples]`
//!
//! The harness reports per-scenario P50/P95/P99/max tick latency, allocation
//! calls and bytes per tick, active ability instances, pending receipts,
//! stale effect deadlines and live heap bytes. Use identical host/build
//! settings for before/after comparisons; results are not comparable across
//! hardware or build profiles.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    env,
    sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed},
    time::{Duration, Instant},
};

use actor_runtime::prelude::*;
use bevy::prelude::*;

struct CountingAllocator;

static ALLOC_CALLS: AtomicU64 = AtomicU64::new(0);
static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);
static LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);

// SAFETY: delegates to the system allocator and only updates atomic counters.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOC_CALLS.fetch_add(1, Relaxed);
        ALLOC_BYTES.fetch_add(layout.size() as u64, Relaxed);
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            LIVE_BYTES.fetch_add(layout.size(), Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE_BYTES.fetch_sub(layout.size(), Relaxed);
        unsafe { System.dealloc(ptr, layout) };
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        ALLOC_CALLS.fetch_add(1, Relaxed);
        ALLOC_BYTES.fetch_add(layout.size() as u64, Relaxed);
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            LIVE_BYTES.fetch_add(layout.size(), Relaxed);
        }
        ptr
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOC_CALLS.fetch_add(1, Relaxed);
        ALLOC_BYTES.fetch_add(new_size as u64, Relaxed);
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() {
            if new_size >= layout.size() {
                LIVE_BYTES.fetch_add(new_size - layout.size(), Relaxed);
            } else {
                LIVE_BYTES.fetch_sub(layout.size() - new_size, Relaxed);
            }
        }
        new_ptr
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

const STEP: Duration = Duration::from_millis(10);
const WARMUP: usize = 2;
const LONG_TICKS: usize = 100_000;
const LONG_MIXED_TICKS: usize = 10_000;
const LONG_MIXED_ACTORS: usize = 128;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Scenario {
    UnusedActors,
    IdleAfterUse,
    CooldownWait,
    CooldownExpiry,
    CooldownStaggered,
    CooldownAfterExpiry,
    InstantBurst,
    PreparingCancel,
    ContinuousChannel,
    CooldownRefresh,
    RepeatedInterrupt,
    MixedCombat,
    LongChannel,
    LongMixed,
}

impl Scenario {
    const ALL: [Self; 14] = [
        Self::UnusedActors,
        Self::IdleAfterUse,
        Self::CooldownWait,
        Self::CooldownExpiry,
        Self::CooldownStaggered,
        Self::CooldownAfterExpiry,
        Self::InstantBurst,
        Self::PreparingCancel,
        Self::ContinuousChannel,
        Self::CooldownRefresh,
        Self::RepeatedInterrupt,
        Self::MixedCombat,
        Self::LongChannel,
        Self::LongMixed,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::UnusedActors => "unused_actors",
            Self::IdleAfterUse => "idle_after_use",
            Self::CooldownWait => "cooldown_wait",
            Self::CooldownExpiry => "cooldown_expiry",
            Self::CooldownStaggered => "cooldown_staggered",
            Self::CooldownAfterExpiry => "cooldown_after_expiry",
            Self::InstantBurst => "instant_burst",
            Self::PreparingCancel => "preparing_cancel",
            Self::ContinuousChannel => "continuous_channel",
            Self::CooldownRefresh => "cooldown_refresh",
            Self::RepeatedInterrupt => "repeated_interrupt",
            Self::MixedCombat => "mixed_combat",
            Self::LongChannel => "long_channel_100k",
            Self::LongMixed => "long_mixed_10k",
        }
    }

    fn samples(self, samples: usize) -> usize {
        match self {
            Self::LongChannel => LONG_TICKS,
            Self::LongMixed => LONG_MIXED_TICKS,
            Self::PreparingCancel | Self::ContinuousChannel | Self::CooldownRefresh => {
                samples.max(100)
            }
            Self::CooldownExpiry => samples.max(10),
            Self::CooldownWait | Self::CooldownStaggered | Self::CooldownAfterExpiry => {
                samples.max(20)
            }
            _ => samples,
        }
    }
}

fn build_runtime() -> ActorRuntime {
    let attributes = AttributeRegistry::builder()
        .attribute(AttributeBuilder::stat("MaxMana", 1_000_000.0).min(0.0))
        .attribute(
            AttributeBuilder::resource("Mana", 1_000_000.0)
                .min(0.0)
                .max_attribute("MaxMana"),
        )
        .attribute(AttributeBuilder::resource("Health", 1_000_000.0).min(0.0))
        .attribute(AttributeBuilder::resource("Stamina", 1_000_000.0).min(0.0))
        .attribute(AttributeBuilder::stat("Attack", 10.0).min(0.0))
        .build()
        .unwrap();
    let tags = TagRegistry::builder()
        .tag("Cooldown.Group")
        .build()
        .unwrap();
    let mana = attributes.id("Mana").unwrap();
    let health = attributes.id("Health").unwrap();
    let attack = attributes.id("Attack").unwrap();
    let effects = EffectRegistry::builder(&attributes, &tags)
        .effect(EffectDefinitionBuilder::new("restore").instant().execution(
            EffectExecution::Restore {
                attribute: mana,
                amount: 1.0,
            },
        ))
        .effect(
            EffectDefinitionBuilder::new("buff")
                .infinite()
                .modifier(EffectModifier {
                    attribute: attack,
                    operation: ModifierOp::Add(1.0),
                    priority: 0,
                }),
        )
        .effect(EffectDefinitionBuilder::new("heal").instant().execution(
            EffectExecution::Restore {
                attribute: health,
                amount: 1.0,
            },
        ))
        .build()
        .unwrap();
    let restore = effects.id("restore").unwrap();
    let buff = effects.id("buff").unwrap();
    let heal = effects.id("heal").unwrap();
    let cast = AbilitySpec {
        template: AbilityTemplate::Cast,
        preparation: Duration::from_millis(20),
        execution: Duration::from_millis(20),
        recovery: Duration::from_millis(10),
    };
    let instant = AbilitySpec {
        template: AbilityTemplate::Instant,
        preparation: Duration::ZERO,
        execution: Duration::ZERO,
        recovery: Duration::ZERO,
    };
    let channel = AbilitySpec {
        template: AbilityTemplate::Channel,
        preparation: Duration::ZERO,
        execution: Duration::ZERO,
        recovery: Duration::from_millis(10),
    };
    let toggle = AbilitySpec {
        template: AbilityTemplate::Toggle,
        preparation: Duration::ZERO,
        execution: Duration::ZERO,
        recovery: Duration::from_millis(10),
    };
    let long_cast = AbilitySpec {
        template: AbilityTemplate::Cast,
        preparation: Duration::from_secs(1_000),
        execution: Duration::from_secs(1_000),
        recovery: Duration::from_secs(1_000),
    };
    ActorBuilder::new("actor")
        .attributes(attributes)
        .tags(tags)
        .effects(effects)
        .event("ability.request")
        .event("ability.phase")
        .event("ability.finish")
        .event("actor.die")
        .event("actor.revive")
        .ability(AbilityBuilder::new("instant", instant))
        .ability(AbilityBuilder::new("cooldown", instant))
        .ability(AbilityBuilder::new("short_cd", instant))
        .ability(AbilityBuilder::new("cast", cast))
        .ability(AbilityBuilder::new("channel", channel))
        .ability(AbilityBuilder::new("channel_bind", channel))
        .ability(AbilityBuilder::new("toggle", toggle))
        .ability(AbilityBuilder::new("long_cast", long_cast))
        .state(StateBuilder::compound("actor", "actor.alive"))
        .state(StateBuilder::parallel("actor.alive").parent("actor"))
        .state(StateBuilder::atomic("actor.dead").parent("actor"))
        .state(StateBuilder::compound("actor.action", "actor.action.none").parent("actor.alive"))
        .state(StateBuilder::atomic("actor.action.none").parent("actor.action"))
        .state(
            StateBuilder::atomic("actor.action.executing")
                .parent("actor.action")
                .fallback("actor.action.none")
                .executes_ability(true),
        )
        .transition(
            TransitionBuilder::event("die", "actor.alive", "actor.die").target("actor.dead"),
        )
        .transition(
            TransitionBuilder::event("revive", "actor.dead", "actor.revive").target("actor.alive"),
        )
        .transition(
            TransitionBuilder::event("ability.start", "actor.action.none", "ability.request")
                .target("actor.action.executing"),
        )
        .transition(TransitionBuilder::event(
            "ability.repeat",
            "actor.action.executing",
            "ability.request",
        ))
        .transition(TransitionBuilder::event(
            "ability.phase",
            "actor.action.executing",
            "ability.phase",
        ))
        .transition(
            TransitionBuilder::event("ability.finish", "actor.action.executing", "ability.finish")
                .target("actor.action.none"),
        )
        .archetype(ArchetypeBuilder::new("actor").grant_states(["actor.action.executing"]))
        .gameplay_ability(GameplayAbilityBuilder::new("instant").cost(mana, 1.0))
        .gameplay_ability(
            GameplayAbilityBuilder::new("cooldown")
                .cost(mana, 1.0)
                .cooldown(100_000),
        )
        .gameplay_ability(
            GameplayAbilityBuilder::new("short_cd")
                .cost(mana, 1.0)
                .cooldown(12),
        )
        .gameplay_ability(
            GameplayAbilityBuilder::new("cast")
                .cost(mana, 1.0)
                .cooldown(5),
        )
        .gameplay_ability(GameplayAbilityBuilder::new("long_cast").cost(mana, 1.0))
        .gameplay_ability(
            GameplayAbilityBuilder::new("channel")
                .cost_at(CostTiming::Periodic, mana, 0.0)
                .periodic(1)
                .periodic_effect(restore, AbilityEffectTarget::Caster),
        )
        .gameplay_ability(GameplayAbilityBuilder::new("toggle").effect_binding(
            AbilityEffectBinding::new(
                AbilityEffectTrigger::Start,
                buff,
                AbilityEffectTarget::Caster,
            ),
        ))
        .gameplay_ability(
            GameplayAbilityBuilder::new("channel_bind")
                .periodic(1)
                .periodic_effect(heal, AbilityEffectTarget::Caster),
        )
        .build()
        .unwrap()
}

#[derive(Clone, Copy, Default)]
struct AllocDelta {
    calls: u64,
    bytes: u64,
}

fn alloc_now() -> (u64, u64) {
    (ALLOC_CALLS.load(Relaxed), ALLOC_BYTES.load(Relaxed))
}

fn alloc_since(before: (u64, u64)) -> AllocDelta {
    AllocDelta {
        calls: ALLOC_CALLS.load(Relaxed) - before.0,
        bytes: ALLOC_BYTES.load(Relaxed) - before.1,
    }
}

/// One measured tick, split into allocations performed while executing the
/// fixed-update schedule (runtime/game code) and allocations performed by the
/// harness itself (input message writes and message-buffer maintenance).
#[derive(Clone, Copy, Default)]
struct Measurement {
    game: AllocDelta,
    harness: AllocDelta,
    operations: u64,
    ticks: u64,
}

struct Sampler {
    app: App,
    actor_ids: Vec<Entity>,
    producer: ActorProducer,
    measured: Measurement,
}

impl Sampler {
    fn new(actors: usize, gameplay: bool) -> Self {
        let mut app = App::new();
        app.insert_resource(build_runtime())
            .insert_resource(RuntimeSettings {
                fixed_timestep: STEP,
                ..Default::default()
            })
            .add_plugins(ActorRuntimePlugin);
        if gameplay {
            app.add_plugins(GameplayAbilityPlugin);
        }
        let archetype = app
            .world()
            .resource::<ActorRuntime>()
            .archetype_id("actor")
            .unwrap();
        let mut actor_ids = Vec::with_capacity(actors);
        for _ in 0..actors {
            let attributes = {
                let runtime = app.world().resource::<ActorRuntime>();
                AttributeSet::new(runtime.attribute_registry())
            };
            let tags = {
                let runtime = app.world().resource::<ActorRuntime>();
                TagSet::new(runtime.tag_registry())
            };
            let entity = spawn_actor(app.world_mut(), archetype).unwrap();
            app.world_mut()
                .entity_mut(entity)
                .insert((attributes, tags));
            actor_ids.push(entity);
        }
        Self {
            app,
            actor_ids,
            producer: ActorProducer::new(7),
            measured: Measurement::default(),
        }
    }

    fn reset_measurement(&mut self) {
        self.measured = Measurement::default();
    }

    fn measurement(&self) -> Measurement {
        self.measured
    }

    fn record_harness_alloc(&mut self, before: (u64, u64)) {
        let delta = alloc_since(before);
        self.measured.harness.calls += delta.calls;
        self.measured.harness.bytes += delta.bytes;
    }

    fn record_game_alloc(&mut self, before: (u64, u64)) {
        let delta = alloc_since(before);
        self.measured.game.calls += delta.calls;
        self.measured.game.bytes += delta.bytes;
    }

    fn ability(&self, name: &str) -> AbilityId {
        self.app
            .world()
            .resource::<ActorRuntime>()
            .ability_id(name)
            .unwrap()
    }

    fn request(&mut self, actor: Entity, ability: AbilityId) {
        let before = alloc_now();
        let order = self.producer.next_order();
        self.app.world_mut().write_message(GameplayAbilityRequest {
            actor,
            ability,
            order,
            target: None,
            expires_tick: None,
        });
        self.record_harness_alloc(before);
        self.measured.operations += 1;
    }

    fn request_all(&mut self, ability: AbilityId) {
        let count = self.actor_ids.len();
        for index in 0..count {
            let actor = self.actor_ids[index];
            self.request(actor, ability);
        }
    }

    fn cancel_all(&mut self) {
        let count = self.actor_ids.len();
        for index in 0..count {
            let actor = self.actor_ids[index];
            self.cancel(actor);
        }
    }

    fn cooldown_command_all(&mut self, ability: AbilityId, ticks: u64) {
        let count = self.actor_ids.len();
        for index in 0..count {
            let actor = self.actor_ids[index];
            self.cooldown_command(actor, ability, ticks);
        }
    }

    fn active_cooldowns(&self, ability: AbilityId) -> usize {
        let world = self.app.world();
        let query = CooldownQuery::new(world);
        self.actor_ids
            .iter()
            .filter(|&&actor| query.independent_remaining(actor, ability) > 0)
            .count()
    }

    fn total_base(&self, attribute: AttributeId) -> f64 {
        let world = self.app.world();
        self.actor_ids
            .iter()
            .filter_map(|&actor| {
                world
                    .get::<AttributeSet>(actor)
                    .map(|set| set.base(attribute) as f64)
            })
            .sum()
    }

    fn cooldown_command(&mut self, actor: Entity, ability: AbilityId, ticks: u64) {
        let before = alloc_now();
        let order = self.producer.next_order();
        self.app.world_mut().write_message(GameplayCooldownRequest {
            actor,
            order,
            command: CooldownCommand::SetRemaining {
                target: CooldownTarget::Ability(ability),
                ticks,
            },
        });
        self.record_harness_alloc(before);
        self.measured.operations += 1;
    }

    fn cancel(&mut self, actor: Entity) {
        let before = alloc_now();
        let order = self.producer.next_order();
        self.app.world_mut().write_message(ActorMessage {
            target: actor,
            order,
            event: ActorEvent::CancelAbility,
        });
        self.record_harness_alloc(before);
        self.measured.operations += 1;
    }

    fn tick(&mut self) {
        let before = alloc_now();
        self.app.world_mut().run_schedule(FixedUpdate);
        self.record_game_alloc(before);
        let before = alloc_now();
        let world = self.app.world_mut();
        world.resource_mut::<Messages<ActorMessage>>().update();
        world.resource_mut::<Messages<CapabilityMessage>>().update();
        world.resource_mut::<Messages<EffectRequest>>().update();
        world.resource_mut::<Messages<EffectEvent>>().update();
        world.resource_mut::<Messages<EffectReceipt>>().update();
        world.resource_mut::<Messages<AttributeChanged>>().update();
        world
            .resource_mut::<Messages<GameplayAbilityRequest>>()
            .update();
        world
            .resource_mut::<Messages<GameplayAbilityTargetRequest>>()
            .update();
        world
            .resource_mut::<Messages<GameplayCooldownRequest>>()
            .update();
        world
            .resource_mut::<Messages<GameplayAbilityEvent>>()
            .update();
        self.record_harness_alloc(before);
        self.measured.ticks += 1;
    }

    fn gameplay_counts(&mut self) -> (usize, usize) {
        let mut active = 0;
        let mut pending = 0;
        for entity in self.app.world().iter_entities() {
            if let Some(state) = entity.get::<GameplayAbilityState>() {
                active += state.active_count();
                pending += state.pending_count();
            }
        }
        (active, pending)
    }

    fn stale_deadlines(&self) -> usize {
        self.app
            .world()
            .get_resource::<EffectSchedule>()
            .map_or(0, EffectSchedule::stale)
    }

    fn has_gameplay_state(&mut self) -> bool {
        self.app
            .world()
            .iter_entities()
            .any(|entity| entity.get::<GameplayAbilityState>().is_some())
    }
}

fn percentile(sorted: &[u64], fraction: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let index = ((sorted.len() - 1) as f64 * fraction).round() as usize;
    sorted[index.min(sorted.len() - 1)]
}

fn reset_alloc() {
    ALLOC_CALLS.store(0, Relaxed);
    ALLOC_BYTES.store(0, Relaxed);
}

struct SegmentStats {
    latencies: Vec<u64>,
    game_calls: u64,
    game_bytes: u64,
    ticks: u64,
}

impl SegmentStats {
    fn new(capacity: usize) -> Self {
        Self {
            latencies: Vec::with_capacity(capacity),
            game_calls: 0,
            game_bytes: 0,
            ticks: 0,
        }
    }

    fn record(&mut self, elapsed: u64, measurement: Measurement) {
        self.latencies.push(elapsed);
        self.game_calls += measurement.game.calls;
        self.game_bytes += measurement.game.bytes;
        self.ticks += measurement.ticks;
    }

    fn print(&mut self, label: &str) {
        self.latencies.sort_unstable();
        let ticks = self.ticks.max(1) as f64;
        println!(
            "  long_segment {:<10} samples={} game_alloc/tick={:>5.2}calls/{:>8.1}B p50={}ns p99={}ns max={}ns",
            label,
            self.latencies.len(),
            self.game_calls as f64 / ticks,
            self.game_bytes as f64 / ticks,
            percentile(&self.latencies, 0.50),
            percentile(&self.latencies, 0.99),
            self.latencies.last().copied().unwrap_or(0),
        );
    }
}

fn run_scenario(scenario: Scenario, actors: usize, input_samples: usize) {
    let samples = scenario.samples(input_samples);
    let actors = match scenario {
        Scenario::LongChannel => 1,
        Scenario::LongMixed => actors.min(LONG_MIXED_ACTORS),
        _ => actors,
    };
    let mut sampler = Sampler::new(actors, true);
    let instant = sampler.ability("instant");
    let cooldown = sampler.ability("cooldown");
    let short_cd = sampler.ability("short_cd");
    let cast = sampler.ability("cast");
    let channel = sampler.ability("channel");
    let toggle = sampler.ability("toggle");
    let long_cast = sampler.ability("long_cast");
    let mana = sampler
        .app
        .world()
        .resource::<ActorRuntime>()
        .attribute_id("Mana")
        .unwrap();

    // Setup outside measurement.
    match scenario {
        Scenario::UnusedActors
        | Scenario::InstantBurst
        | Scenario::RepeatedInterrupt
        | Scenario::MixedCombat
        | Scenario::LongMixed => {}
        Scenario::IdleAfterUse | Scenario::CooldownRefresh => {
            sampler.request_all(cooldown);
            sampler.tick();
        }
        Scenario::CooldownWait => {
            sampler.request_all(short_cd);
            sampler.tick();
            sampler.cooldown_command_all(short_cd, 100_000);
            sampler.tick();
        }
        Scenario::CooldownExpiry | Scenario::CooldownStaggered => {
            sampler.request_all(short_cd);
            sampler.tick();
            // Warm the expiry path once, then re-arm before the measured
            // transitions so one-time buffer growth is not charged per tick.
            sampler.cooldown_command_all(short_cd, 1);
            sampler.tick();
            sampler.request_all(short_cd);
            sampler.tick();
        }
        Scenario::CooldownAfterExpiry => {
            sampler.request_all(short_cd);
            sampler.tick();
            sampler.cooldown_command_all(short_cd, 1);
            sampler.tick();
            sampler.tick();
        }
        Scenario::PreparingCancel => {
            // Warm both the start and the cancel path, then leave casts
            // preparing so the first measured tick is a real cancel.
            sampler.request_all(long_cast);
            sampler.tick();
            sampler.cancel_all();
            sampler.tick();
            sampler.request_all(long_cast);
            sampler.tick();
        }
        Scenario::ContinuousChannel | Scenario::LongChannel => {
            sampler.request_all(channel);
            sampler.tick();
        }
    }

    for warmup_iteration in 0..WARMUP {
        advance_scenario(
            scenario,
            &mut sampler,
            instant,
            cooldown,
            cast,
            channel,
            toggle,
            warmup_iteration,
            true,
        );
    }

    if scenario == Scenario::CooldownStaggered {
        if sampler.active_cooldowns(short_cd) == 0 {
            sampler.request_all(short_cd);
            sampler.tick();
        }
        let stagger_ticks = samples.max(1);
        let count = sampler.actor_ids.len();
        for index in 0..count {
            let actor = sampler.actor_ids[index];
            let ticks = 1 + (index as u64 % stagger_ticks as u64);
            sampler.cooldown_command(actor, short_cd, ticks);
        }
        sampler.tick();
        assert_eq!(
            sampler.active_cooldowns(short_cd),
            actors,
            "staggered cooldowns must be armed before measurement"
        );
    }

    let mana_before = if scenario == Scenario::InstantBurst {
        Some(sampler.total_base(mana))
    } else {
        None
    };

    let is_long = matches!(scenario, Scenario::LongChannel | Scenario::LongMixed);
    let latency_capacity = if is_long { 1_300 } else { samples };
    let mut latencies = Vec::with_capacity(latency_capacity);
    let mut segments = [
        SegmentStats::new(1_000),
        SegmentStats::new(100),
        SegmentStats::new(100),
        SegmentStats::new(100),
    ];
    let mut total_game_calls = 0u64;
    let mut total_game_bytes = 0u64;
    let mut total_harness_calls = 0u64;
    let mut total_harness_bytes = 0u64;
    let mut total_operations = 0u64;
    let mut total_ticks = 0u64;
    let mut max_active = 0usize;
    let mut max_pending = 0usize;
    let mut max_stale = 0usize;
    let mut live_delta = 0i64;

    for iteration in 0..samples {
        // Re-arm cooldowns/casts outside the timed region so every sample
        // measures the real transition (expiry or cancellation) rather than
        // an already-idle actor set.
        if scenario == Scenario::CooldownExpiry {
            if sampler.active_cooldowns(short_cd) == 0 {
                sampler.request_all(short_cd);
                sampler.tick();
            }
            sampler.cooldown_command_all(short_cd, 1);
            sampler.tick();
            assert_eq!(
                sampler.active_cooldowns(short_cd),
                actors,
                "all cooldowns must be armed before the expiry tick"
            );
        } else if scenario == Scenario::PreparingCancel && iteration > 0 {
            sampler.request_all(long_cast);
            sampler.tick();
            let (active_before, pending_before) = sampler.gameplay_counts();
            assert_eq!(
                (active_before, pending_before),
                (actors, 0),
                "preparing casts must be active before the cancel tick"
            );
        }

        sampler.reset_measurement();
        let live_before = LIVE_BYTES.load(Relaxed);
        reset_alloc();
        let start = Instant::now();
        advance_scenario(
            scenario,
            &mut sampler,
            instant,
            cooldown,
            cast,
            channel,
            toggle,
            iteration,
            false,
        );
        let elapsed = start.elapsed().as_nanos() as u64;
        let measurement = sampler.measurement();
        assert_eq!(
            measurement.ticks,
            1,
            "{} must measure exactly one simulation tick per sample",
            scenario.name()
        );
        live_delta += LIVE_BYTES.load(Relaxed) as i64 - live_before as i64;

        match scenario {
            Scenario::InstantBurst => {
                let counts = sampler.gameplay_counts();
                assert_eq!(counts, (0, 0), "instant casts must fully settle each tick");
            }
            Scenario::PreparingCancel => {
                let counts = sampler.gameplay_counts();
                assert_eq!(
                    counts,
                    (0, 0),
                    "cancel must end all preparing casts without pending work"
                );
            }
            Scenario::CooldownExpiry => {
                assert_eq!(
                    sampler.active_cooldowns(short_cd),
                    0,
                    "every synchronized cooldown must expire in the measured tick"
                );
            }
            Scenario::RepeatedInterrupt => {
                let (active, pending) = sampler.gameplay_counts();
                assert_eq!(pending, 0);
                if iteration.is_multiple_of(2) {
                    assert_eq!(
                        active, actors,
                        "channel start tick must activate all actors"
                    );
                } else {
                    assert_eq!(active, 0, "interrupt tick must stop all channels");
                }
            }
            _ => {}
        }

        total_game_calls += measurement.game.calls;
        total_game_bytes += measurement.game.bytes;
        total_harness_calls += measurement.harness.calls;
        total_harness_bytes += measurement.harness.bytes;
        total_operations += measurement.operations;
        total_ticks += measurement.ticks;

        let long_mixed = scenario == Scenario::LongMixed;
        let segment = if !is_long {
            None
        } else if iteration < 1_000 {
            Some(0)
        } else if long_mixed {
            if (3_000..3_100).contains(&iteration) {
                Some(1)
            } else if (6_000..6_100).contains(&iteration) {
                Some(2)
            } else if (9_900..10_000).contains(&iteration) {
                Some(3)
            } else {
                None
            }
        } else if (10_000..10_100).contains(&iteration) {
            Some(1)
        } else if (50_000..50_100).contains(&iteration) {
            Some(2)
        } else if (99_900..100_000).contains(&iteration) {
            Some(3)
        } else {
            None
        };
        if !is_long || segment.is_some() {
            latencies.push(elapsed);
        }
        if let Some(index) = segment {
            segments[index].record(elapsed, measurement);
        }
        if iteration % 97 == 0 || iteration + 1 == samples {
            let (active, pending) = sampler.gameplay_counts();
            max_active = max_active.max(active);
            max_pending = max_pending.max(pending);
            max_stale = max_stale.max(sampler.stale_deadlines());
        }
    }
    latencies.sort_unstable();
    let p50 = percentile(&latencies, 0.50);
    let p95 = percentile(&latencies, 0.95);
    let p99 = percentile(&latencies, 0.99);
    let max = latencies.last().copied().unwrap_or(0);
    let sample_count = total_ticks.max(1) as f64;
    let game_calls_per_tick = total_game_calls as f64 / sample_count;
    let game_bytes_per_tick = total_game_bytes as f64 / sample_count;
    let harness_calls_per_tick = total_harness_calls as f64 / sample_count;
    let harness_bytes_per_tick = total_harness_bytes as f64 / sample_count;
    let operations_per_tick = total_operations as f64 / sample_count;
    let (game_calls_per_op, game_bytes_per_op) = if total_operations == 0 {
        (0.0, 0.0)
    } else {
        (
            total_game_calls as f64 / total_operations as f64,
            total_game_bytes as f64 / total_operations as f64,
        )
    };
    let (active, pending) = sampler.gameplay_counts();
    println!(
        "{:<22} p50={:>8}ns p95={:>8}ns p99={:>8}ns max={:>8}ns game_alloc/tick={:>6.2}calls/{:>9.1}B harness_alloc/tick={:>6.2}calls/{:>9.1}B ops/tick={:>7.2} game_alloc/op={:>6.2}calls/{:>8.1}B active={} pending={} stale={} live_delta={}B",
        scenario.name(),
        p50,
        p95,
        p99,
        max,
        game_calls_per_tick,
        game_bytes_per_tick,
        harness_calls_per_tick,
        harness_bytes_per_tick,
        operations_per_tick,
        game_calls_per_op,
        game_bytes_per_op,
        active.max(max_active),
        pending.max(max_pending),
        max_stale.max(sampler.stale_deadlines()),
        live_delta,
    );
    if is_long {
        let labels = if scenario == Scenario::LongMixed {
            ["first_1k", "tick_3k", "tick_6k", "tick_10k"]
        } else {
            ["first_1k", "tick_10k", "tick_50k", "tick_100k"]
        };
        for (label, segment) in labels.into_iter().zip(segments.iter_mut()) {
            segment.print(label);
        }
    }
    match scenario {
        Scenario::UnusedActors => {
            assert!(
                !sampler.has_gameplay_state(),
                "unused actors must not receive GameplayAbilityState"
            );
        }
        Scenario::IdleAfterUse => {
            assert_eq!((active, pending), (0, 0));
            assert!(!sampler.has_gameplay_state() || active == 0);
        }
        Scenario::CooldownWait => {
            assert_eq!((active, pending), (0, 0));
            assert_eq!(
                sampler.active_cooldowns(short_cd),
                actors,
                "cooldown_wait must stay inside the cooldown window"
            );
        }
        Scenario::CooldownExpiry => {
            assert_eq!(sampler.active_cooldowns(short_cd), 0);
        }
        Scenario::CooldownStaggered => {
            assert_eq!(
                sampler.active_cooldowns(short_cd),
                0,
                "all staggered cooldowns must expire within the measured window"
            );
        }
        Scenario::CooldownAfterExpiry => {
            assert_eq!(sampler.active_cooldowns(short_cd), 0);
            assert_eq!((active, pending), (0, 0));
        }
        Scenario::InstantBurst => {
            assert_eq!((active, pending), (0, 0));
            let mana_before = mana_before.expect("instant burst records baseline mana");
            let spent = mana_before - sampler.total_base(mana);
            let expected = (samples * actors) as f64;
            assert!(
                (spent - expected).abs() < 0.5,
                "instant_burst executed {spent} casts worth of cost, expected {expected}"
            );
        }
        Scenario::PreparingCancel => {
            assert_eq!((active, pending), (0, 0));
        }
        Scenario::ContinuousChannel | Scenario::LongChannel => {
            assert_eq!(active, actors);
            assert_eq!(pending, 0);
        }
        Scenario::LongMixed => {
            assert_eq!(pending, 0);
            assert!(active <= actors);
        }
        Scenario::CooldownRefresh => {
            assert_eq!(active, 0);
            assert_eq!(pending, 0);
            assert_eq!(sampler.active_cooldowns(cooldown), actors);
        }
        Scenario::RepeatedInterrupt => {
            assert_eq!(pending, 0);
            let expected_active = if samples.is_multiple_of(2) { 0 } else { actors };
            assert_eq!(active, expected_active);
        }
        Scenario::MixedCombat => {
            assert_eq!(pending, 0);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn advance_scenario(
    scenario: Scenario,
    sampler: &mut Sampler,
    instant: AbilityId,
    cooldown: AbilityId,
    cast: AbilityId,
    channel: AbilityId,
    toggle: AbilityId,
    iteration: usize,
    warmup: bool,
) {
    let count = sampler.actor_ids.len();
    match scenario {
        Scenario::UnusedActors
        | Scenario::IdleAfterUse
        | Scenario::CooldownWait
        | Scenario::CooldownExpiry
        | Scenario::CooldownStaggered
        | Scenario::CooldownAfterExpiry
        | Scenario::ContinuousChannel
        | Scenario::LongChannel => {
            sampler.tick();
        }
        Scenario::InstantBurst => {
            sampler.request_all(instant);
            sampler.tick();
        }
        Scenario::PreparingCancel => {
            if warmup {
                sampler.tick();
            } else {
                sampler.cancel_all();
                sampler.tick();
            }
        }
        Scenario::CooldownRefresh => {
            for index in 0..count {
                let actor = sampler.actor_ids[index];
                let ticks = 100_000 + ((iteration + index) as u64 % 100);
                sampler.cooldown_command(actor, cooldown, ticks);
            }
            sampler.tick();
        }
        Scenario::RepeatedInterrupt => {
            if iteration.is_multiple_of(2) {
                sampler.request_all(channel);
            } else {
                sampler.cancel_all();
            }
            sampler.tick();
        }
        Scenario::MixedCombat | Scenario::LongMixed => {
            let step = iteration as u64;
            for index in 0..count {
                let actor = sampler.actor_ids[index];
                let selector = (step
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(index as u64 * 1442695040888963407))
                    % 10;
                match selector {
                    0..=2 => sampler.request(actor, instant),
                    3..=4 => sampler.request(actor, cast),
                    5..=6 => sampler.request(actor, cooldown),
                    7..=8 => sampler.request(actor, channel),
                    _ => {
                        sampler.request(actor, toggle);
                        sampler.request(actor, toggle);
                    }
                }
            }
            sampler.tick();
        }
    }
}

fn main() {
    let mut args = env::args().skip(1);
    let actors: usize = args
        .next()
        .and_then(|value| value.parse().ok())
        .unwrap_or(500);
    let samples: usize = args
        .next()
        .and_then(|value| value.parse().ok())
        .unwrap_or(20);
    println!(
        "gameplay_perf actors={actors} samples={samples} long_ticks={LONG_TICKS} profile={}",
        if cfg!(debug_assertions) {
            "debug (use --release for comparisons)"
        } else {
            "release"
        }
    );
    for scenario in Scenario::ALL {
        run_scenario(scenario, actors, samples);
    }
}
