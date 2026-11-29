//! Request sharing cannot erase late fills or lend one order another's coverage.
#![allow(clippy::indexing_slicing)]
use super::*;
#[path = "../tests/common/clob.rs"]
mod clob;

fn input(id: u64, token: &str) -> crate::model::Input {
    serde_json::from_value(serde_json::json!({
        "id":id,"token":token,"side":"BUY","price":"0.44","size":"0.01",
        "order_type":"GTD","expiration":2000000000,"salt":id,"timestamp_ms":1700000000000u64
    }))
    .unwrap()
}
pub(super) fn add_order(engine: &mut Engine, id: u64, token: &str) {
    let input = input(id, token);
    let reservation = engine.account.reserve(&input).unwrap();
    let (body, hash, sig) = crate::wire::build_for_owner(
        &input,
        &engine.account.identity,
        &crate::wire::signer().unwrap(),
        "test-owner",
    )
    .unwrap();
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
    append(&mut engine.writer, 2, &id).unwrap();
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
        .order_mut(&id)
        .unwrap()
        .prepared_request = Some(pm_venue::RequestBinding::prepared(seq, &receipt));
}
fn ids(job: &Job) -> Vec<u64> {
    let Job::Page { orders, .. } = job else {
        panic!("page job")
    };
    orders.iter().map(|o| o.id).collect()
}
fn complete(engine: &mut Engine, work: &mut Maintenance, job: Job, next: Option<&str>) {
    let pages = pages_for(engine, &job, next);
    work.complete(engine, job, Outcome::Page(Ok(pages)), Instant::now())
        .unwrap();
}

#[test]
fn batch_membership_is_bounded_and_interleaved_assets_and_cursors_are_fair() {
    let (_dir, mut engine) = crate::engine::tests::portfolio::ready();
    for (id, token) in [(1, "1234"), (2, "5678"), (3, "1234"), (4, "1234")] {
        add_order(&mut engine, id, token);
    }
    engine
        .record_discovery(DiscoveryRecord::Start { id: 4 })
        .unwrap();
    engine
        .account
        .execution
        .order_mut(&4)
        .unwrap()
        .discovery
        .cursor = Some("MTAw".into());
    let mut work = maintenance(&mut engine);
    for (expected, expected_cursor) in [
        (vec![1, 3], "MA=="),
        (vec![2], "MA=="),
        (vec![4], "MTAw"),
        (vec![4], "MA=="),
    ] {
        let job = work.page_job(&mut engine, Instant::now()).unwrap().unwrap();
        assert_eq!(ids(&job), expected);
        assert_eq!(pages_for(&engine, &job, None)[0].cursor, expected_cursor);
        complete(&mut engine, &mut work, job, None);
        if expected_cursor == "MTAw" {
            assert!(!work.fresh(&engine.account));
        }
    }
    assert!(work.fresh(&engine.account));
}

#[test]
fn failed_and_delayed_reads_invalidate_every_member_and_do_not_refresh_age() {
    let (_dir, mut engine) = crate::engine::tests::portfolio::ready();
    for id in 1..=33 {
        add_order(&mut engine, id, "1234");
    }
    let mut work = maintenance(&mut engine);
    let job = work.page_job(&mut engine, Instant::now()).unwrap().unwrap();
    let pages = pages_for(&engine, &job, None);
    let old = Instant::now().checked_sub(Duration::from_secs(4)).unwrap();
    work.complete(&mut engine, job, Outcome::Page(Ok(pages)), old)
        .unwrap();
    assert!(!work.fresh(&engine.account));
    for id in 1..=33 {
        assert_eq!(
            engine.account.execution.orders()[&id]
                .discovery
                .error
                .as_deref(),
            Some("trade-page-unavailable")
        );
        work.scans.get_mut(&id).unwrap().due = Instant::now();
    }
    let job = work.page_job(&mut engine, Instant::now()).unwrap().unwrap();
    work.complete(
        &mut engine,
        job,
        Outcome::Page(Err(Error::Invalid("test read failure"))),
        Instant::now(),
    )
    .unwrap();
    for scan in work.scans.values_mut() {
        assert!(scan.completed.is_none());
        scan.due = Instant::now();
    }
    let job = work.page_job(&mut engine, Instant::now()).unwrap().unwrap();
    let pages = pages_for(&engine, &job, None);
    let admitted = Instant::now().checked_sub(Duration::from_secs(1)).unwrap();
    work.complete(&mut engine, job, Outcome::Page(Ok(pages)), admitted)
        .unwrap();
    assert!(work.fresh(&engine.account));
    for scan in work.scans.values() {
        assert_eq!(scan.completed, Some(admitted));
    }
}

