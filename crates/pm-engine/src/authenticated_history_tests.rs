//! Original signed context, explicit monetary oracles and independent recovery.
//! These owner tests do not substitute for the separate continuous-service run.
use super::*;
use crate::history::Event as History;
use serde_json::json;
#[path = "authenticated_execution_history_tests.rs"]
mod executions;
#[path = "authenticated_history_page_tests.rs"]
mod pages;

pub(super) fn buffer_signed(
    e: &mut Engine,
    id: u64,
) -> (Input, [u8; 32], u64, pm_journal::PreparedReceipt) {
    let input = e.account.execution.orders()[&id].input.clone();
    let reservation = e.account.reserve(&input).unwrap();
    let (body, hash, sig) = wire::build_for_owner(
        &input,
        &e.account.identity,
        &wire::signer().unwrap(),
        "test-owner",
    )
    .unwrap();
    let prepared = pm_journal::PrivatePrepared::from_submission(
        input.submission().unwrap(),
        &reservation,
        body,
        hash,
        sig,
    )
    .unwrap();
    let receipt = prepared.receipt().clone();
    append(&mut e.writer, 1, &input).unwrap();
    append(&mut e.writer, 2, &id).unwrap();
    let seq = e
        .writer
        .append_private_prepared(0, 0, prepared, &reservation)
        .unwrap()
        .seq();
    (input, hash, seq, receipt)
}

