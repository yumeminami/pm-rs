//! Independent SDK arithmetic/wire and durable accounting prefixes. No live keys.
#![allow(clippy::panic)]
use super::*;
use pm_types::{BuyBudget, Micros, Price, Qty};
use serde_json::Value;

fn vectors() -> Value {
    serde_json::from_str(include_str!(
        "../../../docs/evidence/signing/budget_vectors.json"
    ))
    .unwrap()
}
fn identity(row: &Value) -> crate::identity::Identity {
    crate::identity::Identity::from_json(&serde_json::to_vec(&json!({
        "protocol_version":3,"chain_id":137,"exchange":row["exchange"],
        "signature_type":row["fields"]["signatureType"],"maker":row["fields"]["maker"],
        "signer":row["authorizer"],"wallet_signer":if row["mode"]=="session" {"session_key"} else {"owner"},
        "builder":row["fields"]["builder"],"metadata":row["fields"]["metadata"]
    })).unwrap()).unwrap()
}
fn input(row: &Value) -> Input {
    serde_json::from_value(json!({"id":1,"token":row["fields"]["tokenId"],"side":"BUY",
        "price":"0.43","buy_budget":{"version":1,"cash":"2.20","tick":"0.01"},
        "order_type":row["kind"],"expiration":0,"salt":1,"timestamp_ms":1700000000000u64,
        "cash_fee_cap":100000}))
    .unwrap()
}
fn setup(row: &Value) -> (Directory, Engine) {
    let dir = Directory(std::env::temp_dir().join(format!(
        "pm-budget-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )));
    let identity = identity(row);
    let input = input(row);
    let binding = pm_venue::ClobBinding {
        origin: "http://127.0.0.1:9".into(),
        owner_sha256: pm_codec::sha256(row["envelope"]["owner"].as_str().unwrap().as_bytes()),
    };
    let mut engine = Engine::initialize(
        &dir.0,
        Opening {
            portfolio: None,
            version: if row["mode"] == "session" { 5 } else { 4 },
            cash: 10_000_000,
            token: input.token.clone(),
            tick: "0.01".into(),
            identity: Some(identity),
            clob: Some(binding),
        },
    )
    .unwrap();
    let reservation = engine.account.reserve(&input).unwrap();
    let key: [u8; 32] = hex::decode(
        row["private_key"]
            .as_str()
            .unwrap()
            .trim_start_matches("0x"),
    )
    .unwrap()
    .try_into()
    .unwrap();
    let signer = pm_sign::EoaSigner::new(&key).unwrap();
    let (body, hash, sig) = wire::build_for_owner(
        &input,
        &identity,
        &signer,
        row["envelope"]["owner"].as_str().unwrap(),
    )
    .unwrap();
    let mut expected = row["envelope"].clone();
    expected["postOnly"] = json!(false);
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), expected);
    assert_eq!(format!("0x{}", hex::encode(hash)), row["order_digest"]);
    let prepared = pm_journal::PrivatePrepared::from_intent(
        input.intent().unwrap(),
        &reservation,
        body,
        hash,
        sig,
    )
    .unwrap();
    let receipt = prepared.receipt().clone();
    append(&mut engine.writer, 1, &input).unwrap();
    append(&mut engine.writer, 2, &1u64).unwrap();
    let seq = engine
        .writer
        .append_private_prepared(0, 0, prepared, &reservation)
        .unwrap()
        .seq();
    commit(&mut engine.writer).unwrap();
    engine.account.prepared(input, hash).unwrap();
    engine
        .account
        .execution
        .order_mut(&1)
        .unwrap()
        .prepared_request = Some(pm_venue::RequestBinding::prepared(seq, &receipt));
    (dir, engine)
}
fn reply(engine: &Engine, status: &str, matched: &str) -> Reply {
    let o = &engine.account.execution.orders()[&1];
    let b = engine.account.opening.clob.as_ref().unwrap();
    let body = serde_json::to_vec(&json!({"id":format!("0x{}",hex::encode(o.hash)),"status":status,
        "owner":o.owner_ref,"maker_address":format!("0x{}",hex::encode(o.identity.maker)),"asset_id":o.input.token,
        "side":"BUY","price":"0.43","original_size":"5.1162","size_matched":matched,
        "expiration":"0","order_type":o.input.order_type})).unwrap();
    Reply {
        id: 1,
        method: "GET".into(),
        status: 200,
        error: None,
        auth: Some(pm_venue::ExchangeEvidence {
            operation: pm_venue::Operation::Get,
            order_hash: o.hash,
            provider: b.provider().unwrap(),
            owner_sha256: b.owner_sha256,
            timestamp: 1700000000,
            request: pm_venue::RequestBinding::new(0, &[]),
            response_sha256: pm_codec::sha256(&body),
            response_len: body.len(),
            class: "projected".into(),
        }),
        body,
    }
}
fn execution(engine: &Engine, cash: i64, shares: i64, fee: i64, status: &str) -> RawExecution {
    let o = &engine.account.execution.orders()[&1];
    RawExecution::new(
        serde_json::to_vec(
            &json!({"id":1,"order_hash":format!("0x{}",hex::encode(o.hash)),
        "trade_id":"budget-execution-1","token":o.input.token,"side":"BUY","collateral_micros":cash,
        "quantity_micros":shares,"cash_fee_micros":fee,"share_fee_micros":0,"status":status,
        "source":"direct","evidence_id":"synthetic-budget-receipt"}),
        )
        .unwrap(),
    )
    .unwrap()
}

#[test]
fn budget_arithmetic_matches_unmodified_sdk_and_rejects_unrepresentable_contracts() {
    for r in vectors()["rounding"].as_array().unwrap() {
        let b = BuyBudget::new(
            Micros::from_decimal_str(r["cash"].as_str().unwrap()).unwrap(),
            Price::from_decimal_str(r["price"].as_str().unwrap()).unwrap(),
            Price::from_decimal_str(r["tick"].as_str().unwrap()).unwrap(),
        );
        assert_eq!(b.is_ok(), r["accepted"].as_bool().unwrap(), "{r}");
        if let Ok(b) = b {
            assert_eq!(b.cash().micros(), r["maker"].as_i64().unwrap());
            assert_eq!(b.minimum_shares().micros(), r["taker"].as_i64().unwrap());
        }
    }
    for (cash, p, t) in [
        (0, 4300, 100),
        (-1, 4300, 100),
        (2_200_001, 4300, 100),
        (2_200_000, 4310, 100),
        (2_200_000, 4300, 50),
        (i64::MAX - 5807, 1, 1),
    ] {
        assert!(BuyBudget::new(Micros::new(cash), Price::new(p), Price::new(t)).is_err());
    }
    let b = BuyBudget::new(Micros::new(2_200_000), Price::new(4300), Price::new(100)).unwrap();
    assert_eq!(
        b.cash_limit(Qty::new(5_116_200).unwrap()).unwrap().micros(),
        2_200_000
    );
}

#[test]
fn budget_input_is_explicit_protocol_bound_and_legacy_serialization_is_unchanged() {
    let row = &vectors()["orders"][0];
    let (dir, engine) = setup(row);
    let mut value = serde_json::to_value(input(row)).unwrap();
    for (field, bad) in [
        ("size", json!("5")),
        ("side", json!("SELL")),
        ("order_type", json!("GTD")),
        ("expiration", json!(1)),
    ] {
        let mut altered = value.clone();
        altered[field] = bad;
        assert!(serde_json::from_value::<Input>(altered)
            .unwrap()
            .intent()
            .is_err());
    }
    let budget = input(row).intent().unwrap();
    assert!(pm_venue::PositionLedger::Ctf.check_intent(budget).is_err());
    for version in [0, 2, 255] {
        let mut changed = input(row);
        changed.buy_budget.as_mut().unwrap().version = version;
        assert!(changed.intent().is_err());
    }
    let mut changed = input(row);
    changed.id = 2;
    changed.buy_budget.as_mut().unwrap().tick = "0.001".into();
    assert!(engine.account.reserve(&changed).is_err());
    value.as_object_mut().unwrap().remove("buy_budget");
    value["size"] = json!("5");
    let old: Input = serde_json::from_value(value).unwrap();
    assert!(!serde_json::to_string(&old).unwrap().contains("buy_budget"));
    // Invalid historical inputs can also be committed in policy checks. Their
    // hashes must not drift merely because empty size is now optional on input.
    let mut empty = old.clone();
    empty.size.clear();
    assert_eq!(serde_json::to_value(empty).unwrap()["size"], "");
    assert!(pm_venue::PositionLedger::PositionManager
        .check_intent(old.intent().unwrap())
        .is_err());
    assert!(
        !serde_json::to_string(&crate::model::ExecutionStats::default())
            .unwrap()
            .contains("gross_cash")
    );
    drop(engine);
    assert_eq!(
        Engine::load(&dir.0).unwrap().account.available().unwrap(),
        (7_700_000, 0)
    );
}

#[test]
fn budget_market_minimum_tick_and_journal_reservation_bind_the_same_contract() {
    use pm_types::{InstrumentId, Intent, IntentId, OrderType};
    let b = BuyBudget::new(Micros::new(2_200_000), Price::new(4300), Price::new(100)).unwrap();
    let intent = Intent::buy_budget(
        IntentId::new(1).unwrap(),
        InstrumentId::from_decimal_str("1234").unwrap(),
        b,
        OrderType::Fak,
    )
    .unwrap();
    let mut market = pm_types::MarketMeta {
        instrument: intent.instrument(),
        tick: Price::new(100),
        minimum: Qty::new(5_000_000).unwrap(),
        start_ns: 1_000_000_000,
        end_ns: 300_000_000_000,
        closed_at_ns: None,
        active: true,
        accepting: true,
        order_book: true,
        closed: false,
    };
    let bounds = pm_clock::Bounds {
        lower_ns: 100_000_000_000,
        upper_ns: 100_000_000_000,
    };
    pm_oms::check_market(intent, market, bounds).unwrap();
    market.minimum = Qty::new(5_120_000).unwrap();
    assert_eq!(
        pm_oms::check_market(intent, market, bounds),
        Err(pm_oms::MarketRejection::Size)
    );
    market.minimum = Qty::new(5_000_000).unwrap();
    market.tick = Price::new(10);
    assert_eq!(
        pm_oms::check_market(intent, market, bounds),
        Err(pm_oms::MarketRejection::Tick)
    );
    let row = &vectors()["orders"][0];
    let input = input(row);
    let intent = input.intent().unwrap();
    let reservation = match pm_risk::reserve(&intent) {
        pm_risk::RiskDecision::Reserved(r) => r,
        _ => panic!("reservation"),
    };
    let hash: [u8; 32] = hex::decode(
        row["order_digest"]
            .as_str()
            .unwrap()
            .trim_start_matches("0x"),
    )
    .unwrap()
    .try_into()
    .unwrap();
    let signature =
        hex::decode(row["signature"].as_str().unwrap().trim_start_matches("0x")).unwrap();
    let mut envelope = row["envelope"].clone();
    envelope["postOnly"] = json!(false);
    envelope["order"]["makerAmount"] = json!("2210000");
    assert!(pm_journal::PrivatePrepared::from_intent(
        intent,
        &reservation,
        serde_json::to_vec(&envelope).unwrap(),
        hash,
        pm_codec::sha256(&signature)
    )
    .is_err());
    let mut other = input.clone();
    other.buy_budget.as_mut().unwrap().cash = "2.21".into();
    assert!(pm_journal::PrivatePrepared::from_intent(
        other.intent().unwrap(),
        &reservation,
        serde_json::to_vec(&row["envelope"]).unwrap(),
        hash,
        pm_codec::sha256(&signature)
    )
    .is_err());
}

#[test]
fn budget_improved_fills_survive_each_durable_prefix_and_never_repost() {
    for row in vectors()["orders"].as_array().unwrap() {
        let (dir, mut engine) = setup(row);
        let observed = reply(&engine, "MATCHED", "5.5");
        // Simulate interruption after response commit and before classification.
        append(&mut engine.writer, 4, &observed).unwrap();
        commit(&mut engine.writer).unwrap();
        drop(engine);
        engine = Engine::load(&dir.0).unwrap();
        assert_eq!(
            engine.account.execution.orders()[&1].state(),
            pm_oms::OrderState::Matched
        );
        assert!(!engine.account.alarm);
        assert_eq!(engine.account.available().unwrap(), (7_700_000, 0));
        assert!(engine.account.financial_pending());
        let raw = execution(&engine, 2_000_000, 5_500_000, 30_000, "final");
        // Simulate interruption after raw execution commit and before its fold.
        append(&mut engine.writer, 13, &raw).unwrap();
        commit(&mut engine.writer).unwrap();
        drop(engine);
        engine = Engine::load(&dir.0).unwrap();
        assert_eq!(engine.account.available().unwrap(), (7_970_000, 5_500_000));
        assert!(!engine.account.alarm && !engine.account.financial_pending());
        assert_eq!(
            engine.account.execution.orders()[&1].executed().gross_cash,
            Some(2_000_000)
        );
        let before = engine.account.summary(false).unwrap();
        engine.import_raw_execution(raw).unwrap();
        assert_eq!(engine.account.summary(false).unwrap(), before);
        drop(engine);
        assert_eq!(
            Engine::load(&dir.0)
                .unwrap()
                .account
                .summary(false)
                .unwrap(),
            before
        );
    }
}

#[test]
fn budget_live_minimum_is_not_full_and_terminal_missing_receipts_keep_cash() {
    let (_dir, mut engine) = setup(&vectors()["orders"][0]);
    engine
        .record_reply(reply(&engine, "LIVE", "5.1162"))
        .unwrap();
    assert_eq!(
        engine.account.execution.orders()[&1].state(),
        pm_oms::OrderState::PartiallyFilled
    );
    assert_eq!(engine.account.available().unwrap(), (7_700_000, 0));
    engine
        .import_raw_execution(execution(&engine, 2_000_000, 5_500_000, 30_000, "final"))
        .unwrap();
    assert_eq!(engine.account.available().unwrap(), (7_700_000, 5_500_000));
    engine
        .record_reply(reply(&engine, "CANCELED", "5.5"))
        .unwrap();
    assert_eq!(engine.account.available().unwrap(), (7_970_000, 5_500_000));
    let order = engine.account.execution.order_mut(&1).unwrap();
    order.discovery.cursor = Some("MA==".into());
    assert_eq!(engine.account.available().unwrap(), (7_700_000, 5_500_000));
    engine
        .account
        .execution
        .order_mut(&1)
        .unwrap()
        .discovery
        .cursor = None;
    assert_eq!(engine.account.available().unwrap(), (7_970_000, 5_500_000));
    for matched in ["0", "2.5"] {
        let (_d, mut e) = setup(&vectors()["orders"][1]);
        e.record_reply(reply(&e, "CANCELED", matched)).unwrap();
        assert_eq!(
            e.account.available().unwrap().0,
            if matched == "0" {
                10_000_000
            } else {
                7_700_000
            }
        );
    }
}

#[test]
fn budget_overspend_fees_and_price_breaches_book_money_then_alarm() {
    for (cash, shares, fee) in [
        (2_200_001, 6_000_000, 0),
        (2_000_000, 5_500_000, 100_001),
        (2_000_000, 4_000_000, 0),
    ] {
        let (_dir, mut engine) = setup(&vectors()["orders"][0]);
        engine
            .import_raw_execution(execution(&engine, cash, shares, fee, "final"))
            .unwrap();
        assert!(engine.account.alarm);
        assert_eq!(
            engine
                .account
                .execution_ledger()
                .unwrap()
                .cash()
                .unwrap()
                .micros(),
            10_000_000 - cash - fee
        );
        assert_eq!(
            engine.account.execution.orders()[&1].executed().gross_cash,
            Some(cash)
        );
    }
}

#[test]
fn budget_reversal_restores_hold_until_definitive_cancellation() {
    let (dir, mut engine) = setup(&vectors()["orders"][0]);
    engine
        .record_reply(reply(&engine, "MATCHED", "5.5"))
        .unwrap();
    engine
        .import_raw_execution(execution(&engine, 2_000_000, 5_500_000, 0, "provisional"))
        .unwrap();
    engine
        .import_raw_execution(execution(&engine, 2_000_000, 5_500_000, 0, "reversed"))
        .unwrap();
    assert_eq!(engine.account.available().unwrap(), (7_700_000, 0));
    assert!(engine.account.financial_pending());
    let stale = wire::classify(
        99,
        &reply(&engine, "LIVE", "5.5"),
        &engine.account.execution.orders()[&1],
    );
    assert!(stale.alarm && !stale.definitive);
    engine
        .record_reply(reply(&engine, "CANCELED", "0"))
        .unwrap();
    assert_eq!(engine.account.available().unwrap(), (10_000_000, 0));
    let before = engine.account.summary(false).unwrap();
    drop(engine);
    assert_eq!(
        Engine::load(&dir.0)
            .unwrap()
            .account
            .summary(false)
            .unwrap(),
        before
    );
}

#[test]
fn budget_replay_rejects_missing_or_forged_gross_cash() {
    for amount in [None, Some(1_999_999), Some(2_000_001)] {
        let (dir, mut engine) = setup(&vectors()["orders"][0]);
        let raw = execution(&engine, 2_000_000, 5_500_000, 0, "final");
        let seq = append(&mut engine.writer, 13, &raw).unwrap();
        let mut decision = engine.account.plan_execution(seq, &raw).unwrap();
        decision.counters.gross_cash = amount;
        append(&mut engine.writer, 7, &decision).unwrap();
        commit(&mut engine.writer).unwrap();
        drop(engine);
        assert!(Engine::load(&dir.0).is_err());
    }
}
