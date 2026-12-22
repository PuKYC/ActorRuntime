//! Gameplay Effect System benchmark harness.
//!
//! Scenarios cover an empty baseline, permanent gear, timed buffs, synchronized
//! and staggered periodic poison, same-tick expirations, high-frequency
//! refreshes, mixed combat, and stress cases for idle storage, sparse updates,
//! mass despawn/death, instigator loss, multi-execution, long-duration idle
//! effects, long refreshes, dispels, and component reinsertion. For each scenario
//! the harness reports P50/P95/P99 tick latency, allocation calls/bytes per tick,
//! active effect storage, pending deadlines, stale deadlines left by refresh
//! generations, and (when built with `perf-effects`) per-tick phase timing.
//!
//! Long-duration idle and long-refresh scenarios always run at least 10,000
//! measured ticks so resident storage and scheduler index capacity can be
//! observed over a long run.
//!
//! Run with:
//! `cargo run --release --example effect_perf --features perf-effects -- [actors] [samples]`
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
const LONG_RUN_SAMPLES: usize = 10_000;
const STEP: Duration = Duration::from_millis(10);

#[derive(Clone, Copy, Debug)]
enum Scenario {
    Baseline,
    PermanentGear,
    Buffs,
    PoisonSynchronized,
    PoisonStaggered,
    SameTickExpirations,
    HighFrequencyRefresh,
    MixedCombat,
    IdlePermanent,
    SparseUpdates,
    MassDespawn,
    MassDeath,
    InstigatorLoss,
    MultiExecution,
    LongDurationIdle,
    LongRefresh,
    MassDispel,
    ComponentReinsert,
}

impl Scenario {
    const ALL: [Self; 18] = [
        Self::Baseline,
        Self::PermanentGear,
        Self::Buffs,
        Self::PoisonSynchronized,
        Self::PoisonStaggered,
        Self::SameTickExpirations,
        Self::HighFrequencyRefresh,
        Self::MixedCombat,
        Self::IdlePermanent,
        Self::SparseUpdates,
        Self::MassDespawn,
        Self::MassDeath,
        Self::InstigatorLoss,
        Self::MultiExecution,
        Self::LongDurationIdle,
        Self::LongRefresh,
        Self::MassDispel,
        Self::ComponentReinsert,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Baseline => "baseline",
            Self::PermanentGear => "permanent_gear",
            Self::Buffs => "buffs",
            Self::PoisonSynchronized => "poison_synchronized",
            Self::PoisonStaggered => "poison_staggered",
            Self::SameTickExpirations => "same_tick_expirations",
            Self::HighFrequencyRefresh => "high_frequency_refresh",
            Self::MixedCombat => "mixed_combat",
            Self::IdlePermanent => "idle_permanent",
            Self::SparseUpdates => "sparse_updates",
            Self::MassDespawn => "mass_despawn",
            Self::MassDeath => "mass_death",
            Self::InstigatorLoss => "instigator_loss",
            Self::MultiExecution => "multi_execution",
            Self::LongDurationIdle => "long_duration_idle",
            Self::LongRefresh => "long_refresh",
            Self::MassDispel => "mass_dispel",
            Self::ComponentReinsert => "component_reinsert",
        }
    }

    fn measured_samples(self, samples: usize) -> usize {
        match self {
            Self::LongDurationIdle | Self::LongRefresh => samples.max(LONG_RUN_SAMPLES),
            _ => samples,
        }
    }

    fn batch(actors: usize, divisor: usize) -> usize {
        (actors / divisor).max(1)
    }

    fn expected_active(self, actors: usize, iteration: usize) -> Option<usize> {
        let batch = Self::batch(actors, 10);
        let half = Self::batch(actors, 2);
        match self {
            Self::Baseline => Some(0),
            Self::PermanentGear
            | Self::Buffs
            | Self::PoisonSynchronized
            | Self::PoisonStaggered
            | Self::HighFrequencyRefresh
            | Self::IdlePermanent
            | Self::LongDurationIdle
            | Self::LongRefresh
            | Self::ComponentReinsert => Some(actors),
            Self::SparseUpdates => Some(actors * 2),
            Self::SameTickExpirations => Some(0),
            Self::MixedCombat => Some(actors * 4),
            Self::MassDespawn => Some((actors + batch) * 2),
            Self::MassDeath | Self::MassDispel => Some(if iteration.is_multiple_of(2) {
                actors - half
            } else {
                actors
            }),
            Self::InstigatorLoss => Some(if iteration.is_multiple_of(2) {
                0
            } else {
                actors
            }),
            Self::MultiExecution => Some(0),
        }
    }
}

