//! Job: Define journal watermarks and the reconciliation interval.
//! Why: Each run needs a record of the settings that governed quoting.
//! Guarantees: The shell receives frame counts and millisecond intervals.
//! Failure: Validation and startup reporting return errors until implemented.
//! Rejected: Hard-coded settings in the writer and reconciliation tasks.
//! Design: DESIGN.md sections 14.4 and 14.6

use crate::error::{LoopError, Result};

/// Ordered channel to the journal writer. At either watermark the loop pulls
/// quotes and stops placing while the channel drains. No frames are dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JournalChannelConfig {
    /// Queued frame count that triggers draining.
    pub high_watermark_frames: u32,
    /// Oldest queued frame age that triggers draining.
    pub high_watermark_age_ms: u64,
}

/// Low-priority REST reconciliation settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReconcileConfig {
    /// Period between reconciliations in milliseconds.
    pub rest_interval_ms: u64,
}

/// Settings the core defines and validates for the program shell to read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoopShellConfig {
    /// Ordered journal channel watermarks.
    pub journal_channel: JournalChannelConfig,
    /// Low-priority reconciliation schedule.
    pub reconcile: ReconcileConfig,
}

/// Starting frame count accepted by Dali on 2026-12-11. Revisit with measured data.
pub const START_HIGH_WATERMARK_FRAMES: u32 = 10_000;
/// Starting age accepted by Dali on 2026-12-11. Revisit with measured data.
pub const START_HIGH_WATERMARK_AGE_MS: u64 = 1_000;
/// Starting interval accepted by Dali on 2026-12-11. Revisit with measured data.
pub const START_REST_RECONCILE_INTERVAL_MS: u64 = 10_000;

impl LoopShellConfig {
    /// Use the accepted starting values.
    pub fn starting() -> Self {
        Self {
            journal_channel: JournalChannelConfig {
                high_watermark_frames: START_HIGH_WATERMARK_FRAMES,
                high_watermark_age_ms: START_HIGH_WATERMARK_AGE_MS,
            },
            reconcile: ReconcileConfig {
                rest_interval_ms: START_REST_RECONCILE_INTERVAL_MS,
            },
        }
    }

    /// Rejects a zero watermark or a zero interval.
    pub fn validate(&self) -> Result<()> {
        Err(LoopError::Unimplemented("config::validate"))
    }
}

/// INFO fields logged once at startup to record the settings in force.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConfigInfo {
    /// Queued frame count watermark.
    pub high_watermark_frames: u32,
    /// Oldest queued frame age watermark in milliseconds.
    pub high_watermark_age_ms: u64,
    /// REST reconciliation period in milliseconds.
    pub rest_interval_ms: u64,
}

/// Supply the startup INFO fields to the shell.
pub fn config_info(_config: &LoopShellConfig) -> Result<ConfigInfo> {
    Err(LoopError::Unimplemented("config::config_info"))
}
