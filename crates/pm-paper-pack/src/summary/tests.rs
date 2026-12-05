//! Exercise JSON and Markdown publication with valid and drifting controls.
#![allow(clippy::indexing_slicing, clippy::unwrap_used)]
use super::*;
use crate::wire::{
    event::OutcomeId,
    record::{AccountVariant as WireVariant, Fill, GateFailure},
};
use pm_strategy::{account::Status, strategies, StrategyId};

fn pack() -> Pack {
    Pack::new(
        ["S002", "S019", "S034", "S035", "S066"]
            .into_iter()
            .map(|id| {
                let mut account = Account::new(StrategyId(id), 100_000_000, 1000, None).unwrap();
                if id == "S019" {
                    account
                        .recover(&pm_strategy::Record {
                            strategy_id: account.id(),
                            variant: AccountVariant::Primary,
                            at_ms: 0,
                            window: None,
                            kind: pm_strategy::account::RecordKind::Status {
                                status: Status::PaperPaused,
                                reason: "paper_stop",
                            },
                        })
                        .unwrap();
                }
                (strategies::by_id(id).unwrap(), account)
            })
            .collect(),
    )
    .unwrap()
}

fn fact(evidence: &mut Evidence, id: &str, kind: RecordKind) {
    evidence.fact(
        &format!("accounts/{id}"),
        &Fact {
            at_ms: 301_000,
            seq: 0,
            body: Body::Record {
                id: id.into(),
                variant: WireVariant::Primary,
                window: Some(
                    WindowId {
                        asset: Asset::Btc,
                        t0_s: 0,
                        len_s: 300,
                    }
                    .into(),
                ),
                kind,
                decision_hash: None,
            },
        },
    );
}

fn fill(price_pips: u32, lock: bool, maker: bool) -> RecordKind {
    RecordKind::Fill {
        up: OutcomeId(1),
        down: OutcomeId(2),
        lock,
        maker,
        levels: vec![Fill {
            token: OutcomeId(1),
            price_pips,
            shares_micros: 5_000_000,
            cost_micros: 100_000,
            fee_micros: 0,
            edge_ppm: None,
            gate_pass: false,
        }],
        decision_at_ms: 300_000,
        fill_at_ms: 301_000,
        avg_price_ppm: None,
        fee_micros: 0,
        shares_filled_micros: 5_000_000,
    }
}

fn report(test: &str, evidence: &Evidence) -> (Value, String) {
    let path = std::env::temp_dir().join(format!("paper-summary-{}-{test}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let state = Process {
        at_ms: 301_000,
        started_at_ms: 0,
        stop_reason: Some("eof"),
        mode: "replay",
        runtime: "test",
    };
    publish(
        &path,
        &pack(),
        evidence,
        &state,
        &Guard::default(),
        Vec::new(),
        &BTreeMap::new(),
    )
    .unwrap();
    let json = serde_json::from_slice(&fs::read(path.join("summary.json")).unwrap()).unwrap();
    let md = fs::read_to_string(path.join("summary.md")).unwrap();
    fs::remove_dir_all(path).unwrap();
    (json, md)
}

fn candidate(report: &Value) -> &Value {
    report["strategies"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "S066")
        .unwrap()
}

#[test]
fn control_mismatch_invalidates_harness_and_downgrades_candidate() {
    let mut evidence = Evidence::default();
    fact(&mut evidence, "S035", fill(9000, false, false));
    let (json, md) = report("mismatch", &evidence);
    assert_eq!(json["harness_valid"], false);
    assert_eq!(
        json["harness_reasons"]["S035"],
        json!(["expected_rejection_got_fill"])
    );
    let row = candidate(&json);
    assert_eq!(row["verdict_ceiling"], "NOT_EVALUABLE");
    assert_eq!(row["verdict_ceiling_reason"], "control_mismatch");
    assert!(md.starts_with("> **HARNESS INVALID"));
}

#[test]
fn matching_enabled_controls_keep_harness_valid() {
    let mut evidence = Evidence::default();
    let mut pair = fill(4400, true, false);
    if let RecordKind::Fill { levels, .. } = &mut pair {
        let mut second = levels.first().unwrap().clone();
        second.token = OutcomeId(2);
        levels.push(second);
    }
    fact(&mut evidence, "S002", pair);
    fact(&mut evidence, "S019", fill(6100, false, true));
    fact(&mut evidence, "S034", fill(300, false, false));
    fact(
        &mut evidence,
        "S035",
        RecordKind::GateReject(GateFailure {
            price_pips: 9000,
            edge_ppm: Some(-4500),
        }),
    );
    fact(&mut evidence, "S018", fill(5000, true, false));
    let (json, md) = report("matching", &evidence);
    assert_eq!(json["harness_valid"], true);
    assert_eq!(json["harness_reasons"], json!({}));
    assert_eq!(candidate(&json)["verdict_ceiling"], "PASS_PAPER");
    assert!(md.starts_with("# Strategy paper pack"));
}
