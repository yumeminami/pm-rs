//! Real receipt validation, exact money/cost oracles and journal-derived recovery.
//! The ignored capacity case is run explicitly; it is not a service/soak claim.
use super::*;
use crate::strategy_runtime::Runtime;
use pm_ledger::ExecutionKey;
use pm_types::InstrumentId;

fn booked(
    cold_order: bool,
) -> (
    crate::engine::tests::Directory,
    Engine,
    pm_venue::ReceiptEvidence,
) {
    let (dir, mut e, hash) = if cold_order {
        archived()
    } else {
        let (dir, mut e) = crate::engine::tests::portfolio::ready();
        seed(&mut e, true);
        let hash = sign(&mut e, 1);
        e.record_reply(cancel_reply(&e, 1)).unwrap();
        e.automation_event(1_000_001, Source::Pause).unwrap();
        e.enable_history().unwrap();
        (dir, e, hash)
    };
    let proof = receipt(&e, hash);
    e.apply_receipt(1, proof.clone()).unwrap();
    (dir, e, proof)
}
fn positions(e: &Engine) -> Vec<pm_oms::strategy::Position> {
    let mut view = e.account.automation_snapshot().unwrap();
    view.automation.as_mut().unwrap().paused = false;
    view.lane(1, Leg::Up).unwrap().unwrap().positions
}
fn block(height: u64, hash: u8) -> pm_venue::BalanceBlock {
    pm_venue::BalanceBlock {
        height,
        hash: [hash; 32],
        timestamp: 1001,
    }
}
fn retire_one(e: &mut Engine) -> ExecutionKey {
    let key = *e.account.execution.book().trades().next().unwrap().0;
    let event = e.history.retire_execution_event(&e.account, key).unwrap();
    assert_eq!(event.version(), 2);
    e.record_history(event).unwrap();
    key
}

#[test]
fn historical_overlay_refuses_snapshots_and_unrelated_work_until_closed() {
    let (_dir, mut e, proof) = booked(false);
    retire_one(&mut e);
    let input = e.account.receipt_input(1, &proof).unwrap();
    let mut raw = RawExecution::new(serde_json::to_vec(&input).unwrap()).unwrap();
    raw.receipt = Some(Box::new(proof));
    let lease = e.history.open_execution(&mut e.account, &raw).unwrap();
    assert!(lease.is_some());
    assert!(e.account.automation_snapshot().is_err());
    assert!(e.account.execution.archive_terminal(2).is_err());
    assert!(e
        .history
        .open_execution(&mut e.account, &raw)
        .unwrap()
        .is_none());
    let mut other = input;
    other.trade_id = format!("{}{}", e.account.identity.receipt_prefix(), "99".repeat(32));
    let other = RawExecution::new(serde_json::to_vec(&other).unwrap()).unwrap();
    assert!(e.history.open_execution(&mut e.account, &other).is_err());
    e.history.close_execution(&mut e.account, lease).unwrap();
    assert!(e.account.automation_snapshot().is_ok());
    assert!(e.account.receipt_anchors.is_empty());
}

#[test]
fn retained_shared_authorization_cannot_spend_from_a_cut_older_than_archived_debits() {
    let (_dir, mut e, _) = booked(false);
    retire_one(&mut e);
    let other = e.account.additional.values_mut().next().unwrap();
    let mut authorization = serde_json::to_value(other.authorizations.as_ref().unwrap()).unwrap();
    authorization["shared"]["context"]["block"]["height"] = json!(99);
    other.authorizations = Some(serde_json::from_value(authorization).unwrap());
    assert!(e.account.authorization_budget().unwrap().is_none());
    assert_eq!(e.account.execution_retirement_height().unwrap(), Some(101));
}

