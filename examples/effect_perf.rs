//! Gameplay Effect System benchmark harness.
//!
//! Scenarios cover an empty baseline, permanent gear, timed buffs, periodic
//! poison, same-tick expirations, high-frequency refreshes, and mixed combat.
//! For each scenario the harness reports P50/P95/P99 tick latency, allocation
//! calls/bytes per tick, active effect storage, pending deadlines, and stale
//! deadlines left by refresh generations.
//!
//! Run with:
//! `cargo run --release --example effect_perf -- [actors] [samples]`
//! Defaults: 500 actors and 100 measured samples (after 10 warmup samples).

use std::{
    alloc::{GlobalAlloc, Layout, System},
    env,
    sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed},
    time::{Duration, Instant},
};

use actor_runtime::prelude::*;
use actor_runtime::prototype;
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

const DEFAULT_ACTORS: usize = 500;
const DEFAULT_SAMPLES: usize = 100;
const WARMUP: usize = 10;
const STEP: Duration = Duration::from_millis(10);

#[derive(Clone, Copy, Debug)]
enum Scenario {
    Baseline,
    PermanentGear,
    Buffs,
    Poison,
    SameTickExpirations,
    HighFrequencyRefresh,
    MixedCombat,
}

impl Scenario {
    const ALL: [Self; 7] = [
        Self::Baseline,
        Self::PermanentGear,
        Self::Buffs,
        Self::Poison,
        Self::SameTickExpirations,
        Self::HighFrequencyRefresh,
        Self::MixedCombat,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Baseline => "baseline",
            Self::PermanentGear => "permanent_gear",
            Self::Buffs => "buffs",
            Self::Poison => "poison",
            Self::SameTickExpirations => "same_tick_expirations",
            Self::HighFrequencyRefresh => "high_frequency_refresh",
            Self::MixedCombat => "mixed_combat",
        }
    }

    fn expected_active(self, actors: usize) -> Option<usize> {
        match self {
            Self::Baseline => Some(0),
            Self::PermanentGear | Self::Buffs | Self::Poison | Self::HighFrequencyRefresh => {
                Some(actors)
            }
            Self::SameTickExpirations => Some(0),
            Self::MixedCombat => Some(actors * 4),
        }
    }
}

struct EffectIds {
    gear: EffectId,
    buff: EffectId,
    poison: EffectId,
    temp: EffectId,
}

fn build_registry(runtime: &ActorRuntime) -> (EffectRegistry, EffectIds) {
    let attributes = runtime.attribute_registry();
    let tags = runtime.tag_registry();
    let attack = attributes.id("Attack").unwrap();
    let move_speed = attributes.id("MoveSpeed").unwrap();
    let health = attributes.id("Health").unwrap();
    let stunned = tags.id("State.Stunned").unwrap();
    let walk = runtime.capability_id("walk").unwrap();

    let registry = EffectRegistry::builder(attributes, tags)
        .effect(
            EffectDefinitionBuilder::new("gear")
                .infinite()
                .stacking(StackingPolicy::Independent)
                .modifier(EffectModifier {
                    attribute: attack,
                    operation: ModifierOp::Add(20.0),
                    priority: 0,
                })
                .modifier(EffectModifier {
                    attribute: attack,
                    operation: ModifierOp::AddPercent(0.15),
                    priority: 0,
                }),
        )
        .effect(
            EffectDefinitionBuilder::new("buff")
                .ticks(500)
                .stacking(StackingPolicy::Refresh)
                .modifier(EffectModifier {
                    attribute: move_speed,
                    operation: ModifierOp::Add(1.0),
                    priority: 0,
                }),
        )
        .effect(
            EffectDefinitionBuilder::new("poison")
                .ticks(10_000)
                .period(PeriodPolicy {
                    ticks: 2,
                    execute_on_apply: false,
                    failure_policy: PeriodFailurePolicy::Remove,
                })
                .stacking(StackingPolicy::Stack {
                    max_stacks: 5,
                    refresh_duration: true,
                })
                .execution(EffectExecution::Consume {
                    attribute: health,
                    amount: 1.0,
                }),
        )
        .effect(
            EffectDefinitionBuilder::new("temp")
                .ticks(1)
                .granted_tag(stunned)
                .permissions(EffectPermissions {
                    block_capabilities: vec![walk],
                    ..Default::default()
                })
                .modifier(EffectModifier {
                    attribute: attack,
                    operation: ModifierOp::Add(1.0),
                    priority: 0,
                }),
        )
        .build()
        .expect("valid perf effect definitions");
    let ids = EffectIds {
        gear: registry.id("gear").unwrap(),
        buff: registry.id("buff").unwrap(),
        poison: registry.id("poison").unwrap(),
        temp: registry.id("temp").unwrap(),
    };
    (registry, ids)
}

