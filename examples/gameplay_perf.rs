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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Scenario {
    UnusedActors,
    IdleAfterUse,
    CooldownExpiry,
    InstantBurst,
    PreparingCancel,
    ContinuousChannel,
    CooldownRefresh,
    RepeatedInterrupt,
    MixedCombat,
    LongChannel,
}

impl Scenario {
    const ALL: [Self; 10] = [
        Self::UnusedActors,
        Self::IdleAfterUse,
        Self::CooldownExpiry,
        Self::InstantBurst,
        Self::PreparingCancel,
        Self::ContinuousChannel,
        Self::CooldownRefresh,
        Self::RepeatedInterrupt,
        Self::MixedCombat,
        Self::LongChannel,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::UnusedActors => "unused_actors",
            Self::IdleAfterUse => "idle_after_use",
            Self::CooldownExpiry => "cooldown_expiry",
            Self::InstantBurst => "instant_burst",
            Self::PreparingCancel => "preparing_cancel",
            Self::ContinuousChannel => "continuous_channel",
            Self::CooldownRefresh => "cooldown_refresh",
            Self::RepeatedInterrupt => "repeated_interrupt",
            Self::MixedCombat => "mixed_combat",
            Self::LongChannel => "long_channel_100k",
        }
    }

    fn samples(self, samples: usize) -> usize {
        match self {
            Self::LongChannel => LONG_TICKS,
            Self::PreparingCancel | Self::ContinuousChannel | Self::CooldownRefresh => {
                samples.max(100)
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

struct Sampler {
    app: App,
    actor_ids: Vec<Entity>,
    producer: ActorProducer,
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
        }
    }

    fn ability(&self, name: &str) -> AbilityId {
        self.app
            .world()
            .resource::<ActorRuntime>()
            .ability_id(name)
            .unwrap()
    }

    fn request(&mut self, actor: Entity, ability: AbilityId) {
        let order = self.producer.next_order();
        self.app.world_mut().write_message(GameplayAbilityRequest {
            actor,
            ability,
            order,
            target: None,
            expires_tick: None,
        });
    }

    fn cooldown_command(&mut self, actor: Entity, ability: AbilityId, ticks: u64) {
        let order = self.producer.next_order();
        self.app.world_mut().write_message(GameplayCooldownRequest {
            actor,
            order,
            command: CooldownCommand::SetRemaining {
                target: CooldownTarget::Ability(ability),
                ticks,
            },
        });
    }

    fn cancel(&mut self, actor: Entity) {
        let order = self.producer.next_order();
        self.app.world_mut().write_message(ActorMessage {
            target: actor,
            order,
            event: ActorEvent::CancelAbility,
        });
    }

    fn tick(&mut self) {
        self.app.world_mut().run_schedule(FixedUpdate);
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
    }

    fn gameplay_counts(&mut self) -> (usize, usize) {
        let mut query = self
            .app
            .world_mut()
            .query_filtered::<&GameplayAbilityState, With<GameplayAbilityState>>();
        let mut active = 0;
        let mut pending = 0;
        for state in query.iter(self.app.world()) {
            active += state.active_count();
            pending += state.pending_count();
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
        let mut query = self
            .app
            .world_mut()
            .query_filtered::<Entity, With<GameplayAbilityState>>();
        !query.iter(self.app.world()).collect::<Vec<_>>().is_empty()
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

fn run_scenario(scenario: Scenario, actors: usize, samples: usize) {
    let samples = scenario.samples(samples);
    let actors = if scenario == Scenario::LongChannel {
        1
    } else {
        actors
    };
    let mut sampler = Sampler::new(actors, true);
    let actor_ids = sampler.actor_ids.clone();
    let instant = sampler.ability("instant");
    let cooldown = sampler.ability("cooldown");
    let short_cd = sampler.ability("short_cd");
    let cast = sampler.ability("cast");
    let channel = sampler.ability("channel");
    let toggle = sampler.ability("toggle");

    // Setup outside measurement.
    match scenario {
        Scenario::UnusedActors => {}
        Scenario::IdleAfterUse => {
            for &actor in &actor_ids {
                sampler.request(actor, cooldown);
            }
            sampler.tick();
            sampler.tick();
        }
        Scenario::CooldownExpiry => {
            for &actor in &actor_ids {
                sampler.request(actor, short_cd);
            }
            sampler.tick();
        }
        Scenario::PreparingCancel => {
            for &actor in &actor_ids {
                sampler.request(actor, cast);
            }
            sampler.tick();
        }
        Scenario::ContinuousChannel | Scenario::LongChannel => {
            for &actor in &actor_ids {
                sampler.request(actor, channel);
            }
            sampler.tick();
        }
        Scenario::CooldownRefresh => {
            for &actor in &actor_ids {
                sampler.request(actor, cooldown);
            }
            sampler.tick();
        }
        Scenario::InstantBurst | Scenario::RepeatedInterrupt | Scenario::MixedCombat => {}
    }

    for _ in 0..WARMUP {
        advance_scenario(
            scenario,
            &mut sampler,
            instant,
            cooldown,
            cast,
            channel,
            toggle,
            0,
        );
    }

    let mut latencies = Vec::with_capacity(samples);
    let mut total_alloc_calls = 0u64;
    let mut total_alloc_bytes = 0u64;
    let mut max_active = 0usize;
    let mut max_pending = 0usize;
    let mut max_stale = 0usize;
    let live_before = LIVE_BYTES.load(Relaxed);
    let measured = if scenario == Scenario::LongChannel {
        // Measure a bounded slice of the long run but execute all ticks.
        10
    } else {
        samples
    };
    for iteration in 0..samples {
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
        );
        let elapsed = start.elapsed().as_nanos() as u64;
        if iteration < measured {
            latencies.push(elapsed);
            total_alloc_calls += ALLOC_CALLS.load(Relaxed);
            total_alloc_bytes += ALLOC_BYTES.load(Relaxed);
        }
        if iteration % 97 == 0 || iteration + 1 == samples {
            let (active, pending) = sampler.gameplay_counts();
            max_active = max_active.max(active);
            max_pending = max_pending.max(pending);
            max_stale = max_stale.max(sampler.stale_deadlines());
        }
    }
    let live_after = LIVE_BYTES.load(Relaxed);
    latencies.sort_unstable();
    let p50 = percentile(&latencies, 0.50);
    let p95 = percentile(&latencies, 0.95);
    let p99 = percentile(&latencies, 0.99);
    let max = latencies.last().copied().unwrap_or(0);
    let sample_count = latencies.len().max(1) as u64;
    let (active, pending) = sampler.gameplay_counts();
    println!(
        "{:<22} p50={:>8}ns p95={:>8}ns p99={:>8}ns max={:>8}ns alloc/tick={:>7} calls/{:>9} B active={} pending={} stale={} live_delta={}B",
        scenario.name(),
        p50,
        p95,
        p99,
        max,
        total_alloc_calls / sample_count,
        total_alloc_bytes / sample_count,
        active.max(max_active),
        pending.max(max_pending),
        max_stale.max(sampler.stale_deadlines()),
        live_after as i64 - live_before as i64,
    );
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
        Scenario::PreparingCancel => {
            let state_ok = sampler.gameplay_counts().1 == 0;
            assert!(state_ok);
        }
        _ => {}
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
) {
    let actor_ids = sampler.actor_ids.clone();
    match scenario {
        Scenario::UnusedActors | Scenario::IdleAfterUse | Scenario::CooldownExpiry => {
            sampler.tick();
        }
        Scenario::InstantBurst => {
            for &actor in &actor_ids {
                sampler.request(actor, instant);
            }
            sampler.tick();
        }
        Scenario::PreparingCancel => {
            // First measured tick cancels the preparing casts, then verify the
            // remaining ticks stay idle with no reservations or pending work.
            if iteration == 0 {
                for &actor in &actor_ids {
                    sampler.cancel(actor);
                }
            }
            sampler.tick();
        }
        Scenario::ContinuousChannel | Scenario::LongChannel => {
            sampler.tick();
        }
        Scenario::CooldownRefresh => {
            for (index, &actor) in actor_ids.iter().enumerate() {
                let ticks = 100_000 + ((iteration + index) as u64 % 100);
                sampler.cooldown_command(actor, cooldown, ticks);
            }
            sampler.tick();
        }
        Scenario::RepeatedInterrupt => {
            for &actor in &actor_ids {
                sampler.request(actor, channel);
            }
            sampler.tick();
            for &actor in &actor_ids {
                sampler.cancel(actor);
            }
            sampler.tick();
        }
        Scenario::MixedCombat => {
            let step = iteration as u64;
            for (index, &actor) in actor_ids.iter().enumerate() {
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