#[test]
fn changed_result_membership_scope_or_shared_response_rejects_before_first_page() {
    let (_dir, mut engine) = crate::engine::tests::portfolio::ready();
    add_order(&mut engine, 1, "1234");
    add_order(&mut engine, 2, "1234");
    let mut work = maintenance(&mut engine);
    let job = work.page_job(&mut engine, Instant::now()).unwrap().unwrap();
    let before = engine.account.summary(false).unwrap();
    let journal_before = engine.writer.journal_bytes().unwrap();
    for case in 0..7 {
        let mut pages = pages_for(&engine, &job, None);
        match case {
            0 => {
                pages.pop();
            }
            1 => pages.swap(0, 1),
            2 => pages[1].response_sha256 = [0x45; 32],
            3 => pages[1].next_cursor = Some("MTAw".into()),
            4 => pages[1].timestamp += 1,
            5 => pages[1].owner_sha256 = [0x46; 32],
            _ => pages[1].buy = false,
        }
        assert!(work
            .complete(
                &mut engine,
                job.clone(),
                Outcome::Page(Ok(pages)),
                Instant::now()
            )
            .is_err());
        assert_eq!(engine.account.summary(false).unwrap(), before);
        assert_eq!(engine.writer.journal_bytes().unwrap(), journal_before);
        assert!(!work.fresh(&engine.account));
        assert_eq!(
            engine.account.execution.orders()[&1]
                .discovery
                .cursor
                .as_deref(),
            Some("MA==")
        );
    }
}

#[test]
fn canceled_orders_still_discover_late_fills_after_an_empty_shared_scan() {
    let (_dir, mut engine) = crate::engine::tests::portfolio::ready();
    add_order(&mut engine, 1, "1234");
    add_order(&mut engine, 2, "1234");
    engine
        .account
        .execution
        .order_mut(&1)
        .unwrap()
        .cancel_confirmed()
        .unwrap();
    let mut work = maintenance(&mut engine);
    finish_page(&mut engine, &mut work, None);
    assert!(work.fresh(&engine.account));
    assert!(!engine.account.financial_pending());
    let held_before = engine
        .account
        .execution
        .reservations(engine.account.primary.id)
        .unwrap();
    for scan in work.scans.values_mut() {
        scan.due = Instant::now();
    }
    let job = work.page_job(&mut engine, Instant::now()).unwrap().unwrap();
    assert_eq!(ids(&job), vec![2, 1]);
    let mut pages = pages_for(&engine, &job, None);
    pages[1].trades.push(pm_venue::DiscoveredTrade {
        trade_id: "late-canceled-fill".into(),
        transaction: Some([0x33; 32]),
        quantity_micros: 10_000,
        price_pips: 4000,
        match_time: 1700000001,
        stage: pm_venue::TradeStage::Confirmed,
    });
    work.complete(&mut engine, job, Outcome::Page(Ok(pages)), Instant::now())
        .unwrap();
    assert!(work.fresh(&engine.account));
    assert!(engine.account.financial_pending());
    assert_eq!(
        engine
            .account
            .execution
            .reservations(engine.account.primary.id)
            .unwrap()
            .0
            - held_before.0,
        4400
    );
    assert!(
        matches!(work.receipt_job(&engine,Instant::now()),Some(Job::Receipt { id:1, transaction }) if transaction == [0x33;32])
    );
    assert!(engine.account.execution.orders()[&2]
        .discovery
        .trades
        .is_empty());
}

