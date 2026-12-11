//! Job: Check construction and validation boundaries.
//! Why: Invalid limits can exhaust journal space or release exposure early.
//! Guarantees: Starting settings fit the accepted policy window.
//! Failure: An unexpected result identifies a broken rule.
//! Rejected: Testing only ordinary input values.
//! Design: DESIGN.md sections 14.4 through 14.6.

use pm_loop::{
    config::LoopShellConfig,
    error::LoopError,
    ledger::{DualLedger, Epoch, LedgerConfig, ZombiePolicy},
    router::RouterConfig,
};
use pm_types::Micros;
#[test]
fn shell_bounds() -> Result<(), &'static str> {
    let zombie = ZombiePolicy::new(1500, 80).map_err(|_| "policy")?;
    let cfg = LoopShellConfig::starting();
    cfg.validate(&zombie).map_err(|_| "starting settings")?;
    let cases: &[fn(&mut LoopShellConfig)] = &[
        |c| c.journal_channel.low_watermark_frames = c.journal_channel.high_watermark_frames,
        |c| c.journal_channel.high_watermark_frames = c.journal_channel.capacity_frames,
        |c| c.journal_channel.cancel_reserve_frames = c.journal_channel.capacity_frames,
        |c| c.journal_channel.cancel_reserve_frames = u32::MAX,
        |c| c.journal_channel.high_watermark_age_ms = 1500,
        |c| c.journal_channel.low_watermark_frames = 0,
        |c| c.journal_channel.high_watermark_frames = 0,
        |c| c.journal_channel.capacity_frames = 0,
        |c| c.journal_channel.cancel_reserve_frames = 0,
        |c| c.journal_channel.high_watermark_age_ms = 0,
        |c| c.reconcile.rest_interval_ms = 0,
        |c| c.unknown_lookup.retry_interval_ms = 0,
        |c| c.unknown_lookup.max_attempts = 0,
        |c| c.unknown_lookup.max_lookups_per_sec = 0,
    ];
    for change in cases {
        let mut invalid = cfg;
        change(&mut invalid);
        if !matches!(invalid.validate(&zombie), Err(LoopError::Invalid(_))) {
            return Err("invalid shell settings accepted");
        }
    }
    let mut boundary = cfg;
    boundary.journal_channel.low_watermark_frames = 1;
    boundary.journal_channel.high_watermark_frames = 2;
    boundary.journal_channel.cancel_reserve_frames = 3;
    boundary.journal_channel.capacity_frames = 5;
    if !matches!(boundary.validate(&zombie), Err(LoopError::Invalid(_))) {
        return Err("high plus reserve at capacity accepted");
    }
    boundary.journal_channel.capacity_frames = 6;
    boundary
        .validate(&zombie)
        .map_err(|_| "one spare frame rejected")
}
#[test]
fn zombie_and_cash_bounds() -> Result<(), &'static str> {
    for (age, percent) in [(1500, 101), (0, 80)] {
        if !matches!(ZombiePolicy::new(age, percent), Err(LoopError::Invalid(_))) {
            return Err("invalid policy accepted");
        }
    }
    let zombie = ZombiePolicy::new(1500, 100).map_err(|_| "full quote release rejected")?;
    if !matches!(
        DualLedger::new(
            LedgerConfig {
                zombie,
                cash_budget: Micros::new(-1)
            },
            Epoch(1)
        ),
        Err(LoopError::Invalid(_))
    ) {
        return Err("negative budget accepted");
    }
    Ok(())
}
#[test]
fn router_limits() -> Result<(), &'static str> {
    for (places, cancels, deadline) in [(0, 1, 1), (16, 1, 1), (1, 1001, 1), (1, 0, 1), (1, 1, 0)] {
        if !matches!(
            RouterConfig::new(0, 0, places, cancels, deadline),
            Err(LoopError::Invalid(_))
        ) {
            return Err("invalid router limits accepted");
        }
    }
    RouterConfig::new(0, 0, 15, 1000, 1).map_err(|_| "batch limits rejected")?;
    Ok(())
}