pub(super) fn sign(e: &mut Engine, id: u64) -> [u8; 32] {
    let (input, hash, seq, receipt) = buffer_signed(e, id);
    commit(&mut e.writer).unwrap();
    e.account.prepared(input, hash).unwrap();
    e.account.execution.order_mut(&id).unwrap().prepared_request =
        Some(pm_venue::RequestBinding::prepared(seq, &receipt));
    hash
}
pub(super) fn cancel_reply(e: &Engine, id: u64) -> Reply {
    let o = &e.account.execution.orders()[&id];
    let original = if o.input.buy_budget.is_some() {
        let n = o.intent.signed_shares().micros();
        format!("{}.{:06}", n / 1_000_000, n % 1_000_000)
    } else {
        o.input.size.clone()
    };
    let body = serde_json::to_vec(&json!({"id":format!("0x{}",hex::encode(o.hash)),"status":"CANCELED",
        "asset_id":o.input.token,"side":o.input.side,"price":o.input.price,"original_size":original,
        "size_matched":"0","expiration":o.input.expiration.to_string(),"owner":o.owner_ref,
        "maker_address":format!("0x{}",hex::encode(o.identity.maker)),"order_type":o.input.order_type})).unwrap();
    let binding = e.account.opening.clob.as_ref().unwrap();
    Reply {
        id,
        method: "GET".into(),
        status: 200,
        error: None,
        auth: Some(pm_venue::ExchangeEvidence {
            operation: pm_venue::Operation::Get,
            order_hash: o.hash,
            provider: binding.provider().unwrap(),
            owner_sha256: binding.owner_sha256,
            timestamp: 1001,
            request: pm_venue::RequestBinding::new(0, &[]),
            response_sha256: pm_codec::sha256(&body),
            response_len: body.len(),
            class: "projected".into(),
        }),
        body,
    }
}
fn page(e: &Engine, token: pm_types::InstrumentId) -> pm_venue::AssetPage {
    let binding = e.account.opening.clob.as_ref().unwrap();
    pm_venue::AssetPage {
        provider: binding.provider().unwrap(),
        owner_sha256: binding.owner_sha256,
        wallet: e.account.identity.maker,
        instrument: token.bytes(),
        timestamp: 1001,
        cursor: "MA==".into(),
        next_cursor: None,
        response_sha256: [10; 32],
        response_len: 100,
        allocations: Vec::new(),
    }
}
fn finish(e: &mut Engine, p: pm_venue::AssetPage) {
    e.record_history(History::Begin {
        token: p.instrument,
    })
    .unwrap();
    let generation = e.account.history.as_ref().unwrap().scopes
        [&pm_types::InstrumentId::new(p.instrument).unwrap()]
        .scan_generation;
    e.record_history(History::Page {
        generation,
        page: Box::new(p),
    })
    .unwrap();
}
fn archived() -> (crate::engine::tests::Directory, Engine, [u8; 32]) {
    let (dir, mut e) = crate::engine::tests::portfolio::ready();
    seed(&mut e, true);
    let hash = sign(&mut e, 1);
    e.record_reply(cancel_reply(&e, 1)).unwrap();
    e.automation_event(1_000_001, Source::Pause).unwrap();
    e.enable_history().unwrap();
    let event = e.history.retire_event(&e.account, 1).unwrap();
    e.record_history(event).unwrap();
    let tokens: Vec<_> = e.account.instrument_ids().collect();
    for token in tokens {
        let p = page(&e, token);
        finish(&mut e, p);
    }
    assert!(!e.account.financial_pending());
    (dir, e, hash)
}
fn late(e: &Engine, hash: [u8; 32]) -> pm_venue::AssetPage {
    let mut p = page(e, e.account.primary.id);
    p.allocations.push(pm_venue::TradeAllocation {
        order_hash: hash,
        owner_sha256: p.owner_sha256,
        wallet: p.wallet,
        instrument: p.instrument,
        buy: true,
        trade: pm_venue::DiscoveredTrade {
            trade_id: "late-old-maker".into(),
            transaction: Some([51; 32]),
            quantity_micros: 1_000_000,
            price_pips: 4000,
            match_time: 1000,
            stage: pm_venue::TradeStage::Pending,
        },
    });
    p
}
fn receipt(e: &Engine, hash: [u8; 32]) -> pm_venue::ReceiptEvidence {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../../../fixtures/ctf_v2_receipts.json")).unwrap();
    let mut proof: pm_venue::ReceiptEvidence =
        serde_json::from_value(fixture["buy"].clone()).unwrap();
    for reading in &mut proof.readings {
        let mut receipt: serde_json::Value = serde_json::from_str(&reading.receipt).unwrap();
        let logs = receipt["result"]["logs"].as_array_mut().unwrap();
        logs.truncate(1);
        logs[0]["topics"][1] = json!(format!("0x{}", hex::encode(hash)));
        logs[0]["topics"][2] = json!(format!(
            "0x{}{}",
            "00".repeat(12),
            hex::encode(e.account.identity.maker)
        ));
        logs[0]["data"] = json!(format!(
            "0x{}",
            [0u64, 1234, 400_000, 1_000_000, 1000, 0, 0]
                .iter()
                .map(|n| format!("{n:064x}"))
                .collect::<String>()
        ));
        reading.receipt = receipt.to_string();
    }
    proof
}
#[test]
fn archived_signed_order_recovers_late_hold_and_books_one_verified_receipt() {
    let (dir, mut e, hash) = archived();
    assert!(!e.account.execution.orders().contains_key(&1));
    assert_eq!(e.account.execution.historical_orders(), 1);
    let p = late(&e, hash);
    finish(&mut e, p);
    assert_eq!(e.account.available().unwrap().0, 9_591_808);
    assert_eq!(e.account.history.as_ref().unwrap().receipts.len(), 1);
    assert!(e.account.financial_pending());
    let before = e.account.summary(false).unwrap();
    drop(e);
    let mut e = Engine::load(&dir.0).unwrap();
    assert_eq!(e.account.summary(false).unwrap(), before);
    let proof = receipt(&e, hash);
    e.apply_receipt(1, proof.clone()).unwrap();
    assert_eq!(
        e.account.execution.book().cash().unwrap().micros(),
        9_599_000
    );
    assert_eq!(
        e.account
            .execution_ledger()
            .unwrap()
            .inventory()
            .unwrap()
            .micros(),
        1_000_000
    );
    assert!(!e.account.financial_pending());
    e.apply_receipt(1, proof).unwrap();
    assert_eq!(
        e.account.execution.book().cash().unwrap().micros(),
        9_599_000
    );
    assert!(!e.account.execution.orders().contains_key(&1));
    let expected = e.account.summary(false).unwrap();
    drop(e);
    for resimulate in [false, true] {
        let recovered = Engine::load_mode(&dir.0, resimulate).unwrap();
        assert_eq!(recovered.account.summary(false).unwrap(), expected);
    }
}
#[test]
fn historical_identity_and_retirement_payload_are_checked_before_commit() {
    let (dir, mut e, hash) = archived();
    for field in 0..4 {
        let mut p = late(&e, hash);
        match field {
            0 => p.allocations[0].owner_sha256 = [3; 32],
            1 => p.allocations[0].wallet = [3; 20],
            2 => p.allocations[0].instrument = [3; 32],
            _ => p.allocations[0].buy = false,
        }
        e.record_history(History::Begin {
            token: p.instrument,
        })
        .unwrap();
        let generation =
            e.account.history.as_ref().unwrap().scopes[&e.account.primary.id].scan_generation;
        let before = e.writer.journal_bytes().unwrap();
        let state = e.account.summary(false).unwrap();
        assert!(e
            .record_history(History::Page {
                generation,
                page: Box::new(p)
            })
            .is_err());
        assert_eq!(e.writer.journal_bytes().unwrap(), before);
        assert_eq!(e.account.summary(false).unwrap(), state);
    }
    assert!(e
        .record_history(History::Retire {
            id: 2,
            digest: [0; 32]
        })
        .is_err());
    let before = e.account.summary(false).unwrap();
    drop(e);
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
fn cache_damage_stops_lookup_but_replay_rebuilds_the_committed_context() {
    let (dir, mut e, hash) = archived();
    let expected = e.account.summary(false).unwrap();
    let cache = fs::read_dir(dir.0.join("evidence"))
        .unwrap()
        .map(|f| f.unwrap().path())
        .find(|p| {
            p.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("authenticated-history-v1-")
        })
        .unwrap();
    for file in fs::read_dir(cache).unwrap().map(|f| f.unwrap().path()) {
        if file
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("b-")
        {
            fs::write(file, b"bad").unwrap();
        }
    }
    assert!(e.apply_receipt(1, receipt(&e, hash)).is_err());
    assert!(e.history.check().is_err());
    assert_eq!(e.account.summary(false).unwrap(), expected);
    drop(e);
    let mut e = Engine::load(&dir.0).unwrap();
    assert_eq!(e.account.summary(false).unwrap(), expected);
    let p = late(&e, hash);
    finish(&mut e, p);
    e.apply_receipt(1, receipt(&e, hash)).unwrap();
    assert_eq!(
        e.account.execution.book().cash().unwrap().micros(),
        9_599_000
    );
}
#[test]
fn committed_receipt_evidence_recovers_without_live_publication() {
    let (dir, mut e, hash) = archived();
    let p = late(&e, hash);
    finish(&mut e, p);
    let proof = receipt(&e, hash);
    let input = e
        .with_order(1, |e| e.account.receipt_input(1, &proof))
        .unwrap();
    let mut raw = RawExecution::new(serde_json::to_vec(&input).unwrap()).unwrap();
    raw.receipt = Some(Box::new(proof));
    append(&mut e.writer, 13, &raw).unwrap();
    commit(&mut e.writer).unwrap();
    drop(e);
    let e = Engine::load(&dir.0).unwrap();
    assert_eq!(
        e.account.execution.book().cash().unwrap().micros(),
        9_599_000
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
fn retirement_commit_recovers_before_cache_publication_and_unsigned_ids_stay_retired() {
    let (dir, mut e, _) = archived();
    let input = e.account.execution.orders()[&2].input.clone();
    let event = e.history.retire_event(&e.account, 2).unwrap();
    let record = crate::history::Record {
        history_version: 1,
        event,
    };
    e.history.plan(&e.account, &record).unwrap();
    append(&mut e.writer, 13, &record).unwrap();
    commit(&mut e.writer).unwrap();
    assert!(e.account.execution.orders().contains_key(&2));
    drop(e);
    let e = Engine::load(&dir.0).unwrap();
    assert_eq!(e.account.history.as_ref().unwrap().retired, 2);
    assert!(e.account.execution.orders().is_empty());
    assert!(e.account.reserve(&input).is_err());
    let before = e.account.summary(false).unwrap();
    drop(e);
    assert_eq!(
        Engine::load_mode(&dir.0, true)
            .unwrap()
            .account
            .summary(false)
            .unwrap(),
        before
    );
}
#[test]
fn cold_cli_discovery_cannot_commit_more_pending_work_than_replay_can_hold() {
    let (_dir, mut e, hash) = archived();
    e.record_discovery(DiscoveryRecord::Start { id: 1 })
        .unwrap();
    let p = late(&e, hash);
    let page = p.order_page(
        hash,
        true,
        p.allocations.iter().map(|a| a.trade.clone()).collect(),
    );
    // Capacity boundary only: those other owners need not be loaded to reject
    // this new work. No synthetic queue entry is written to the journal.
    e.account.history.as_mut().unwrap().receipts = (2..=4097).map(|id| (id, [9; 32])).collect();
    let bytes = e.writer.journal_bytes().unwrap();
    assert!(e
        .record_discovery(DiscoveryRecord::Page {
            id: 1,
            page: Box::new(page)
        })
        .is_err());
    assert_eq!(e.writer.journal_bytes().unwrap(), bytes);
    assert!(e.history.check().is_ok());
    assert!(!e.account.execution.orders().contains_key(&1));
}
