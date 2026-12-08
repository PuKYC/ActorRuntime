//! Local fixed-tick benchmark. Input messages and workload resets are prepared
//! outside the measured interval; the real Bevy dispatcher runs inside it.
//! The opt-in CSV counts measured ticks that submitted worker tasks, not
//! the number of threads that ran those tasks.

use std::{
    env, fs,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[cfg(feature = "perf-sections")]
use actor_runtime::DispatchSections;
use actor_runtime::{
    ActorDispatchMode, ActorEffects, ActorEvent, ActorInstance, ActorMessage, ActorOrder,
    ActorRuntimePlugin, CallbackRegistry, CapabilityMessage, CapabilityUpdate, PermissionSource,
    RuntimeSettings, SourceToken, load_actor_runtime, spawn_actor,
};
#[cfg(all(feature = "parallel-dispatch", not(target_arch = "wasm32")))]
use bevy::tasks::{ComputeTaskPool, TaskPoolBuilder};
use bevy::{
    app::FixedUpdate,
    ecs::{message::Messages, schedule::SingleThreadedExecutor},
    prelude::{App, Entity},
};

const STEP: Duration = Duration::from_millis(10);
const WARMUP: usize = 30;
const TOKEN: SourceToken = SourceToken(1);
const USAGE: &str = concat!(
    "usage: perf <idle|move|combo|revoke|timers> <actors> <addressed> <samples> [manifest] ",
    "[--dispatch serial|parallel] [--workers N] [--min-actors N] ",
    "[--executor default|single] [--sections]\n",
    "dispatch defaults to serial; --min-actors applies only to parallel (default 64).\n",
    "--executor single fixes the outer FixedUpdate executor for both dispatch modes.\n",
    "--sections appends diagnostic microseconds per tick, including a settle breakdown.\n",
    "Requires --features perf-sections; do not use this build for latency.\n",
);

#[derive(Clone, Copy)]
enum Case {
    Idle,
    Move,
    Combo,
    Revoke,
    Timers,
}

impl Case {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "idle" => Self::Idle,
            "move" => Self::Move,
            "combo" => Self::Combo,
            "revoke" => Self::Revoke,
            "timers" => Self::Timers,
            _ => return None,
        })
    }

    fn per_actor(self) -> (usize, usize, usize, usize) {
        // Capability messages, ordinary messages, live firings, expected effects.
        match self {
            Self::Idle => (0, 0, 0, 0),
            Self::Move => (0, 1, 0, 1),
            Self::Combo => (0, 2, 0, 2),
            Self::Revoke => (1, 0, 0, 2),
            Self::Timers => (0, 0, 2, 2),
        }
    }
}

struct WorldBench {
    app: App,
    targets: Vec<Entity>,
    block: PermissionSource,
    arm: ActorEvent,
}

impl WorldBench {
    fn event(&mut self, target: Entity, sequence: u64, event: ActorEvent) {
        self.app
            .world_mut()
            .write_message(ActorMessage {
                target,
                order: ActorOrder {
                    producer: 0,
                    sequence,
                },
                event,
            })
            .expect("ActorMessage is registered");
    }

    fn permission(&mut self, target: Entity, update: CapabilityUpdate) {
        self.app
            .world_mut()
            .write_message(CapabilityMessage {
                target,
                order: ActorOrder {
                    producer: 0,
                    sequence: 0,
                },
                update,
            })
            .expect("CapabilityMessage is registered");
    }

    fn tick(&mut self, measured: bool) -> Sample {
        #[cfg(feature = "perf-alloc")]
        if measured {
            allocation::begin();
        }
        let t = Instant::now();
        self.app.world_mut().run_schedule(FixedUpdate);
        let elapsed = t.elapsed();
        #[cfg(feature = "perf-alloc")]
        let (allocs, bytes) = if measured {
            allocation::finish()
        } else {
            (0, 0)
        };
        let _ = measured;
        // This headless program runs FixedUpdate directly, not Bevy's Main
        // schedule. Advance both double buffers to keep inbox memory bounded.
        let world = self.app.world_mut();
        world.resource_mut::<Messages<ActorMessage>>().update();
        world.resource_mut::<Messages<CapabilityMessage>>().update();
        let out = world.resource::<ActorEffects>();
        assert!(out.diagnostics().is_empty(), "{:?}", out.diagnostics());
        Sample {
            elapsed,
            effects: out.effects().len(),
            used_parallel_tasks: out.parallel_tasks() > 0,
            #[cfg(feature = "perf-sections")]
            sections: out.sections(),
            #[cfg(feature = "perf-alloc")]
            allocs,
            #[cfg(feature = "perf-alloc")]
            bytes,
        }
    }