#[test]
fn interrupted_batch_replays_partial_records_and_requires_fresh_head_coverage() {
    let (dir, mut engine) = crate::engine::tests::portfolio::ready();
    add_order(&mut engine, 1, "1234");
    add_order(&mut engine, 2, "1234");
    let mut work = maintenance(&mut engine);
    let job = work.page_job(&mut engine, Instant::now()).unwrap().unwrap();
    let page = pages_for(&engine, &job, Some("MTAw")).remove(0);
    // The durable prefix at the existing after-discovery-page-commit crash point.
    engine
        .record_discovery(DiscoveryRecord::Page {
            id: 1,
            page: Box::new(page),
        })
        .unwrap();
    let expected = engine.account.summary(false).unwrap();
    drop(work);
    drop(engine);
    let mut engine = Engine::load(&dir.0).unwrap();
    assert_eq!(engine.account.summary(false).unwrap(), expected);
    let mut work = maintenance(&mut engine);
    assert!(!work.fresh(&engine.account));
    assert_eq!(finish_page(&mut engine, &mut work, None), "MTAw");
    assert!(!work.fresh(&engine.account));
    let head = work.page_job(&mut engine, Instant::now()).unwrap().unwrap();
    assert_eq!(ids(&head), vec![2, 1]);
    assert_eq!(pages_for(&engine, &head, None)[0].cursor, "MA==");
    complete(&mut engine, &mut work, head, None);
    assert!(work.fresh(&engine.account));
}

#[test]
fn one_worker_request_covers_two_orders_and_durable_replay_preserves_allocations() {
    worker_read(2);
}

#[test]
#[ignore = "512-order HTTP admission/deadline measurement runs in isolation in both profiles"]
fn full_worker_batch_uses_admission_deadline() {
    worker_read(512);
}

fn worker_read(count: u64) {
    let identity = crate::identity::Identity::legacy().unwrap();
    let wallet = format!("0x{}", hex::encode(identity.maker));
    let rows: Vec<_> = (1..=count)
        .map(|id| {
            let (_, hash, _) = crate::wire::build_for_owner(
                &input(id, "1234"),
                &identity,
                &crate::wire::signer().unwrap(),
                "test-owner",
            )
            .unwrap();
            let mut row = clob::row(
                &format!("0x{}", hex::encode(hash)),
                &wallet,
                &format!("trade-{id}"),
                "0.01",
            );
            row["owner"] = serde_json::json!("test-owner");
            row["secret_canary"] = clob::fixture()["credentials"].clone();
            row
        })
        .collect();
    let reply = if count <= 100 {
        clob::page(rows, "LTE=")
    } else {
        // The full batch exceeds the ordinary fixture's declared page limit.
        (
            200,
            serde_json::json!({"limit":1000,"count":rows.len(),"next_cursor":"LTE=","data":rows})
                .to_string(),
        )
    };
    let server = clob::Clob::new(vec![reply]);
    let (dir, mut engine) = crate::engine::tests::portfolio::ready_at(&server.endpoint);
    for id in 1..=count {
        add_order(&mut engine, id, "1234");
    }
    let mut work = maintenance(&mut engine);
    // Real service admission includes Start-record publication, not just HTTP.
    let started = Instant::now();
    let job = work.page_job(&mut engine, started).unwrap().unwrap();
    let prepare_ms = started.elapsed().as_millis();
    work.worker.submit(job.clone()).unwrap();
    let result = loop {
        if let Some(result) = work.worker.take().unwrap() {
            break result;
        }
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "worker deadline after {prepare_ms} ms of preparation"
        );
        std::thread::sleep(Duration::from_millis(5));
    };
    let read_completed_ms = started.elapsed().as_millis();
    let worker_error = match &result.outcome {
        Outcome::Page(Err(error)) => Some(format!("{error:?}")),
        _ => None,
    };
    assert!(result.job == job);
    work.complete(&mut engine, job, result.outcome, started)
        .unwrap();
    println!(
        "HTTP_SCAN_MEASURE {}",
        serde_json::json!({"orders":count,"prepare_ms":prepare_ms,
            "read_completed_ms":read_completed_ms,"published_ms":started.elapsed().as_millis(),
            "fresh":work.fresh(&engine.account),"requests":server.calls().len(),"worker_error":worker_error})
    );
    assert!(work.fresh(&engine.account));
    assert_eq!(server.calls().len(), 1);
    for (id, order) in engine.account.execution.orders() {
        assert_eq!(order.discovery.trades.len(), 1);
        assert_eq!(
            order.discovery.trades[&format!("trade-{id}")].quantity_micros,
            10_000
        );
    }
    assert!(engine.account.financial_pending());
    let expected = engine.account.summary(false).unwrap();
    drop(work);
    drop(engine);
    assert_eq!(
        Engine::load(&dir.0)
            .unwrap()
            .account
            .summary(false)
            .unwrap(),
        expected
    );
}