fn spawn_app(actors: usize) -> (App, Vec<Entity>, EffectIds, ActorProducer) {
    let runtime = prototype().expect("valid prototype runtime");
    let (registry, ids) = build_registry(&runtime);
    let mut app = App::new();
    app.insert_resource(runtime)
        .insert_resource(registry)
        .insert_resource(RuntimeSettings {
            fixed_timestep: STEP,
            ..Default::default()
        })
        .add_plugins((ActorRuntimePlugin, EffectPlugin));

    let runtime = app.world().resource::<ActorRuntime>();
    let archetype = runtime.archetype_id("player").unwrap();
    let attributes = runtime.attribute_registry().clone();
    let tags = runtime.tag_registry().clone();
    let mut entities = Vec::with_capacity(actors);
    for _ in 0..actors {
        let entity = spawn_actor(app.world_mut(), archetype).unwrap();
        app.world_mut()
            .entity_mut(entity)
            .insert((AttributeSet::new(&attributes), TagSet::new(&tags)));
        entities.push(entity);
    }
    (app, entities, ids, ActorProducer::new(1))
}

fn write_command(
    app: &mut App,
    targets: &[Entity],
    order: &mut ActorProducer,
    command: impl Fn() -> EffectCommand,
) {
    for &target in targets {
        app.world_mut().write_message(EffectRequest {
            target,
            order: order.next_order(),
            command: command(),
        });
    }
}

fn settle_messages(app: &mut App) {
    let world = app.world_mut();
    world.resource_mut::<Messages<EffectRequest>>().update();
    world.resource_mut::<Messages<EffectEvent>>().update();
    world.resource_mut::<Messages<AttributeChanged>>().update();
    world.resource_mut::<Messages<CapabilityMessage>>().update();
    world.resource_mut::<Messages<ActorMessage>>().update();
}

fn unmeasured_tick(app: &mut App) {
    app.world_mut().run_schedule(FixedUpdate);
    settle_messages(app);
}

fn measured_tick(app: &mut App) -> (Duration, u64, u64) {
    ALLOC_CALLS.store(0, Relaxed);
    ALLOC_BYTES.store(0, Relaxed);
    let start = Instant::now();
    app.world_mut().run_schedule(FixedUpdate);
    let elapsed = start.elapsed();
    let calls = ALLOC_CALLS.load(Relaxed);
    let bytes = ALLOC_BYTES.load(Relaxed);
    settle_messages(app);
    (elapsed, calls, bytes)
}

#[derive(Default)]
struct Metrics {
    active_effects: usize,
    modifier_sources: usize,
    storage_bytes: usize,
    pending_deadlines: usize,
    stale_deadlines: usize,
}

impl Metrics {
    fn observe(&mut self, other: &Metrics) {
        self.active_effects = self.active_effects.max(other.active_effects);
        self.modifier_sources = self.modifier_sources.max(other.modifier_sources);
        self.storage_bytes = self.storage_bytes.max(other.storage_bytes);
        self.pending_deadlines = self.pending_deadlines.max(other.pending_deadlines);
        self.stale_deadlines = self.stale_deadlines.max(other.stale_deadlines);
    }
}

fn inspect(app: &App) -> Metrics {
    let now = app
        .world()
        .get_resource::<ActorEffects>()
        .map_or(0, ActorEffects::tick);
    let mut metrics = Metrics::default();
    let mut live_deadlines = 0usize;

    let world = app.world();
    let mut query = world.try_query::<&ActiveEffects>().unwrap();
    for active in query.iter(world) {
        let instances = active.instances();
        metrics.active_effects += instances.len();
        metrics.storage_bytes +=
            std::mem::size_of::<ActiveEffects>() + std::mem::size_of_val(instances);
        for effect in instances {
            metrics.modifier_sources += effect.modifier_sources.len();
            metrics.storage_bytes +=
                effect.modifier_sources.capacity() * std::mem::size_of::<SourceToken>();
            let mut expected = 0usize;
            if let Some(expire) = effect.expire_tick
                && expire > now
            {
                expected += 1;
            }
            if let Some(next) = effect.next_period_tick
                && next > now
                && effect.expire_tick.is_none_or(|expire| next < expire)
            {
                expected += 1;
            }
            live_deadlines += expected;
        }
    }
    metrics.pending_deadlines = world
        .get_resource::<EffectSchedule>()
        .map_or(0, EffectSchedule::pending);
    metrics.stale_deadlines = metrics.pending_deadlines.saturating_sub(live_deadlines);
    metrics
}

fn percentile_us(sorted: &[Duration], percent: usize) -> f64 {
    let index = ((sorted.len() * percent).div_ceil(100)).saturating_sub(1);
    sorted[index].as_secs_f64() * 1_000_000.0
}