    fn sample(&mut self, case: Case, index: usize, measured: bool) -> Sample {
        match case {
            Case::Idle => {}
            Case::Move | Case::Combo => {
                for i in 0..self.targets.len() {
                    let target = self.targets[i];
                    if index.is_multiple_of(2) {
                        self.event(target, 0, ActorEvent::Move);
                        if matches!(case, Case::Combo) {
                            self.event(target, 1, ActorEvent::Attack);
                        }
                    } else {
                        self.event(target, 0, ActorEvent::Stop);
                        if matches!(case, Case::Combo) {
                            let action = self
                                .app
                                .world()
                                .get::<ActorInstance>(target)
                                .and_then(ActorInstance::action)
                                .expect("attack active");
                            self.event(target, 1, ActorEvent::ActionFinished(action.instance));
                        }
                    }
                }
            }
            Case::Revoke => {
                for i in 0..self.targets.len() {
                    let target = self.targets[i];
                    self.permission(target, CapabilityUpdate::Remove(TOKEN));
                    self.event(target, 0, ActorEvent::Fly);
                    self.event(target, 1, ActorEvent::Attack);
                }
                assert_eq!(self.tick(false).effects, 2 * self.targets.len());
                for i in 0..self.targets.len() {
                    self.permission(
                        self.targets[i],
                        CapabilityUpdate::Set(TOKEN, self.block.clone()),
                    );
                }
            }
            Case::Timers => {
                for i in 0..self.targets.len() {
                    self.event(self.targets[i], 0, self.arm);
                }
                assert_eq!(self.tick(false).effects, 0); // Arm, then one empty tick.
                assert_eq!(self.tick(false).effects, 0);
            }
        }
        let sample = self.tick(measured);
        assert_eq!(sample.effects, case.per_actor().3 * self.targets.len());
        if matches!(case, Case::Timers) {
            assert_eq!(self.tick(false).effects, 0);
            assert_eq!(self.tick(false).effects, self.targets.len()); // Drain later deadline.
        }
        sample
    }
}

struct Sample {
    elapsed: Duration,
    effects: usize,
    used_parallel_tasks: bool,
    #[cfg(feature = "perf-sections")]
    sections: DispatchSections,
    #[cfg(feature = "perf-alloc")]
    allocs: u64,
    #[cfg(feature = "perf-alloc")]
    bytes: u64,
}

fn percentile(sorted: &[Duration], percent: usize) -> f64 {
    sorted[(sorted.len() * percent).div_ceil(100) - 1].as_secs_f64() * 1_000.0
}

fn linux_rss(key: &str) -> Option<u64> {
    fs::read_to_string("/proc/self/status")
        .ok()?
        .lines()
        .find_map(|line| {
            line.strip_prefix(key)?
                .split_whitespace()
                .next()?
                .parse()
                .ok()
        })
}