#[test]
fn scheduler_caps_one_read_and_eventually_covers_the_next_order() {
    let seeded = Instant::now();
    let (_dir, mut engine) = crate::engine::tests::portfolio::ready();
    for id in 1..=513 {
        add_order(&mut engine, id, "1234");
    }
    let mut work = maintenance(&mut engine);
    let seed_ms = seeded.elapsed().as_millis();
    let prepared = Instant::now();
    let job = work.page_job(&mut engine, Instant::now()).unwrap().unwrap();
    let first_prepare_ms = prepared.elapsed().as_millis();
    assert_eq!(ids(&job), (1..=512).collect::<Vec<_>>());
    let completed = Instant::now();
    complete(&mut engine, &mut work, job, None);
    let first_complete_ms = completed.elapsed().as_millis();
    assert!(!work.fresh(&engine.account));
    // Earlier completed members may be due again on a slow machine. The new
    // member must still be admitted without exceeding the response bound.
    let prepared = Instant::now();
    let job = work.page_job(&mut engine, Instant::now()).unwrap().unwrap();
    let second_prepare_ms = prepared.elapsed().as_millis();
    assert!(ids(&job).contains(&513));
    assert!(ids(&job).len() <= 512);
    let second_members = ids(&job).len();
    let completed = Instant::now();
    complete(&mut engine, &mut work, job, None);
    let missing: Vec<_> = work
        .scans
        .iter()
        .filter(|(_, scan)| scan.completed.is_none())
        .map(|(id, _)| {
            (
                *id,
                engine.account.execution.orders()[id]
                    .discovery
                    .error
                    .clone(),
            )
        })
        .collect();
    println!(
        "SCAN_MEASURE {}",
        serde_json::json!({"seed_ms":seed_ms,"first_prepare_ms":first_prepare_ms,
            "first_complete_ms":first_complete_ms,"second_prepare_ms":second_prepare_ms,
            "second_complete_ms":completed.elapsed().as_millis(),"second_members":second_members,
            "missing":missing})
    );
    assert!(work.fresh(&engine.account));
}

#[test]
fn order_added_during_shared_read_has_no_borrowed_freshness() {
    let (_dir, mut engine) = crate::engine::tests::portfolio::ready();
    add_order(&mut engine, 1, "1234");
    add_order(&mut engine, 2, "1234");
    let mut work = maintenance(&mut engine);
    let job = work.page_job(&mut engine, Instant::now()).unwrap().unwrap();
    add_order(&mut engine, 3, "1234");
    complete(&mut engine, &mut work, job, None);
    assert!(!work.fresh(&engine.account));
    assert!(!engine.account.execution.orders()[&3].discovery.started);
    let job = work.page_job(&mut engine, Instant::now()).unwrap().unwrap();
    assert!(ids(&job).contains(&3));
    complete(&mut engine, &mut work, job, None);
    assert!(work.fresh(&engine.account));
}

#[test]
fn cyclic_member_stays_stale_while_other_order_finishes_its_scan() {
    let (_dir, mut engine) = crate::engine::tests::portfolio::ready();
    add_order(&mut engine, 1, "1234");
    add_order(&mut engine, 2, "1234");
    let mut work = maintenance(&mut engine);
    work.scans.insert(
        1,
        Scan {
            due: Instant::now(),
            completed: None,
            from_head: true,
            visited: ["MA==".to_owned()].into(),
        },
    );
    let job = work.page_job(&mut engine, Instant::now()).unwrap().unwrap();
    assert_eq!(ids(&job), vec![2]);
    complete(&mut engine, &mut work, job, None);
    assert!(!work.fresh(&engine.account));
    assert!(work.scans[&1].completed.is_none());
    assert!(work.scans[&2].completed.is_some());
    assert_eq!(
        engine.account.execution.orders()[&1]
            .discovery
            .error
            .as_deref(),
        Some("trade-scan-cycle-or-page-bound")
    );
}
