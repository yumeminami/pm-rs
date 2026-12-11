//! Job: Define journal admission, draining and lookup schedules.
//! Why: Each run needs a record of the settings that governed quoting.
//! Guarantees: The shell receives frame counts and millisecond intervals.
//! Failure: Invalid bounds or intervals prevent startup.
//! Rejected: Hard-coded settings in the writer and reconciliation tasks.
//! Design: DESIGN.md sections 14.4 and 14.6

use crate::error::{LoopError, Result};

use crate::{latest::MonoNs, ledger::ZombiePolicy};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JournalChannelConfig {
    pub capacity_frames: u32,
    pub high_watermark_frames: u32,
    pub low_watermark_frames: u32,
    pub cancel_reserve_frames: u32,
    pub high_watermark_age_ms: u64,
}
/// Background drift sweep only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReconcileConfig {
    pub rest_interval_ms: u64,
}
/// Immediate lookup by hash with bounded retries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnknownLookupConfig {
    pub retry_interval_ms: u64,
    pub max_attempts: u32,
    /// Shared hash lookup cap across all unknown orders, including a 1,000-hash ambiguous cancel batch.
    pub max_lookups_per_sec: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoopShellConfig {
    pub journal_channel: JournalChannelConfig,
    pub reconcile: ReconcileConfig,
    pub unknown_lookup: UnknownLookupConfig,
}
/// Design assumption pending acceptance.
pub const START_CAPACITY_FRAMES: u32 = 16_384;
/// Accepted by Dali on 2026-12-11.
pub const START_HIGH_WATERMARK_FRAMES: u32 = 10_000;
/// Design assumption pending acceptance.
pub const START_LOW_WATERMARK_FRAMES: u32 = 5_000;
/// Design assumption pending acceptance.
pub const START_CANCEL_RESERVE_FRAMES: u32 = 256;
/// Accepted by Dali on 2026-12-11.
pub const START_HIGH_WATERMARK_AGE_MS: u64 = 1_000;
/// Accepted by Dali on 2026-12-11.
pub const START_REST_RECONCILE_INTERVAL_MS: u64 = 10_000;
/// Design assumption pending acceptance.
pub const START_UNKNOWN_RETRY_INTERVAL_MS: u64 = 250;
/// Design assumption pending acceptance.
pub const START_UNKNOWN_MAX_ATTEMPTS: u32 = 8;
/// Configurable default (assumption) for the shared hash lookup rate.
pub const START_UNKNOWN_MAX_LOOKUPS_PER_SEC: u32 = 20;
impl LoopShellConfig {
    pub fn starting() -> Self {
        Self {
            journal_channel: JournalChannelConfig {
                capacity_frames: START_CAPACITY_FRAMES,
                high_watermark_frames: START_HIGH_WATERMARK_FRAMES,
                low_watermark_frames: START_LOW_WATERMARK_FRAMES,
                cancel_reserve_frames: START_CANCEL_RESERVE_FRAMES,
                high_watermark_age_ms: START_HIGH_WATERMARK_AGE_MS,
            },
            reconcile: ReconcileConfig {
                rest_interval_ms: START_REST_RECONCILE_INTERVAL_MS,
            },
            unknown_lookup: UnknownLookupConfig {
                retry_interval_ms: START_UNKNOWN_RETRY_INTERVAL_MS,
                max_attempts: START_UNKNOWN_MAX_ATTEMPTS,
                max_lookups_per_sec: START_UNKNOWN_MAX_LOOKUPS_PER_SEC,
            },
        }
    }
    /// The high watermark plus the cancel reserve must be strictly below capacity.
    pub fn validate(&self, zombie: &ZombiePolicy) -> Result<()> {
        let c = &self.journal_channel;
        let reserved_depth = c
            .high_watermark_frames
            .checked_add(c.cancel_reserve_frames)
            .ok_or(LoopError::Invalid("channel depth overflow"))?;
        if c.low_watermark_frames == 0
            || c.low_watermark_frames >= c.high_watermark_frames
            || c.high_watermark_frames >= c.capacity_frames
            || c.cancel_reserve_frames == 0
            || reserved_depth >= c.capacity_frames
            || c.high_watermark_age_ms == 0
            || c.high_watermark_age_ms >= zombie.after_ms()
            || self.reconcile.rest_interval_ms == 0
            || self.unknown_lookup.retry_interval_ms == 0
            || self.unknown_lookup.max_attempts == 0
            || self.unknown_lookup.max_lookups_per_sec == 0
        {
            return Err(LoopError::Invalid("invalid shell configuration"));
        }
        Ok(())
    }
}
/// INFO fields logged at startup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConfigInfo {
    pub capacity_frames: u32,
    pub high_watermark_frames: u32,
    pub low_watermark_frames: u32,
    pub cancel_reserve_frames: u32,
    pub high_watermark_age_ms: u64,
    pub rest_interval_ms: u64,
    pub retry_interval_ms: u64,
    pub max_attempts: u32,
    pub max_lookups_per_sec: u32,
}
pub fn config_info(config: &LoopShellConfig) -> Result<ConfigInfo> {
    Ok(ConfigInfo {
        capacity_frames: config.journal_channel.capacity_frames,
        high_watermark_frames: config.journal_channel.high_watermark_frames,
        low_watermark_frames: config.journal_channel.low_watermark_frames,
        cancel_reserve_frames: config.journal_channel.cancel_reserve_frames,
        high_watermark_age_ms: config.journal_channel.high_watermark_age_ms,
        rest_interval_ms: config.reconcile.rest_interval_ms,
        retry_interval_ms: config.unknown_lookup.retry_interval_ms,
        max_attempts: config.unknown_lookup.max_attempts,
        max_lookups_per_sec: config.unknown_lookup.max_lookups_per_sec,
    })
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelState {
    Open,
    Draining,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameClass {
    /// Cancel records and their VenueReply records can use the reserve.
    Cancel,
    /// All other records.
    Other,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LookupStep {
    QueryNow,
    WaitMs(u64),
    Exhausted,
}
/// Uses caller time. Open drains at or above the high depth or age limit.
/// Reopen only at or below low depth and below the age limit.
/// While draining, pull quotes, place nothing new and never drop a frame.
pub fn channel_state(
    _prev: ChannelState,
    _depth: u32,
    _oldest_enqueued: Option<MonoNs>,
    _now: MonoNs,
    _cfg: &JournalChannelConfig,
) -> Result<ChannelState> {
    Err(LoopError::Unimplemented("config::channel_state"))
}
/// Admit Other below capacity minus cancel reserve, and Cancel below capacity.
pub fn admit(_depth: u32, _class: FrameClass, _cfg: &JournalChannelConfig) -> Result<bool> {
    Err(LoopError::Unimplemented("config::admit"))
}
/// Query Unknown immediately by hash with bounded retries, independently of periodic sweeps.
/// Exhausted moves the order to UnknownHeld.
pub fn lookup_step(
    _cfg: &UnknownLookupConfig,
    _attempts: u32,
    _last_attempt: Option<MonoNs>,
    _now: MonoNs,
) -> Result<LookupStep> {
    Err(LoopError::Unimplemented("config::lookup_step"))
}