#[test]
fn stale_shared_allowance_does_not_pin_capacity_or_forget_later_debits() {
    let (dir, mut e, hashes) = pair(crate::engine::tests::portfolio::ready());
    let mut proof = fractional(&e, hashes[0], 1234, 1);
    for reading in &mut proof.readings {
        let mut value: serde_json::Value = serde_json::from_str(&reading.receipt).unwrap();
        value["result"]["blockNumber"] = json!("0x66");
        value["result"]["logs"][0]["blockNumber"] = json!("0x66");
        reading.receipt = value.to_string();
        reading.canonical = json!({"jsonrpc":"2.0","id":4,"result":{"number":"0x66","hash":format!("0x{}","44".repeat(32))}}).to_string();
        reading.finalized = json!({"jsonrpc":"2.0","id":3,"result":{"number":"0x67","hash":format!("0x{}","03".repeat(32))}}).to_string();
    }
    e.apply_receipt(1, proof.clone()).unwrap();
    let ids: Vec<_> = e.account.instrument_ids().collect();
    for (at, height) in [(1002, 103), (1003, 104)] {
        for id in &ids {
            let event = crate::engine::tests::portfolio::balance(
                &e,
                *id,
                at,
                height,
                9_999_959,
                if *id == e.account.primary.id { 100 } else { 0 },
            );
            e.record_balances_for(*id, event).unwrap();
        }
    }
    let primary = e.account.primary.id;
    crate::engine::tests::portfolio::authorize(&mut e, primary, 1003);
    let before = e.account.authorization_budget().unwrap().unwrap();
    assert_eq!(before.cash, 4_999_959);
    retire_one(&mut e);
    assert_eq!(e.account.authorization_budget().unwrap(), Some(before));
    assert_eq!(e.account.execution.book().len(), 0);
    assert_eq!(positions(&e)[0].cost_micros, 41);
    crate::engine::tests::portfolio::authorize(&mut e, ids[1], 1003);
    assert_eq!(
        e.account.authorization_budget().unwrap().unwrap().cash,
        5_000_000
    );
    e.apply_receipt(1, proof).unwrap();
    assert_eq!(
        e.account.execution.book().cash().unwrap().micros(),
        9_999_959
    );
    let expected = e.account.summary(false).unwrap();
    drop(e);
    assert_eq!(
        Engine::load_mode(&dir.0, true)
            .unwrap()
            .account
            .summary(false)
            .unwrap(),
        expected
    );
}

#[test]
fn retirement_preserves_funds_cost_and_supported_cuts_and_old_receipts_never_rebook() {
    for cold_order in [false, true] {
        let (dir, mut e, proof) = booked(cold_order);
        let token = e.account.primary.id;
        let funds = e.account.authorization_budget().unwrap();
        let cost = positions(&e);
        assert_eq!(cost[0].cost_micros, 401_000);
        let cut = e.account.balance_at_for(token, block(101, 3)).unwrap();
        let debt = e.account.balance_debts_for(token, 101).unwrap();
        let key = retire_one(&mut e);
        assert_eq!(e.account.execution.book().len(), 0);
        assert!(e.account.receipt_anchors.is_empty());
        assert_eq!(e.account.history.as_ref().unwrap().executions.count, 1);
        assert_eq!(e.account.authorization_budget().unwrap(), funds);
        assert_eq!(positions(&e), cost);
        assert_eq!(e.account.balance_at_for(token, block(101, 3)).unwrap(), cut);
        assert_eq!(e.account.balance_debts_for(token, 101).unwrap(), debt);
        assert!(e
            .account
            .balance_at_for(token, block(99, 0x44))
            .unwrap()
            .is_none());
        assert!(e
            .account
            .balance_at_for(token, block(100, 3))
            .unwrap()
            .is_none());
        assert_eq!(
            e.account.balance_at_for(token, block(100, 0x44)).unwrap(),
            cut
        );
        assert!(e.account.balance_debts_for(token, 99).is_err());
        let before = e.account.summary(false).unwrap();
        drop(e);
        let mut e = Engine::load(&dir.0).unwrap();
        assert_eq!(e.account.summary(false).unwrap(), before);
        e.apply_receipt(1, proof.clone()).unwrap();
        assert_eq!(
            e.account.execution.book().cash().unwrap().micros(),
            9_599_000
        );
        assert_eq!(e.account.execution.book().cash_fees().micros(), 1_000);
        assert_eq!(
            e.account
                .execution_ledger()
                .unwrap()
                .inventory()
                .unwrap()
                .micros(),
            1_000_000
        );
        assert!(e.account.execution.book().trade(&key).is_none());
        assert!(e.account.receipt_anchors.is_empty());
        assert_eq!(positions(&e), cost);
        e.automation_event(1_000_002, Source::Clock).unwrap();
        let expected = e.account.summary(false).unwrap();
        drop(e);
        for resimulate in [false, true] {
            let recovered = Engine::load_mode(&dir.0, resimulate).unwrap();
            assert_eq!(recovered.account.summary(false).unwrap(), expected);
        }
    }
}

