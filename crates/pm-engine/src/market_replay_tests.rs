//! Independent fixture folds, immutable context and exact raw evidence on replay.
use super::*;
use crate::markets::{Event, Record};
fn fixture() -> serde_json::Value {
    serde_json::from_str(include_str!("../../../fixtures/market_v1.json")).unwrap()
}
fn with_clock() -> (Directory, Engine) {
    let (dir, mut engine, _) = private_prepared();
    for row in fixture()["clock_records"].as_array().unwrap() {
        engine
            .record_clock(serde_json::from_value(row["clock"].clone()).unwrap())
            .unwrap();
    }
    (dir, engine)
}
fn persist(engine: &mut Engine, row: &serde_json::Value) {
    let record: Record = serde_json::from_value(row.clone()).unwrap();
    if let Event::Round {
        generation,
        observation,
        ..
    } = &record.market
    {
        let raw = fixture()["bodies"][hex::encode(observation.sha256)]
            .as_str()
            .unwrap()
            .as_bytes()
            .to_vec();
        market_raw::persist(
            &engine.directory,
            *generation,
            &pm_feeds::MarketRead {
                observation: observation.clone(),
                raw,
            },
        )
        .unwrap();
    }
    engine.account.apply_market(&record).unwrap();
    append(&mut engine.writer, 13, &record).unwrap();
    commit(&mut engine.writer).unwrap();
}
#[test]
fn independent_market_decisions_and_every_prefix_replay_without_runtime_authority() {
    let (dir, mut engine) = with_clock();
    for row in fixture()["records"].as_array().unwrap() {
        persist(&mut engine, row);
        assert_eq!(
            engine.account.market_ready(),
            row["decision"]["fault"].is_null()
        );
        let expected = engine.account.summary(false).unwrap();
        if row["market"]["event"] == "Check" {
            let mut input: Input = serde_json::from_value(row["market"]["order"].clone()).unwrap();
            assert_eq!(
                engine.account.reserve(&input).is_ok(),
                row["decision"]["last_order"]["allowed"] == true
            );
            input.salt = 3;
            assert!(
                engine.account.reserve(&input).is_err(),
                "decision must bind complete input"
            );
        }
        drop(engine);
        engine = Engine::load(&dir.0).unwrap();
        assert_eq!(engine.account.summary(false).unwrap(), expected);
        assert!(engine.time_lease.is_none());
    }
}
#[test]
fn replay_rejects_forged_decisions_normalization_and_wrong_clock_points() {
    for fault in [
        "decision",
        "normalized",
        "point",
        "generation",
        "extra",
        "raw",
    ] {
        let (dir, mut engine) = with_clock();
        let f = fixture();
        for row in f["records"].as_array().unwrap().iter().take(2) {
            persist(&mut engine, row);
        }
        let mut row = f["records"][2].clone();
        let obs: pm_feeds::MarketObservation =
            serde_json::from_value(row["market"]["observation"].clone()).unwrap();
        let raw = f["bodies"][hex::encode(obs.sha256)]
            .as_str()
            .unwrap()
            .as_bytes()
            .to_vec();
        market_raw::persist(
            &dir.0,
            1,
            &pm_feeds::MarketRead {
                observation: obs.clone(),
                raw,
            },
        )
        .unwrap();
        match fault {
            "decision" => row["decision"]["fault"] = json!("Closed"),
            "normalized" => row["market"]["observation"]["data"]["tick_pips"] = json!(100),
            "point" => row["market"]["point"]["elapsed_ns"] = json!(1),
            "generation" => row["market"]["generation"] = json!(2),
            "extra" => row["market"]["unchecked"] = json!(true),
            _ => fs::write(
                dir.0
                    .join("evidence")
                    .join(format!("{}.bin", hex::encode(obs.sha256))),
                b"wrong",
            )
            .unwrap(),
        }
        append(&mut engine.writer, 13, &row).unwrap();
        commit(&mut engine.writer).unwrap();
        drop(engine);
        assert!(Engine::load(&dir.0).is_err(), "{fault}");
    }
}
#[test]
fn beginning_a_new_clock_round_cannot_reuse_qualified_metadata() {
    let (_dir, mut engine) = with_clock();
    let f = fixture();
    for row in f["records"].as_array().unwrap().iter().take(4) {
        persist(&mut engine, row);
    }
    assert!(engine.account.market_ready());
    engine
        .record_clock(crate::clocks::Event::Begin {
            at_ns: 1_001_000_000_000,
            generation: 2,
        })
        .unwrap();
    let input: Input = serde_json::from_value(f["records"][3]["market"]["order"].clone()).unwrap();
    assert!(!engine.account.market_ready());
    assert!(engine.account.reserve(&input).is_err());
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&engine.account.summary(false).unwrap()).unwrap()
            ["market"]["gate"],
        "Held"
    );
}
#[test]
fn position_metadata_requires_v3_identity_and_replays_with_its_raw_evidence() {
    for protocol in [2, 3] {
        let (dir, mut engine, _) =
            private_prepared_with_protocol(pm_venue::WalletSigner::Owner, protocol);
        let f = fixture();
        for row in f["clock_records"].as_array().unwrap() {
            engine
                .record_clock(serde_json::from_value(row["clock"].clone()).unwrap())
                .unwrap();
        }
        for row in f["records"].as_array().unwrap().iter().take(2) {
            engine
                .record_market(serde_json::from_value(row["market"].clone()).unwrap())
                .unwrap();
        }
        let binding = engine
            .account
            .primary
            .market
            .as_ref()
            .unwrap()
            .binding
            .clone();
        let old: pm_feeds::MarketObservation =
            serde_json::from_value(f["records"][2]["market"]["observation"].clone()).unwrap();
        let mut raw: serde_json::Value =
            serde_json::from_str(f["bodies"][hex::encode(old.sha256)].as_str().unwrap()).unwrap();
        raw["version"] = json!("v2");
        raw["positionIds"] = json!(["5678", "1234"]);
        // Both ID fields exist; only the V2 field is authoritative.
        raw["clobTokenIds"] = json!("[\"99\",\"100\"]");
        let raw = serde_json::to_vec(&raw).unwrap();
        let observation = pm_feeds::MarketObservation {
            status: 200,
            length: raw.len(),
            sha256: pm_codec::sha256(&raw),
            data: Some(pm_feeds::parse_market(&raw, &binding).unwrap()),
            fault: None,
        };
        market_raw::persist(
            &dir.0,
            1,
            &pm_feeds::MarketRead {
                observation: observation.clone(),
                raw,
            },
        )
        .unwrap();
        engine
            .record_market(Event::Round {
                generation: 1,
                observation,
                point: Some(engine.account.clock.as_ref().unwrap().last_point()),
            })
            .unwrap();
        engine
            .record_market(serde_json::from_value(f["records"][3]["market"].clone()).unwrap())
            .unwrap();
        let mut input: Input =
            serde_json::from_value(f["records"][3]["market"]["order"].clone()).unwrap();
        assert_eq!(engine.account.reserve(&input).is_ok(), protocol == 3);
        let summary = engine.account.summary(false).unwrap();
        drop(engine);
        let mut engine = Engine::load(&dir.0).unwrap();
        assert_eq!(engine.account.summary(false).unwrap(), summary);
        assert!(engine.time_lease.is_none());
        if protocol == 3 {
            input.order_type = "FAK".into();
            input.expiration = 0;
            engine
                .record_market(Event::Check {
                    generation: 1,
                    clock_generation: 1,
                    point: Some(engine.account.clock.as_ref().unwrap().last_point()),
                    order: Some(input.clone()),
                })
                .unwrap();
            assert!(engine.account.reserve(&input).is_err());
            assert_eq!(
                engine
                    .account
                    .primary
                    .market
                    .as_ref()
                    .unwrap()
                    .last_order
                    .as_ref()
                    .unwrap()
                    .reason
                    .as_deref(),
                Some("CollateralBudgetUnsupported")
            );
        }
    }
}
