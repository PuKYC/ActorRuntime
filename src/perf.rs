//! Feature-gated attribution of one fixed tick's dispatch time.
//!
//! Build with `perf-sections` to collect; every other build compiles the
//! marks and accumulators away. This is diagnostic only: the marks read a
//! clock around every actor batch and must not be used for a Release latency
//! baseline. On aarch64 the mark uses the virtual counter (19.2 MHz on the
//! benchmark host); elsewhere it uses `Instant`. Parallel dispatch sums
//! worker times, so the parts can exceed the wall clock.

#[cfg(feature = "perf-sections")]
pub use enabled::{Mark, Sections, mark};

#[cfg(not(feature = "perf-sections"))]
pub use disabled::{Mark, Sections, mark};

#[cfg(feature = "perf-sections")]
mod enabled {
    use std::time::Duration;

    /// Measured dispatch phases for one fixed tick. In parallel dispatch,
    /// actor work is summed across workers rather than measured on the wall clock.
    /// `kernel` includes the following six subphases and remaining event/loop
    /// bookkeeping. `kernel - step` is the time outside plusthree itself.
    #[derive(Clone, Copy, Debug, Default)]
    pub struct Sections {
        pub prepare: Duration,
        pub query: Duration,
        pub kernel: Duration,
        pub step: Duration,
        /// Copy and equality check of the active configuration.
        pub config: Duration,
        /// Validation and capture of the kernel's staged effects.
        pub capture: Duration,
        /// Contributor diffs, permission derivation, and patch preparation.
        pub permissions: Duration,
        /// Checks for active states that must fall back, not the kernel call.
        pub fallback: Duration,
        /// Due-timer generation recheck and consumption. In parallel this
        /// measures the worker journal operation, not the later host replay.
        pub timer_consume: Duration,
        pub commit: Duration,
    }

    #[cfg(target_arch = "aarch64")]
    #[derive(Clone, Copy, Debug)]
    pub struct Mark(u64);

    #[cfg(not(target_arch = "aarch64"))]
    #[derive(Clone, Copy, Debug)]
    pub struct Mark(std::time::Instant);

    #[cfg(target_arch = "aarch64")]
    #[inline]
    fn read_counter() -> u64 {
        let value: u64;
        // SAFETY: Linux enables EL0 access to the virtual counter, and reading
        // it has no side effects and no memory dependencies.
        unsafe {
            core::arch::asm!(
                "mrs {}, cntvct_el0",
                out(reg) value,
                options(nomem, nostack, preserves_flags)
            )
        };
        value
    }

    #[cfg(target_arch = "aarch64")]
    mod scale {
        use std::sync::OnceLock;

        /// Nanoseconds per counter tick in 32-bit fixed point.
        pub(super) fn nanos_per_tick() -> u64 {
            static SCALE: OnceLock<u64> = OnceLock::new();
            *SCALE.get_or_init(|| {
                let frequency: u64;
                // SAFETY: CNTFRQ_EL0 is readable from EL0 and constant.
                unsafe {
                    core::arch::asm!(
                        "mrs {}, cntfrq_el0",
                        out(reg) frequency,
                        options(nomem, nostack, preserves_flags)
                    )
                };
                let frequency = if frequency == 0 { 1 } else { frequency };
                ((1_000_000_000u128 << 32) / u128::from(frequency)) as u64
            })
        }

        pub(super) fn nanos(ticks: u64) -> u64 {
            ((u128::from(ticks) * u128::from(nanos_per_tick())) >> 32) as u64
        }
    }

    #[inline]
    pub fn mark() -> Mark {
        #[cfg(target_arch = "aarch64")]
        {
            Mark(read_counter())
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            Mark(std::time::Instant::now())
        }
    }

    impl Mark {
        #[inline]
        fn elapsed(self) -> Duration {
            self.duration_until(mark())
        }

        #[inline]
        fn duration_until(self, end: Self) -> Duration {
            #[cfg(target_arch = "aarch64")]
            {
                Duration::from_nanos(scale::nanos(end.0.wrapping_sub(self.0)))
            }
            #[cfg(not(target_arch = "aarch64"))]
            {
                end.0.saturating_duration_since(self.0)
            }
        }

        #[inline]
        fn record(self, total: &mut Duration) -> Self {
            let end = mark();
            *total += self.duration_until(end);
            end
        }
    }

    impl Sections {
        #[inline]
        pub fn add_prepare(&mut self, mark: Mark) {
            self.prepare += mark.elapsed();
        }

        #[inline]
        pub fn add_query(&mut self, mark: Mark) {
            self.query += mark.elapsed();
        }

        #[inline]
        pub fn add_kernel(&mut self, mark: Mark) {
            self.kernel += mark.elapsed();
        }

        #[inline]
        pub fn add_step(&mut self, mark: Mark) -> Mark {
            mark.record(&mut self.step)
        }

        #[inline]
        pub fn add_config(&mut self, mark: Mark) -> Mark {
            mark.record(&mut self.config)
        }

        #[inline]
        pub fn add_capture(&mut self, mark: Mark) -> Mark {
            mark.record(&mut self.capture)
        }

        #[inline]
        pub fn add_permissions(&mut self, mark: Mark) {
            self.permissions += mark.elapsed();
        }

        #[inline]
        pub fn add_fallback(&mut self, mark: Mark) {
            self.fallback += mark.elapsed();
        }

        #[inline]
        pub fn add_timer_consume(&mut self, mark: Mark) {
            self.timer_consume += mark.elapsed();
        }

        #[inline]
        pub fn add_commit(&mut self, mark: Mark) {
            self.commit += mark.elapsed();
        }

        /// Merge another accumulator, e.g. one worker's share.
        pub fn add(&mut self, other: &Sections) {
            self.prepare += other.prepare;
            self.query += other.query;
            self.kernel += other.kernel;
            self.step += other.step;
            self.config += other.config;
            self.capture += other.capture;
            self.permissions += other.permissions;
            self.fallback += other.fallback;
            self.timer_consume += other.timer_consume;
            self.commit += other.commit;
        }
    }
}

#[cfg(not(feature = "perf-sections"))]
mod disabled {
    /// Empty when `perf-sections` is off; the methods are inlined no-ops.
    #[derive(Clone, Copy, Debug, Default)]
    pub struct Sections {}

    #[derive(Clone, Copy, Debug)]
    pub struct Mark;

    #[inline]
    pub fn mark() -> Mark {
        Mark
    }

    impl Sections {
        #[inline]
        pub fn add_prepare(&mut self, _mark: Mark) {}

        #[inline]
        pub fn add_query(&mut self, _mark: Mark) {}

        #[inline]
        pub fn add_kernel(&mut self, _mark: Mark) {}

        #[inline]
        pub fn add_step(&mut self, mark: Mark) -> Mark {
            mark
        }

        #[inline]
        pub fn add_config(&mut self, mark: Mark) -> Mark {
            mark
        }

        #[inline]
        pub fn add_capture(&mut self, mark: Mark) -> Mark {
            mark
        }

        #[inline]
        pub fn add_permissions(&mut self, _mark: Mark) {}

        #[inline]
        pub fn add_fallback(&mut self, _mark: Mark) {}

        #[inline]
        pub fn add_timer_consume(&mut self, _mark: Mark) {}

        #[inline]
        pub fn add_commit(&mut self, _mark: Mark) {}

        #[inline]
        pub fn add(&mut self, _other: &Sections) {}
    }
}
