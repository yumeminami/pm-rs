//! Job: Check representative operations on the design surface.
//! Why: A silent success could enable quoting after crossed post-only rejects.
//! Guarantees: Every sampled operation must report that its body is absent.
//! Failure: An unexpected result fails the test and blocks acceptance.
//! Rejected: Using successful placeholders for unfinished operations.
//! Design: DESIGN.md section 14.1

use pm_loop::{
    config::{
        config_info, LoopShellConfig, START_HIGH_WATERMARK_AGE_MS, START_HIGH_WATERMARK_FRAMES,
        START_REST_RECONCILE_INTERVAL_MS,
    },
    error::LoopError,
    fillmodel::{markout_ppt, min_n_met, Cell, CellCounts},
    latency::quantiles,
    pricing::{inventory_skew_pips, PricingParams},
    record::{durability, snapshot_coverage_ppm, RecordClass},
    router::{CancelScope, Router, RouterConfig},
};
use pm_types::{Price, Qty, RunId, Side};
#[test]
fn operations_report_unimplemented() -> Result<(), &'static str> {
    let shell = LoopShellConfig::starting();
    if shell.journal_channel.high_watermark_frames != START_HIGH_WATERMARK_FRAMES
        || shell.journal_channel.high_watermark_age_ms != START_HIGH_WATERMARK_AGE_MS
        || shell.reconcile.rest_interval_ms != START_REST_RECONCILE_INTERVAL_MS
    {
        return Err("unexpected starting shell settings");
    }
    if !matches!(shell.validate(), Err(LoopError::Unimplemented(_))) {
        return Err("unexpected result from validate");
    }
    if !matches!(config_info(&shell), Err(LoopError::Unimplemented(_))) {
        return Err("unexpected result from config_info");
    }
    let price = Price::new(1);
    let params = PricingParams {
        tick: price,
        quote_qty: Qty::new(1).map_err(|_| "invalid size")?,
        base_half_spread_pips: 1,
        skew_pips_per_unit: 1,
        skew_unit_micros: 1,
        max_skew_pips: 1,
        aging_widen_pips: 1,
        max_position_micros: 1,
    };
    let config = RouterConfig {
        min_requote_delta_pips: 1,
        throttle_ms: 1,
        max_place_batch: 1,
        max_cancel_batch: 1,
        send_deadline_ms: 1,
    };
    let run = RunId::new(1).map_err(|_| "invalid run")?;
    if !matches!(quantiles(&[1]), Err(LoopError::Unimplemented(_))) {
        return Err("unexpected result from quantiles");
    }
    if !matches!(
        inventory_skew_pips(0, &params),
        Err(LoopError::Unimplemented(_))
    ) {
        return Err("unexpected result from inventory_skew_pips");
    }
    if !matches!(
        markout_ppt(Side::Buy, price, 0),
        Err(LoopError::Unimplemented(_))
    ) {
        return Err("unexpected result from markout_ppt");
    }
    if !matches!(Router::new(config), Err(LoopError::Unimplemented(_))) {
        return Err("unexpected result from Router::new");
    }
    if !matches!(
        CancelScope::new(run, Vec::new()),
        Err(LoopError::Unimplemented(_))
    ) {
        return Err("unexpected result from CancelScope::new");
    }
    if !matches!(
        durability(RecordClass::OutboundIntent),
        Err(LoopError::Unimplemented(_))
    ) {
        return Err("unexpected result from durability");
    }
    let counts = CellCounts {
        fills: 400,
        windows: 80,
    };
    if !matches!(
        min_n_met(Cell::First240, counts),
        Err(LoopError::Unimplemented(_))
    ) {
        return Err("unexpected result from min_n_met");
    }
    if !matches!(
        snapshot_coverage_ppm(&[], &[], 250),
        Err(LoopError::Unimplemented(_))
    ) {
        return Err("unexpected result from snapshot_coverage_ppm");
    }
    Ok(())
}