#[derive(Resource, Default)]
struct PerfQueues {
    despawn: Vec<Entity>,
    reinsert: Vec<Entity>,
}

#[derive(Default)]
struct ScenarioState {
    instigator: Option<Entity>,
    temp_entities: Vec<Entity>,
}

fn perf_despawn(mut commands: Commands, mut queues: ResMut<PerfQueues>) {
    for entity in queues.despawn.drain(..) {
        commands.entity(entity).despawn();
    }
}

fn perf_reinsert(mut commands: Commands, mut queues: ResMut<PerfQueues>) {
    for entity in queues.reinsert.drain(..) {
        commands.entity(entity).remove::<ActiveEffects>();
    }
}

struct EffectIds {
    gear: EffectId,
    buff: EffectId,
    poison: EffectId,
    temp: EffectId,
    aura: EffectId,
    mortal: EffectId,
    bound: EffectId,
    multi_instant: EffectId,
    long_buff: EffectId,
    dispellable: EffectId,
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
                .ticks(100_000)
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
        .effect(
            EffectDefinitionBuilder::new("aura")
                .infinite()
                .stacking(StackingPolicy::Independent)
                .modifier(EffectModifier {
                    attribute: attack,
                    operation: ModifierOp::Add(1.0),
                    priority: 0,
                }),
        )
        .effect(
            EffectDefinitionBuilder::new("mortal")
                .infinite()
                .stacking(StackingPolicy::Refresh)
                .cleanup(EffectCleanup {
                    on_death: RemovalPolicy::Remove,
                    on_instigator_lost: RemovalPolicy::Remove,
                })
                .modifier(EffectModifier {
                    attribute: attack,
                    operation: ModifierOp::Add(2.0),
                    priority: 0,
                }),
        )
        .effect(
            EffectDefinitionBuilder::new("bound")
                .infinite()
                .stacking(StackingPolicy::Refresh)
                .cleanup(EffectCleanup {
                    on_death: RemovalPolicy::Remove,
                    on_instigator_lost: RemovalPolicy::Remove,
                })
                .modifier(EffectModifier {
                    attribute: move_speed,
                    operation: ModifierOp::Add(1.0),
                    priority: 0,
                }),
        )
        .effect(
            EffectDefinitionBuilder::new("multi_instant")
                .instant()
                .execution(EffectExecution::Consume {
                    attribute: health,
                    amount: 1.0,
                })
                .execution(EffectExecution::Restore {
                    attribute: health,
                    amount: 1.0,
                })
                .execution(EffectExecution::Consume {
                    attribute: health,
                    amount: 1.0,
                })
                .execution(EffectExecution::Restore {
                    attribute: health,
                    amount: 1.0,
                }),
        )
        .effect(
            EffectDefinitionBuilder::new("long_buff")
                .ticks(100_000)
                .stacking(StackingPolicy::Refresh)
                .modifier(EffectModifier {
                    attribute: move_speed,
                    operation: ModifierOp::Add(2.0),
                    priority: 0,
                }),
        )
        .effect(
            EffectDefinitionBuilder::new("dispellable")
                .ticks(100_000)
                .stacking(StackingPolicy::Independent)
                .effect_tag(stunned)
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
        aura: registry.id("aura").unwrap(),
        mortal: registry.id("mortal").unwrap(),
        bound: registry.id("bound").unwrap(),
        multi_instant: registry.id("multi_instant").unwrap(),
        long_buff: registry.id("long_buff").unwrap(),
        dispellable: registry.id("dispellable").unwrap(),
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
        .insert_resource(PerfQueues::default())
        .add_plugins((ActorRuntimePlugin, EffectPlugin))
        .add_systems(
            FixedUpdate,
            (perf_despawn, perf_reinsert)
                .chain()
                .in_set(ActorSet::Collect),
        );

    let mut entities = Vec::with_capacity(actors);
    for _ in 0..actors {
        entities.push(spawn_actor_with_sets(&mut app));
    }
    (app, entities, ids, ActorProducer::new(1))
}

fn spawn_actor_with_sets(app: &mut App) -> Entity {
    let runtime = app.world().resource::<ActorRuntime>();
    let archetype = runtime.archetype_id("player").unwrap();
    let attributes = runtime.attribute_registry().clone();
    let tags = runtime.tag_registry().clone();
    let entity = spawn_actor(app.world_mut(), archetype).unwrap();
    app.world_mut()
        .entity_mut(entity)
        .insert((AttributeSet::new(&attributes), TagSet::new(&tags)));
    entity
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
    let mut metrics = Metrics::default();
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
        }
    }
    if let Some(schedule) = world.get_resource::<EffectSchedule>() {
        metrics.pending_deadlines = schedule.pending();
        metrics.stale_deadlines = schedule.stale();
    }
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
    state: &mut ScenarioState,
) {
    let apply = |app: &mut App,
                 order: &mut ActorProducer,
                 targets: &[Entity],
                 effect: EffectId,
                 instigator: Option<Entity>| {
        for &target in targets {
            app.world_mut().write_message(EffectRequest {
                target,
                order: order.next_order(),
                command: EffectCommand::Apply { effect, instigator },
            });
        }
    };
    match scenario {
        Scenario::Baseline => {}
        Scenario::PermanentGear => {
            apply(app, order, actors, ids.gear, None);
            unmeasured_tick(app);
        }
        Scenario::Buffs => {
            apply(app, order, actors, ids.buff, None);
            unmeasured_tick(app);
        }
        Scenario::PoisonSynchronized => {
            apply(app, order, actors, ids.poison, None);
            unmeasured_tick(app);
        }
        Scenario::PoisonStaggered => {
            let half = Scenario::batch(actors.len(), 2);
            apply(app, order, &actors[..half], ids.poison, None);
            unmeasured_tick(app);
            apply(app, order, &actors[half..], ids.poison, None);
            unmeasured_tick(app);
        }
        Scenario::SameTickExpirations => {}
        Scenario::HighFrequencyRefresh => {
            apply(app, order, actors, ids.buff, None);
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
        Scenario::IdlePermanent => {
            apply(app, order, actors, ids.aura, None);
            unmeasured_tick(app);
        }
        Scenario::SparseUpdates => {
            apply(app, order, actors, ids.gear, None);
            apply(app, order, actors, ids.buff, None);
            unmeasured_tick(app);
        }
        Scenario::MassDespawn => {
            apply(app, order, actors, ids.gear, None);
            apply(app, order, actors, ids.buff, None);
            unmeasured_tick(app);
        }
        Scenario::MassDeath => {
            apply(app, order, actors, ids.mortal, None);
            unmeasured_tick(app);
        }
        Scenario::InstigatorLoss => {
            let instigator = spawn_actor_with_sets(app);
            state.instigator = Some(instigator);
            apply(app, order, actors, ids.bound, Some(instigator));
            unmeasured_tick(app);
        }
        Scenario::MultiExecution => {}
        Scenario::LongDurationIdle | Scenario::LongRefresh => {
            apply(app, order, actors, ids.long_buff, None);
            unmeasured_tick(app);
        }
        Scenario::MassDispel => {
            apply(app, order, actors, ids.dispellable, None);
            unmeasured_tick(app);
        }
        Scenario::ComponentReinsert => {
            apply(app, order, actors, ids.gear, None);
            unmeasured_tick(app);
        }
    }
}

fn stage_sample(
    scenario: Scenario,
    iteration: usize,
    app: &mut App,
    actors: &[Entity],
    ids: &EffectIds,
    order: &mut ActorProducer,
    state: &mut ScenarioState,
) {
    match scenario {
        Scenario::Baseline
        | Scenario::PermanentGear
        | Scenario::Buffs
        | Scenario::PoisonSynchronized
        | Scenario::PoisonStaggered
        | Scenario::IdlePermanent
        | Scenario::LongDurationIdle => {}
        Scenario::LongRefresh => {
            write_command(app, actors, order, || EffectCommand::Apply {
                effect: ids.long_buff,
                instigator: None,
            });
        }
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
        Scenario::SparseUpdates => {
            let count = Scenario::batch(actors.len(), 100);
            let start = (iteration * count) % actors.len();
            for offset in 0..count {
                let target = actors[(start + offset) % actors.len()];
                app.world_mut().write_message(EffectRequest {
                    target,
                    order: order.next_order(),
                    command: EffectCommand::Apply {
                        effect: ids.buff,
                        instigator: None,
                    },
                });
            }
        }
        Scenario::MassDespawn => {
            {
                let mut queue = app.world_mut().resource_mut::<PerfQueues>();
                queue.despawn.append(&mut state.temp_entities);
            }
            let batch = Scenario::batch(actors.len(), 10);
            for _ in 0..batch {
                let entity = spawn_actor_with_sets(app);
                state.temp_entities.push(entity);
                for effect in [ids.gear, ids.buff] {
                    app.world_mut().write_message(EffectRequest {
                        target: entity,
                        order: order.next_order(),
                        command: EffectCommand::Apply {
                            effect,
                            instigator: None,
                        },
                    });
                }
            }
        }
        Scenario::MassDeath => {
            let half = Scenario::batch(actors.len(), 2);
            if iteration.is_multiple_of(2) {
                for &target in &actors[..half] {
                    app.world_mut().write_message(ActorMessage {
                        target,
                        order: order.next_order(),
                        event: ActorEvent::Die,
                    });
                }
            } else {
                for &target in &actors[..half] {
                    app.world_mut().write_message(ActorMessage {
                        target,
                        order: order.next_order(),
                        event: ActorEvent::Revive,
                    });
                    app.world_mut().write_message(EffectRequest {
                        target,
                        order: order.next_order(),
                        command: EffectCommand::Apply {
                            effect: ids.mortal,
                            instigator: None,
                        },
                    });
                }
            }
        }
        Scenario::InstigatorLoss => {
            if iteration.is_multiple_of(2) {
                if let Some(instigator) = state.instigator.take() {
                    app.world_mut()
                        .resource_mut::<PerfQueues>()
                        .despawn
                        .push(instigator);
                }
            } else {
                let instigator = spawn_actor_with_sets(app);
                state.instigator = Some(instigator);
                for &target in actors {
                    app.world_mut().write_message(EffectRequest {
                        target,
                        order: order.next_order(),
                        command: EffectCommand::Apply {
                            effect: ids.bound,
                            instigator: Some(instigator),
                        },
                    });
                }
            }
        }
        Scenario::MultiExecution => {
            write_command(app, actors, order, || EffectCommand::Apply {
                effect: ids.multi_instant,
                instigator: None,
            });
        }
        Scenario::MassDispel => {
            let half = Scenario::batch(actors.len(), 2);
            if iteration.is_multiple_of(2) {
                let query = {
                    let runtime = app.world().resource::<ActorRuntime>();
                    TagQuery::from_tags(runtime.tag_registry(), ["State.Stunned"]).unwrap()
                };
                for &target in &actors[..half] {
                    app.world_mut().write_message(EffectRequest {
                        target,
                        order: order.next_order(),
                        command: EffectCommand::Dispel {
                            query: query.clone(),
                        },
                    });
                }
            } else {
                for &target in &actors[..half] {
                    app.world_mut().write_message(EffectRequest {
                        target,
                        order: order.next_order(),
                        command: EffectCommand::Apply {
                            effect: ids.dispellable,
                            instigator: None,
                        },
                    });
                }
            }
        }
        Scenario::ComponentReinsert => {
            let batch = Scenario::batch(actors.len(), 10);
            let start = (iteration * batch) % actors.len();
            for offset in 0..batch {
                let target = actors[(start + offset) % actors.len()];
                app.world_mut()
                    .resource_mut::<PerfQueues>()
                    .reinsert
                    .push(target);
                app.world_mut().write_message(EffectRequest {
                    target,
                    order: order.next_order(),
                    command: EffectCommand::Apply {
                        effect: ids.gear,
                        instigator: None,
                    },
                });
            }
        }
    }
}

fn accumulate_stats(total: &mut EffectPerfStats, sample: &EffectPerfStats) {
    total.lifecycle_ns = total.lifecycle_ns.saturating_add(sample.lifecycle_ns);
    total.deadline_ns = total.deadline_ns.saturating_add(sample.deadline_ns);
    total.request_sort_ns = total.request_sort_ns.saturating_add(sample.request_sort_ns);
    total.validation_ns = total.validation_ns.saturating_add(sample.validation_ns);
    total.application_ns = total.application_ns.saturating_add(sample.application_ns);
    total.removal_ns = total.removal_ns.saturating_add(sample.removal_ns);
    total.execution_ns = total.execution_ns.saturating_add(sample.execution_ns);
    total.permission_ns = total.permission_ns.saturating_add(sample.permission_ns);
    total.compact_ns = total.compact_ns.saturating_add(sample.compact_ns);
    total.settlement_ns = total.settlement_ns.saturating_add(sample.settlement_ns);
}

struct Row {
    scenario: &'static str,
    samples: usize,
    p50_us: f64,
    p95_us: f64,
    p99_us: f64,
    calls_per_tick: f64,
    bytes_per_tick: f64,
    metrics: Metrics,
    phases: EffectPerfStats,
}

fn run_scenario(scenario: Scenario, actors: usize, samples: usize) -> Row {
    let samples = scenario.measured_samples(samples);
    let (mut app, entities, ids, mut order) = spawn_app(actors);
    let mut scenario_state = ScenarioState::default();
    setup_scenario(
        scenario,
        &mut app,
        &entities,
        &ids,
        &mut order,
        &mut scenario_state,
    );

    let mut durations = Vec::with_capacity(samples);
    let mut total_calls = 0u128;
    let mut total_bytes = 0u128;
    let mut metrics = Metrics::default();
    let mut phases = EffectPerfStats::default();
    for iteration in 0..(WARMUP + samples) {
        stage_sample(
            scenario,
            iteration,
            &mut app,
            &entities,
            &ids,
            &mut order,
            &mut scenario_state,
        );
        let (elapsed, calls, bytes) = measured_tick(&mut app);
        if iteration >= WARMUP {
            durations.push(elapsed);
            total_calls += u128::from(calls);
            total_bytes += u128::from(bytes);
            let snapshot = inspect(&app);
            accumulate_stats(&mut phases, app.world().resource::<EffectPerfStats>());
            if let Some(expected) = scenario.expected_active(actors, iteration) {
                assert_eq!(
                    snapshot.active_effects,
                    expected,
                    "{} active effect invariant at iteration {iteration}",
                    scenario.name()
                );
            }
            metrics.observe(&snapshot);
        }
    }
    durations.sort_unstable();
    Row {
        scenario: scenario.name(),
        samples,
        p50_us: percentile_us(&durations, 50),
        p95_us: percentile_us(&durations, 95),
        p99_us: percentile_us(&durations, 99),
        calls_per_tick: total_calls as f64 / samples as f64,
        bytes_per_tick: total_bytes as f64 / samples as f64,
        metrics,
        phases,
    }
}

fn phase_us(total_ns: u64, samples: usize) -> f64 {
    total_ns as f64 / 1_000.0 / samples as f64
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
        "scenario,actors,samples,p50_us,p95_us,p99_us,allocs_per_tick,alloc_bytes_per_tick,active_effects,modifier_sources,effect_storage_bytes,pending_deadlines,stale_deadlines,lifecycle_us,deadline_us,request_sort_us,validation_us,application_us,removal_us,execution_us,permission_us,compact_us,settlement_us"
    );
    for scenario in Scenario::ALL {
        let row = run_scenario(scenario, actors, samples);
        println!(
            "{},{actors},{},{:.2},{:.2},{:.2},{:.2},{:.2},{},{},{},{},{},{:.3},{:.3},{:.3},{:.3},{:.3},{:.3},{:.3},{:.3},{:.3},{:.3}",
            row.scenario,
            row.samples,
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
            phase_us(row.phases.lifecycle_ns, row.samples),
            phase_us(row.phases.deadline_ns, row.samples),
            phase_us(row.phases.request_sort_ns, row.samples),
            phase_us(row.phases.validation_ns, row.samples),
            phase_us(row.phases.application_ns, row.samples),
            phase_us(row.phases.removal_ns, row.samples),
            phase_us(row.phases.execution_ns, row.samples),
            phase_us(row.phases.permission_ns, row.samples),
            phase_us(row.phases.compact_ns, row.samples),
            phase_us(row.phases.settlement_ns, row.samples),
        );
    }
}