fn setup_scenario(
    scenario: Scenario,
    app: &mut App,
    actors: &[Entity],
    ids: &EffectIds,
    order: &mut ActorProducer,
) {
    match scenario {
        Scenario::Baseline => {}
        Scenario::PermanentGear => {
            write_command(app, actors, order, || EffectCommand::Apply {
                effect: ids.gear,
                instigator: None,
            });
            unmeasured_tick(app);
        }
        Scenario::Buffs => {
            write_command(app, actors, order, || EffectCommand::Apply {
                effect: ids.buff,
                instigator: None,
            });
            unmeasured_tick(app);
        }
        Scenario::Poison => {
            write_command(app, actors, order, || EffectCommand::Apply {
                effect: ids.poison,
                instigator: None,
            });
            unmeasured_tick(app);
        }
        Scenario::SameTickExpirations => {}
        Scenario::HighFrequencyRefresh => {
            write_command(app, actors, order, || EffectCommand::Apply {
                effect: ids.buff,
                instigator: None,
            });
            unmeasured_tick(app);
        }
        Scenario::MixedCombat => {
            for &actor in actors {
                for effect in [ids.gear, ids.buff, ids.poison] {
                    app.world_mut().write_message(EffectRequest {
                        target: actor,
                        order: order.next_order(),
                        command: EffectCommand::Apply {
                            effect,
                            instigator: None,
                        },
                    });
                }
            }
            unmeasured_tick(app);
        }
    }
}

fn stage_sample(
    scenario: Scenario,
    app: &mut App,
    actors: &[Entity],
    ids: &EffectIds,
    order: &mut ActorProducer,
) {
    match scenario {
        Scenario::Baseline | Scenario::PermanentGear | Scenario::Buffs | Scenario::Poison => {}
        Scenario::SameTickExpirations => {
            write_command(app, actors, order, || EffectCommand::Apply {
                effect: ids.temp,
                instigator: None,
            });
            unmeasured_tick(app);
        }
        Scenario::HighFrequencyRefresh => {
            write_command(app, actors, order, || EffectCommand::Apply {
                effect: ids.buff,
                instigator: None,
            });
        }
        Scenario::MixedCombat => {
            write_command(app, actors, order, || EffectCommand::Apply {
                effect: ids.buff,
                instigator: None,
            });
            write_command(app, actors, order, || EffectCommand::Apply {
                effect: ids.temp,
                instigator: None,
            });
        }
    }
}

struct Row {
    scenario: &'static str,
    p50_us: f64,
    p95_us: f64,
    p99_us: f64,
    calls_per_tick: f64,
    bytes_per_tick: f64,
    metrics: Metrics,
}

fn run_scenario(scenario: Scenario, actors: usize, samples: usize) -> Row {
    let (mut app, entities, ids, mut order) = spawn_app(actors);
    setup_scenario(scenario, &mut app, &entities, &ids, &mut order);

    let mut durations = Vec::with_capacity(samples);
    let mut total_calls = 0u128;
    let mut total_bytes = 0u128;
    let mut metrics = Metrics::default();
    for sample in 0..(WARMUP + samples) {
        stage_sample(scenario, &mut app, &entities, &ids, &mut order);
        let (elapsed, calls, bytes) = measured_tick(&mut app);
        if sample >= WARMUP {
            durations.push(elapsed);
            total_calls += u128::from(calls);
            total_bytes += u128::from(bytes);
            let snapshot = inspect(&app);
            if let Some(expected) = scenario.expected_active(actors) {
                assert_eq!(
                    snapshot.active_effects,
                    expected,
                    "{} active effect invariant at sample {sample}",
                    scenario.name()
                );
            }
            metrics.observe(&snapshot);
        }
    }
    durations.sort_unstable();
    Row {
        scenario: scenario.name(),
        p50_us: percentile_us(&durations, 50),
        p95_us: percentile_us(&durations, 95),
        p99_us: percentile_us(&durations, 99),
        calls_per_tick: total_calls as f64 / samples as f64,
        bytes_per_tick: total_bytes as f64 / samples as f64,
        metrics,
    }
}

fn main() {
    let mut args = env::args().skip(1);
    let actors = args
        .next()
        .map(|arg| arg.parse().expect("actors must be a positive integer"))
        .unwrap_or(DEFAULT_ACTORS);
    let samples = args
        .next()
        .map(|arg| arg.parse().expect("samples must be a positive integer"))
        .unwrap_or(DEFAULT_SAMPLES);
    assert!(actors > 0 && samples > 0);

    println!(
        "scenario,actors,samples,p50_us,p95_us,p99_us,allocs_per_tick,alloc_bytes_per_tick,active_effects,modifier_sources,effect_storage_bytes,pending_deadlines,stale_deadlines"
    );
    for scenario in Scenario::ALL {
        let row = run_scenario(scenario, actors, samples);
        println!(
            "{},{actors},{samples},{:.2},{:.2},{:.2},{:.2},{:.2},{},{},{},{},{}",
            row.scenario,
            row.p50_us,
            row.p95_us,
            row.p99_us,
            row.calls_per_tick,
            row.bytes_per_tick,
            row.metrics.active_effects,
            row.metrics.modifier_sources,
            row.metrics.storage_bytes,
            row.metrics.pending_deadlines,
            row.metrics.stale_deadlines,
        );
    }
}