fn shuffle(entities: &mut [Entity]) {
    // Fixed seed and order: exercise unsorted enqueue and repeat the same workload.
    let mut x = 0xa284_5f39_704c_d2e1u64;
    for i in (1..entities.len()).rev() {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        entities.swap(i, (x % (i as u64 + 1)) as usize);
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let name = args.next().ok_or(USAGE)?;
    let case = Case::parse(&name).ok_or(USAGE)?;
    let actors: usize = args.next().ok_or(USAGE)?.parse()?;
    let addressed: usize = args.next().ok_or(USAGE)?.parse()?;
    let samples: usize = args.next().ok_or(USAGE)?.parse()?;
    if actors == 0
        || samples == 0
        || addressed > actors
        || (addressed == 0) != matches!(case, Case::Idle)
    {
        return Err(USAGE.into());
    }

    let (mut manifest, mut dispatch, mut workers, mut min_actors) = (None, None, None, None);
    let mut executor = None;
    let mut sections = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--dispatch" if dispatch.is_none() => {
                dispatch = Some(match args.next().as_deref() {
                    Some("serial") => "serial",
                    Some("parallel") => "parallel",
                    _ => return Err(USAGE.into()),
                });
            }
            "--workers" if workers.is_none() => {
                workers = Some(args.next().ok_or(USAGE)?.parse::<NonZeroUsize>()?);
            }
            "--min-actors" if min_actors.is_none() => {
                min_actors = Some(args.next().ok_or(USAGE)?.parse::<usize>()?);
            }
            "--sections" if !sections => sections = true,
            "--executor" if executor.is_none() => {
                executor = Some(match args.next().as_deref() {
                    Some("default") => "default",
                    Some("single") => "single",
                    _ => return Err(USAGE.into()),
                });
            }
            "--" if manifest.is_none() => {
                manifest = Some(PathBuf::from(args.next().ok_or(USAGE)?));
                if args.next().is_some() {
                    return Err(USAGE.into());
                }
            }
            path if manifest.is_none() && !path.starts_with("--") => {
                manifest = Some(PathBuf::from(arg));
            }
            _ => return Err(USAGE.into()),
        }
    }
    let report_dispatch = dispatch.is_some() || workers.is_some() || executor.is_some();
    let report_sections = sections;
    #[cfg(not(feature = "perf-sections"))]
    let report_sections = {
        if report_sections {
            return Err("--sections requires a build with --features perf-sections".into());
        }
        false
    };
    #[cfg(feature = "perf-sections")]
    let mut section_totals = DispatchSections::default();
    let executor = executor.unwrap_or("default");
    let dispatch = dispatch.unwrap_or("serial");
    let parallel = dispatch == "parallel";
    if min_actors.is_some() && !parallel {
        return Err("--min-actors requires --dispatch parallel".into());
    }

    #[cfg(all(feature = "parallel-dispatch", not(target_arch = "wasm32")))]
    let mode = {
        // Initialize the global compute pool before Bevy can pick a default size.
        if let Some(n) = workers {
            let pool = ComputeTaskPool::get_or_init(|| {
                TaskPoolBuilder::new().num_threads(n.get()).build()
            });
            if pool.thread_num() != n.get() {
                return Err("Bevy compute pool does not match --workers".into());
            }
        } else if parallel {
            ComputeTaskPool::get_or_init(|| TaskPoolBuilder::new().build());
        }
        if parallel {
            ActorDispatchMode::Parallel {
                min_actors: min_actors.unwrap_or(64),
            }
        } else {
            ActorDispatchMode::Serial
        }
    };
    #[cfg(not(all(feature = "parallel-dispatch", not(target_arch = "wasm32"))))]
    let mode = {
        if parallel || workers.is_some() {
            return Err(
                "--dispatch parallel and --workers require a native parallel-dispatch build".into(),
            );
        }
        ActorDispatchMode::Serial
    };

    let manifest = manifest
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/demo/manifest.json"));
    let runtime = load_actor_runtime(manifest, &CallbackRegistry::demo())?;
    let bird = runtime
        .archetype_id("bird")
        .ok_or("missing bird archetype")?;
    let block = PermissionSource {
        block_capabilities: ["flight", "attack"]
            .map(|name| runtime.capability_id(name).expect("demo capability"))
            .to_vec(),
        ..Default::default()
    };
    // Payload 4 schedules two 15 ms timers and one 35 ms timer per actor.
    let arm = runtime
        .custom_event("demo.timer", 4)
        .ok_or("missing demo.timer event")?;
    let mut app = App::new();
    app.insert_resource(runtime)
        .insert_resource(mode)
        .insert_resource(RuntimeSettings {
            fixed_timestep: STEP,
            ..Default::default()
        })
        .add_plugins(ActorRuntimePlugin);
    if executor == "single" {
        app.edit_schedule(FixedUpdate, |schedule| {
            schedule.set_executor(SingleThreadedExecutor::new());
        });
    }
    let rss_before = linux_rss("VmRSS:");
    let mut targets = (0..actors)
        .map(|_| spawn_actor(app.world_mut(), bird))
        .collect::<Result<Vec<_>, _>>()?;
    shuffle(&mut targets);
    targets.truncate(addressed);
    let rss_spawned = linux_rss("VmRSS:");
    let mut bench = WorldBench {
        app,
        targets,
        block,
        arm,
    };
    for i in 0..WARMUP {
        bench.sample(case, i, false);
    }
    let mut durations = Vec::with_capacity(samples);
    let mut parallel_ticks = 0;
    #[cfg(feature = "perf-alloc")]
    let (mut calls, mut bytes) = (0, 0);
    for i in 0..samples {
        let sample = bench.sample(case, i + WARMUP, true);
        #[cfg(feature = "perf-sections")]
        section_totals.add(&sample.sections);
        durations.push(sample.elapsed);
        parallel_ticks += usize::from(sample.used_parallel_tasks);
        #[cfg(feature = "perf-alloc")]
        {
            calls += sample.allocs;
            bytes += sample.bytes;
        }
    }
    durations.sort_unstable();
    let (cap, events, timers, effects) = case.per_actor();
    let (p50, p95, p99) = (
        percentile(&durations, 50),
        percentile(&durations, 95),
        percentile(&durations, 99),
    );
    let rss_delta = rss_spawned
        .zip(rss_before)
        .map(|(a, b)| a.saturating_sub(b));
    let field = |value: Option<u64>| value.map_or_else(|| "NA".into(), |n| n.to_string());
    #[cfg(not(feature = "perf-alloc"))]
    let (calls, bytes) = ("NA".to_owned(), "NA".to_owned());
    #[cfg(feature = "perf-alloc")]
    let (calls, bytes) = (
        format!("{:.1}", calls as f64 / samples as f64),
        format!("{:.1}", bytes as f64 / samples as f64),
    );
    let dispatch_header = if report_dispatch {
        ",dispatch,worker_threads,parallel_ticks,executor"
    } else {
        ""
    };
    let sections_header = if report_sections {
        concat!(
            ",prepare_us,query_us,step_us,settle_us,commit_us,other_us",
            ",config_us,capture_us,permissions_us,fallback_us,timer_consume_us,settle_other_us"
        )
    } else {
        ""
    };
    println!(
        "case,actors,addressed,cap_updates,events,timer_fires,effects,samples,p50_ms,p95_ms,p99_ms,rss_spawn_delta_kib,rss_peak_kib,alloc_calls_per_tick,alloc_bytes_per_tick{dispatch_header}{sections_header}"
    );
    let rss_peak = field(linux_rss("VmHWM:"));
    let dispatch_fields = if report_dispatch {
        #[cfg(all(feature = "parallel-dispatch", not(target_arch = "wasm32")))]
        let worker_threads = ComputeTaskPool::try_get().map_or(0, |pool| pool.thread_num());
        #[cfg(not(all(feature = "parallel-dispatch", not(target_arch = "wasm32"))))]
        let worker_threads = 0;
        format!(",{dispatch},{worker_threads},{parallel_ticks},{executor}")
    } else {
        String::new()
    };
    #[cfg(feature = "perf-sections")]
    let sections_fields = if report_sections {
        let per_tick = |value: Duration| value.as_secs_f64() * 1e6 / samples as f64;
        let attributed = section_totals.prepare
            + section_totals.query
            + section_totals.kernel
            + section_totals.commit;
        let elapsed = durations.iter().copied().sum::<Duration>();
        let settle = section_totals.kernel.saturating_sub(section_totals.step);
        let settle_other = settle.saturating_sub(
            section_totals.config
                + section_totals.capture
                + section_totals.permissions
                + section_totals.fallback
                + section_totals.timer_consume,
        );
        // Summed worker durations cannot be subtracted from parallel wall time.
        let other = if parallel_ticks == 0 {
            format!("{:.3}", per_tick(elapsed.saturating_sub(attributed)))
        } else {
            "NA".into()
        };
        format!(
            ",{:.3},{:.3},{:.3},{:.3},{:.3},{other},{:.3},{:.3},{:.3},{:.3},{:.3},{:.3}",
            per_tick(section_totals.prepare),
            per_tick(section_totals.query),
            per_tick(section_totals.step),
            per_tick(settle),
            per_tick(section_totals.commit),
            per_tick(section_totals.config),
            per_tick(section_totals.capture),
            per_tick(section_totals.permissions),
            per_tick(section_totals.fallback),
            per_tick(section_totals.timer_consume),
            per_tick(settle_other),
        )
    } else {
        String::new()
    };
    #[cfg(not(feature = "perf-sections"))]
    let sections_fields = String::new();
    println!(
        "{name},{actors},{addressed},{},{},{},{},{samples},{p50:.6},{p95:.6},{p99:.6},{},{rss_peak},{calls},{bytes}{dispatch_fields}{sections_fields}",
        cap * addressed,
        events * addressed,
        timers * addressed,
        effects * addressed,
        field(rss_delta)
    );
    Ok(())
}

