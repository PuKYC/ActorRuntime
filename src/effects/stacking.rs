//! Effect lifecycle policies and stacking configuration.

/// How long an effect lives.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DurationPolicy {
    /// Execute immediately and do not keep a runtime instance.
    Instant,
    /// Live for a fixed number of scheduler ticks.
    Duration { ticks: u64 },
    /// Live until explicitly removed or cleaned up.
    Infinite,
}

/// How a failed periodic execution affects the active instance.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PeriodFailurePolicy {
    /// Emit a rejection and remove the active instance.
    #[default]
    Remove,
    /// Emit a rejection, skip the failed execution, and continue scheduling.
    SkipAndContinue,
}

/// Optional periodic execution cadence for an active effect.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PeriodPolicy {
    pub ticks: u64,
    /// Execute once at application time in addition to scheduled periods.
    pub execute_on_apply: bool,
    /// What to do when a scheduled periodic execution is rejected.
    pub failure_policy: PeriodFailurePolicy,
}

/// How another application of the same definition interacts with a live one.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StackingPolicy {
    /// Always create a separate instance.
    Independent,
    /// Refresh the existing instance's expiry without resetting its period.
    Refresh,
    /// Remove matching old instances, then apply a fresh instance.
    Replace,
    /// Increase the stack count of an existing instance up to `max_stacks`.
    Stack {
        max_stacks: u16,
        refresh_duration: bool,
    },
}

/// Which live effects a stacking policy considers when looking for a match.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum StackScope {
    /// Match by definition on the target regardless of instigator.
    #[default]
    ByTarget,
    /// Match by definition and instigator on the target.
    ByInstigator,
}

/// Policy for removing an active effect when a lifecycle condition occurs.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RemovalPolicy {
    Keep,
    #[default]
    Remove,
}

/// Cleanup configuration for lifecycle events outside explicit commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EffectCleanup {
    pub on_death: RemovalPolicy,
    pub on_instigator_lost: RemovalPolicy,
}

impl Default for EffectCleanup {
    fn default() -> Self {
        Self {
            on_death: RemovalPolicy::Remove,
            on_instigator_lost: RemovalPolicy::Remove,
        }
    }
}