fn change_receipt(proof: &mut pm_venue::ReceiptEvidence, changed_block: bool) {
    for reading in &mut proof.readings {
        let mut value: serde_json::Value = serde_json::from_str(&reading.receipt).unwrap();
        if changed_block {
            value["result"]["blockHash"] = json!(format!("0x{}", "66".repeat(32)));
            value["result"]["logs"][0]["blockHash"] = value["result"]["blockHash"].clone();
            let mut canonical: serde_json::Value =
                serde_json::from_str(&reading.canonical).unwrap();
            canonical["result"]["hash"] = value["result"]["blockHash"].clone();
            reading.canonical = canonical.to_string();
        } else {
            value["result"]["logs"][0]["data"] = json!(format!(
                "0x{}",
                [0u64, 1234, 400_001, 1_000_000, 1000, 0, 0]
                    .iter()
                    .map(|n| format!("{n:064x}"))
                    .collect::<String>()
            ));
        }
        reading.receipt = value.to_string();
    }
}
#[test]
fn historical_anchor_and_terms_conflicts_do_not_change_money_or_restore_capacity() {
    for changed_block in [false, true] {
        let (dir, mut e, mut proof) = booked(false);
        retire_one(&mut e);
        let bytes = e.writer.journal_bytes().unwrap();
        change_receipt(&mut proof, changed_block);
        let outcome = e.apply_receipt(1, proof);
        if changed_block {
            assert!(outcome.is_err());
            assert_eq!(e.writer.journal_bytes().unwrap(), bytes);
        } else {
            outcome.unwrap(); // Canonical ledger rejection is durably alarmed.
            assert!(e.account.alarm);
        }
        assert_eq!(
            e.account.execution.book().cash().unwrap().micros(),
            9_599_000
        );
        assert_eq!(e.account.execution.book().len(), 0);
        assert!(e.account.receipt_anchors.is_empty());
        assert!(e.history.check().is_ok());
        let expected = e.account.summary(false).unwrap();
        drop(e);
        assert_eq!(
            Engine::load_mode(&dir.0, true)
                .unwrap()
                .account
                .summary(false)
                .unwrap(),
            expected
        );
    }
}

#[test]
fn retirement_digest_version_and_qualified_cut_are_checked_before_commit() {
    let (_dir, mut e, _) = booked(false);
    let key = *e.account.execution.book().trades().next().unwrap().0;
    let valid = e.history.retire_execution_event(&e.account, key).unwrap();
    let before = e.writer.journal_bytes().unwrap();
    let summary = e.account.summary(false).unwrap();
    let mut bad = valid.clone();
    if let History::RetireExecution { digest, .. } = &mut bad {
        *digest = [0; 32];
    }
    assert!(e.record_history(bad).is_err());
    assert!(e
        .history
        .plan(
            &e.account,
            &crate::history::Record {
                history_version: 1,
                event: valid.clone()
            }
        )
        .is_err());
    let held = e.account.primary.balances.take();
    assert!(e.record_history(valid.clone()).is_err());
    e.account.primary.balances = held;
    assert_eq!(e.writer.journal_bytes().unwrap(), before);
    assert_eq!(e.account.summary(false).unwrap(), summary);
    e.record_history(valid.clone()).unwrap();
    assert!(e.record_history(valid).is_err());
}