#[cfg(feature = "perf-alloc")]
mod allocation {
    use std::{
        alloc::{GlobalAlloc, Layout, System},
        sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    };

    struct Counting;
    static ENABLED: AtomicBool = AtomicBool::new(false);
    static CALLS: AtomicU64 = AtomicU64::new(0);
    static BYTES: AtomicU64 = AtomicU64::new(0);

    #[global_allocator]
    static ALLOCATOR: Counting = Counting;

    fn record(ptr: *mut u8, size: usize) -> *mut u8 {
        if ENABLED.load(Relaxed) && !ptr.is_null() {
            CALLS.fetch_add(1, Relaxed);
            BYTES.fetch_add(size as u64, Relaxed);
        }
        ptr
    }

    // SAFETY: Each method forwards the allocation contract and parameters
    // to System. Counters do not allocate or access the returned storage.
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            record(unsafe { System.alloc(layout) }, layout.size())
        }
        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            record(unsafe { System.alloc_zeroed(layout) }, layout.size())
        }
        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
            record(unsafe { System.realloc(ptr, layout, size) }, size)
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            unsafe { System.dealloc(ptr, layout) };
        }
    }

    pub(super) fn begin() {
        CALLS.store(0, Relaxed);
        BYTES.store(0, Relaxed);
        ENABLED.store(true, Relaxed);
    }

    pub(super) fn finish() -> (u64, u64) {
        ENABLED.store(false, Relaxed);
        (CALLS.load(Relaxed), BYTES.load(Relaxed))
    }
}
