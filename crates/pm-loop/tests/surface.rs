//! Job: Check representative operations on the design surface.
//! Why: A silent success could enable quoting after crossed post-only rejects.
//! Guarantees: Every sampled operation must report that its body is absent.
//! Failure: An unexpected result fails the test and blocks acceptance.
//! Rejected: Using successful placeholders for unfinished operations.
//! Design: DESIGN.md section 14.1

use pm_loop::{
    config::{self, ChannelState, FrameClass, LoopShellConfig},
    error::LoopError,
    fillmodel::{min_n_met, Cell, CellCounts, FillModel, FillTracker},
    latest::MonoNs,
    ledger::{
        DualLedger, Epoch, ExposureView, LedgerConfig, LedgerEvent, OrderRef, RestView,
        SequencedEvent, ZombiePolicy,
    },
    record::snapshot_coverage_ppm,
    router::{map_cancel_reply, map_place_reply, CancelScope},
};
use pm_types::{InstrumentId, Micros, RunId};
#[test]
fn operations_report_unimplemented() -> Result<(), &'static str> {
    let cfg = LoopShellConfig::starting();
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
    let run = RunId::new(1).map_err(|_| "run")?;
    let rest = RestView {
        listed: vec![],
        looked_up: vec![],
        trades: vec![],
    };
    let mut tracker = FillTracker::new(FillModel::Conservative);
    if !matches!(
        ledger.apply(SequencedEvent {
            seq: 1,
            event: LedgerEvent::Accepted { order }
        }),
        Err(LoopError::Unimplemented(_))
    ) {
        return Err("unexpected result from ledger.apply");
    }
    if !matches!(
        ledger.exposure(instrument, ExposureView::Quote, now),
        Err(LoopError::Unimplemented(_))
    ) {
        return Err("unexpected result from ledger.exposure");
    }
    if !matches!(ledger.reconcile(&rest), Err(LoopError::Unimplemented(_))) {
        return Err("unexpected result from ledger.reconcile");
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
    if !matches!(
        snapshot_coverage_ppm(&[], &[], 250),
        Err(LoopError::Unimplemented(_))
    ) {
        return Err("unexpected result from snapshot_coverage_ppm");
    }
    Ok(())
}