#[test]
fn interrupted_retirement_publication_rebuilds_and_corrupted_execution_cache_stops_owner() {
    let (dir, mut e, proof) = booked(false);
    let key = *e.account.execution.book().trades().next().unwrap().0;
    let record = crate::history::Record {
        history_version: 2,
        event: e.history.retire_execution_event(&e.account, key).unwrap(),
    };
    e.history.plan(&e.account, &record).unwrap();
    append(&mut e.writer, 13, &record).unwrap();
    commit(&mut e.writer).unwrap();
    assert_eq!(e.account.execution.book().len(), 1);
    drop(e);
    let mut e = Engine::load(&dir.0).unwrap();
    assert_eq!(e.account.execution.book().len(), 0);
    let expected = e.account.summary(false).unwrap();
    for directory in fs::read_dir(dir.0.join("evidence")).unwrap() {
        for file in fs::read_dir(directory.unwrap().path()).unwrap() {
            let file = file.unwrap();
            if file.file_name().to_str().unwrap().starts_with("b-") {
                fs::write(file.path(), b"bad").unwrap();
            }
        }
    }
    assert!(e.apply_receipt(1, proof.clone()).is_err());
    assert!(e.history.check().is_err());
    assert_eq!(e.account.summary(false).unwrap(), expected);
    drop(e);
    let mut e = Engine::load_mode(&dir.0, true).unwrap();
    e.apply_receipt(1, proof).unwrap();
    assert_eq!(
        e.account.execution.book().cash().unwrap().micros(),
        9_599_000
    );
}

