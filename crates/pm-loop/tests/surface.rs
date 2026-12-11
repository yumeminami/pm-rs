//! Job: Check representative operations on the design surface.
//! Why: A silent success could enable quoting after crossed post-only rejects.
//! Guarantees: An empty ledger has zero exposure. Unfinished operations report their labels.
//! Failure: An unexpected result fails the test and blocks acceptance.
//! Rejected: Using successful placeholders for unfinished operations.
//! Design: DESIGN.md section 14.1

use pm_loop::{
    config::{self, ChannelState, FrameClass, LoopShellConfig},
    error::LoopError,
    fillmodel::{min_n_met, Cell, CellCounts, FillModel, FillTracker},
    latest::MonoNs,
    ledger::{
        CashBucket, DualLedger, Epoch, ExposureView, LedgerConfig, LedgerEvent, LedgerSnapshot,
        OrderRef, RestView, SequencedEvent, ZombiePolicy,
    },
    record::snapshot_coverage_ppm,
    router::{map_cancel_reply, map_place_reply, CancelScope, JournalProvenSet},
};
use pm_types::{InstrumentId, Micros, RunId};
#[test]
fn empty_ledger_rejects_ack_and_has_zero_exposure() -> Result<(), &'static str> {
    let order = OrderRef { hash: [1; 32] };
    let now = MonoNs(1);
    let zombie = ZombiePolicy::new(1500, 80).map_err(|_| "policy")?;
    let mut ledger = DualLedger::new(
        LedgerConfig {
            zombie,
            cash_budget: Micros::new(0),
        },
        Epoch(1),
    )
    .map_err(|_| "ledger")?;
    let instrument = InstrumentId::new([1; 32]).map_err(|_| "instrument")?;
    let rest = RestView {
        listed: vec![],
        looked_up: vec![],
        trades: vec![],
    };
    if !matches!(
        ledger.apply(SequencedEvent {
            seq: 1,
            event: LedgerEvent::Accepted { order }
        }),
        Err(LoopError::Invalid(_))
    ) {
        return Err("ack accepted without preparation");
    }
    let exposure = ledger
        .exposure(instrument, ExposureView::Quote, now)
        .map_err(|_| "exposure")?;
    let report = ledger.reconcile(&rest).map_err(|_| "reconcile")?;
    if exposure.worst_long_micros != 0
        || exposure.worst_short_micros != 0
        || !report.drift.is_empty()
    {
        return Err("empty ledger has exposure or drift");
    }
    Ok(())
}
#[test]
fn router_reports_unimplemented() -> Result<(), &'static str> {
    let run = RunId::new(1).map_err(|_| "run")?;
    let order = OrderRef { hash: [1; 32] };
    let instrument = InstrumentId::new([1; 32]).map_err(|_| "instrument")?;
    let snapshot = LedgerSnapshot {
        buckets: Default::default(),
        cash: CashBucket {
            settled: Micros::new(0),
            inflight: Micros::new(0),
            reserved: Micros::new(0),
        },
        orders: Default::default(),
        applied_seq: 0,
        epoch: Epoch(1),
    };
    if !matches!(
        JournalProvenSet::from_ledger(&snapshot),
        Err(LoopError::Unimplemented(_))
    ) {
        return Err("unexpected result from JournalProvenSet::from_ledger");
    }
    if !matches!(
        CancelScope::new(run, vec![instrument]),
        Err(LoopError::Unimplemented(_))
    ) {
        return Err("unexpected result from CancelScope::new");
    }
    if !matches!(
        map_place_reply(&[order], true, &[]),
        Err(LoopError::Unimplemented(_))
    ) {
        return Err("unexpected result from map_place_reply");
    }
    if !matches!(
        map_cancel_reply(&[order], true, &[], &[]),
        Err(LoopError::Unimplemented(_))
    ) {
        return Err("unexpected result from map_cancel_reply");
    }
    Ok(())
}
#[test]
fn config_reports_unimplemented() -> Result<(), &'static str> {
    let cfg = LoopShellConfig::starting();
    let now = MonoNs(1);
    if !matches!(
        config::channel_state(ChannelState::Open, 0, None, now, &cfg.journal_channel),
        Err(LoopError::Unimplemented(_))
    ) {
        return Err("unexpected result from config::channel_state");
    }
    if !matches!(
        config::admit(0, FrameClass::Other, &cfg.journal_channel),
        Err(LoopError::Unimplemented(_))
    ) {
        return Err("unexpected result from config::admit");
    }
    if !matches!(
        config::lookup_step(&cfg.unknown_lookup, 0, None, now),
        Err(LoopError::Unimplemented(_))
    ) {
        return Err("unexpected result from config::lookup_step");
    }
    Ok(())
}
#[test]
fn fillmodel_reports_unimplemented() -> Result<(), &'static str> {
    let mut tracker = FillTracker::new(FillModel::Conservative);
    let order = OrderRef { hash: [1; 32] };
    if !matches!(
        tracker.cancel_acked(order),
        Err(LoopError::Unimplemented(_))
    ) {
        return Err("unexpected result from tracker.cancel_acked");
    }
    if !matches!(
        min_n_met(
            Cell::First240,
            CellCounts {
                fills: 400,
                windows: 80
            }
        ),
        Err(LoopError::Unimplemented(_))
    ) {
        return Err("unexpected result from min_n_met");
    }
    Ok(())
}
#[test]
fn record_reports_unimplemented() -> Result<(), &'static str> {
    if !matches!(
        snapshot_coverage_ppm(&[], &[], 250),
        Err(LoopError::Unimplemented(_))
    ) {
        return Err("unexpected result from snapshot_coverage_ppm");
    }
    Ok(())
}