fn fractional(e: &Engine, hash: [u8; 32], token: u64, number: u64) -> pm_venue::ReceiptEvidence {
    let mut proof = receipt(e, hash);
    let mut tx = [0; 32];
    tx[24..].copy_from_slice(&number.to_be_bytes());
    proof.transaction = tx;
    for reading in &mut proof.readings {
        let mut value: serde_json::Value = serde_json::from_str(&reading.receipt).unwrap();
        value["result"]["transactionHash"] = json!(format!("0x{}", hex::encode(tx)));
        value["result"]["logs"][0]["transactionHash"] = value["result"]["transactionHash"].clone();
        value["result"]["logs"][0]["data"] = json!(format!(
            "0x{}",
            [0u64, token, 40, 100, 1, 0, 0]
                .iter()
                .map(|n| format!("{n:064x}"))
                .collect::<String>()
        ));
        reading.receipt = value.to_string();
    }
    proof
}
fn retain(from: &Path, to: &Path) {
    fs::create_dir(to).unwrap();
    for file in fs::read_dir(from).unwrap() {
        let file = file.unwrap();
        let dest = to.join(file.file_name());
        if file.file_type().unwrap().is_dir() {
            retain(&file.path(), &dest);
        } else {
            assert!(file.file_type().unwrap().is_file());
            fs::copy(file.path(), dest).unwrap();
        }
    }
}
fn pair(
    (dir, mut e): (crate::engine::tests::Directory, Engine),
) -> (crate::engine::tests::Directory, Engine, [[u8; 32]; 2]) {
    seed(&mut e, true);
    let hashes = [sign(&mut e, 1), sign(&mut e, 2)];
    for id in [1, 2] {
        e.record_reply(cancel_reply(&e, id)).unwrap();
    }
    e.automation_event(1_000_001, Source::Pause).unwrap();
    e.enable_history().unwrap();
    for id in [1, 2] {
        let event = e.history.retire_event(&e.account, id).unwrap();
        e.record_history(event).unwrap();
    }
    let tokens: Vec<_> = e.account.instrument_ids().collect();
    for token in tokens {
        let p = page(&e, token);
        finish(&mut e, p);
    }
    (dir, e, hashes)
}
fn fill_to(e: &mut Engine, hashes: [[u8; 32]; 2], count: u64) -> usize {
    let started = std::time::Instant::now();
    let mut peak = 0;
    for n in 1u64..=count {
        let (id, index, token) = if n % 2 == 1 {
            (1, 0, 1234)
        } else {
            (2, 1, 5678)
        };
        let proof = fractional(e, hashes[index], token, n);
        e.apply_receipt(id, proof).unwrap();
        peak = peak.max(e.account.execution.book().len());
        e.retire_history().unwrap();
        assert!(!e.account.alarm);
        if n % 512 == 0 {
            eprintln!(
                "receipts={n} resident={} retired={} elapsed={:.2}",
                e.account.execution.book().len(),
                e.account.history.as_ref().unwrap().executions.count,
                started.elapsed().as_secs_f64()
            );
        }
    }
    peak
}
#[test]
#[ignore = "explicit seeded-account fixture for the independent continuous-service check"]
fn execution_service_seed() {
    let config: serde_json::Value = serde_json::from_slice(
        &fs::read(std::env::var_os("PM_EXECUTION_SERVICE_SEED").unwrap()).unwrap(),
    )
    .unwrap();
    let providers: [String; 2] = serde_json::from_value(config["providers"].clone()).unwrap();
    let origin = config["origin"].as_str().unwrap();
    let destination = Path::new(config["account"].as_str().unwrap());
    let (dir, mut e, hashes) = pair(crate::engine::tests::portfolio::ready_with_providers(
        origin, &providers,
    ));
    fill_to(&mut e, hashes, 4000);
    assert_eq!(e.account.execution.book().len(), 2016);
    assert_eq!(e.account.history.as_ref().unwrap().executions.count, 1984);
    assert_eq!(
        e.account.execution.book().cash().unwrap().micros(),
        9_836_000
    );
    let prototype = [
        fractional(&e, hashes[0], 1234, 4001),
        fractional(&e, hashes[1], 5678, 4002),
    ];
    fs::write(config["manifest"].as_str().unwrap(), serde_json::to_vec(&json!({
        "seeded_receipts":4000,"identity":e.account.identity,"hashes":hashes,"prototypes":prototype,
        "summary":serde_json::from_str::<serde_json::Value>(&e.account.summary(false).unwrap()).unwrap()
    })).unwrap()).unwrap();
    drop(e);
    retain(&dir.0, destination);
}
#[test]
#[ignore = "explicit 4128-receipt owner capacity/recovery run; not continuous service"]
fn authenticated_owner_exceeds_4096_receipts_and_replays_exactly() {
    let started = std::time::Instant::now();
    let (dir, mut e, hashes) = pair(crate::engine::tests::portfolio::ready());
    let peak = fill_to(&mut e, hashes, 4128);
    assert_eq!(peak, 2048);
    assert_eq!(e.account.execution.book().len(), 2016);
    assert_eq!(e.account.receipt_anchors.len(), 2016);
    assert_eq!(e.account.history.as_ref().unwrap().executions.count, 2112);
    assert_eq!(
        e.account.execution.book().cash().unwrap().micros(),
        9_830_752
    );
    assert_eq!(e.account.execution.book().cash_fees().micros(), 4_128);
    for token in ["1234", "5678"] {
        assert_eq!(
            e.account
                .execution
                .book()
                .ledger(InstrumentId::from_decimal_str(token).unwrap())
                .unwrap()
                .inventory()
                .unwrap()
                .micros(),
            206_400
        );
    }
    let first = fractional(&e, hashes[0], 1234, 1);
    e.apply_receipt(1, first.clone()).unwrap();
    e.automation_event(1_000_002, Source::Clock).unwrap();
    let mut expected = e.account.summary(false).unwrap();
    drop(e);
    for resimulate in [false, true] {
        eprintln!("recovering 4128 receipts, resimulate={resimulate}");
        let mut recovered = Engine::load_mode(&dir.0, resimulate).unwrap();
        assert_eq!(recovered.account.summary(false).unwrap(), expected);
        recovered.apply_receipt(1, first.clone()).unwrap();
        assert_eq!(
            recovered.account.execution.book().cash().unwrap().micros(),
            9_830_752
        );
        assert_eq!(recovered.account.execution.book().len(), 2016);
        // A duplicate advances the canonical execution/risk revision. Preserve
        // that committed state for the next independent recovery comparison.
        expected = recovered.account.summary(false).unwrap();
        drop(recovered);
        eprintln!("recovered 4128 receipts, resimulate={resimulate}");
    }
    let recovered = Engine::load_mode(&dir.0, true).unwrap();
    assert_eq!(
        recovered.account.execution.book().cash().unwrap().micros(),
        9_830_752
    );
    assert_eq!(recovered.account.summary(false).unwrap(), expected);
    drop(recovered);
    if let Some(path) = std::env::var_os("PM_EXECUTION_HISTORY_RETAIN") {
        retain(&dir.0, Path::new(&path));
    }
    eprintln!(
        "4128 receipt owner capacity passed in {:.2}s",
        started.elapsed().as_secs_f64()
    );
}
