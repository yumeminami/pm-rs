//! Explicit scheduler-age boundaries, independent of the network worker's clock.
#![allow(clippy::unwrap_used, clippy::panic)]
use super::*;
#[path = "maintenance_batch_tests.rs"]
mod batches;
#[path = "maintenance_commit_tests.rs"]
mod commits;
#[cfg(feature = "auto-strategy")]
#[path = "maintenance_redemption_tests.rs"]
mod redemptions;
pub(super) fn maintenance(engine: &mut Engine) -> Maintenance {
    maintenance_with_parallel_authorizations(engine, false)
}
fn maintenance_with_parallel_authorizations(engine: &mut Engine, parallel: bool) -> Maintenance {
    let credentials = pm_venue::ApiCredentials::from_json(&serde_json::to_vec(&serde_json::json!({"api_key":"test-owner","api_secret":"AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=","passphrase":"public-test-passphrase","address":format!("0x{}",hex::encode(engine.account.identity.signer))})).unwrap()).unwrap();
    let client = Arc::new(
        pm_venue::ClobClient::new(
            &engine.account.opening.clob.as_ref().unwrap().origin,
            credentials,
        )
        .unwrap(),
    );
    Maintenance::new(
        engine,
        client,
        Config {
            version: 1,
            providers: ["http://127.0.0.1:1".into(), "http://127.0.0.1:2".into()],
            balances_ms: 100,
            balance_confirmation_ms: None,
            authorizations_ms: 100,
            discovery_ms: 100,
            receipt_ms: 100,
            market_retirement: false,
            parallel_authorizations: parallel,
        },
    )
    .unwrap()
}
#[test]
fn parallel_authorization_keeps_a_qualified_proof_until_its_balance_block_moves() {
    use crate::engine::tests::{authorization_replay, balance_replay};
    let (_dir, mut engine, _) = crate::engine::tests::private_prepared();
    let mut work = maintenance_with_parallel_authorizations(&mut engine, true);
    let at = transport::timestamp().unwrap();
    for height in [100, 101] {
        engine
            .record_balances(balance_replay::round(&engine, at, height))
            .unwrap();
    }
    let context = engine.account.authorization_context().unwrap();
    engine
        .record_authorizations(AuthEvent::Begin { at, context })
        .unwrap();
    engine
        .record_authorizations(authorization_replay::round(&engine, context, at, 5_000_000))
        .unwrap();
    let now = Instant::now();
    assert!(work
        .prepare(&mut engine, Lane::Authorizations, now)
        .unwrap()
        .is_none());
    assert!(engine.account.authorization_budget().unwrap().is_some());
    engine
        .record_balances(balance_replay::round(&engine, at, 102))
        .unwrap();
    assert!(engine.account.authorization_budget().unwrap().is_none());
    work.authorizations_due
        .insert(engine.account.primary.id, now);
    let Some(Job::Authorizations { context: next }) = work
        .prepare(&mut engine, Lane::Authorizations, now)
        .unwrap()
    else {
        panic!("expected refresh after a new finalized balance block")
    };
    assert_eq!(next.block.height, 102);
}
#[test]
fn balance_confirmation_skips_regular_wait_only_after_first_healthy_read() {
    use crate::engine::tests::balance_replay;
    let (_dir, mut engine, _) = crate::engine::tests::private_prepared();
    let mut work = maintenance(&mut engine);
    work.config.balances_ms = 25_000;
    work.config.balance_confirmation_ms = Some(1200);
    let token = engine.account.primary.id;
    let job = Job::Balances {
        maker: engine.account.identity.maker,
        token,
    };
    for height in [100, 101] {
        let current = transport::timestamp().unwrap();
        let BalanceEvent::Round { evidence, .. } = balance_replay::round(&engine, current, height)
        else {
            panic!("expected balance Round test evidence");
        };
        let start = Instant::now();
        work.complete(
            &mut engine,
            job.clone(),
            Outcome::Balances(*evidence),
            start,
        )
        .unwrap();
        let interval = if height == 100 { 1200 } else { 25_000 };
        assert!(work.balances_due[&token] >= start + Duration::from_millis(interval));
        assert!(work.balances_due[&token] <= Instant::now() + Duration::from_millis(interval));
        assert_eq!(
            engine.account.balance_budget_for(token).unwrap().is_some(),
            height == 101
        );
        assert!(engine
            .account
            .authorization_budget_for(token)
            .unwrap()
            .is_none());
    }
}

fn evidence(engine: &Engine) -> pm_venue::BalanceEvidence {
    let event =
        crate::engine::tests::balance_replay::round(engine, transport::timestamp().unwrap(), 100);
    let BalanceEvent::Round { evidence, .. } = event else {
        panic!("expected balance Round test evidence");
    };
    *evidence
}
#[test]
fn scheduler_delay_cannot_turn_old_evidence_into_fresh_funds() {
    let (dir, mut engine, _) = crate::engine::tests::private_prepared();
    let mut work = maintenance(&mut engine);
    let job = Job::Balances {
        maker: engine.account.identity.maker,
        token: pm_types::InstrumentId::from_decimal_str("1234").unwrap(),
    };
    let aged = Instant::now().checked_sub(Duration::from_secs(9)).unwrap();
    let proof = evidence(&engine);
    work.complete(
        &mut engine,
        job.clone(),
        Outcome::Balances(proof.clone()),
        aged,
    )
    .unwrap();
    assert_eq!(
        engine.account.primary.balances.as_ref().unwrap().rpc_fault,
        Some(pm_venue::BalanceRpcFault::Deadline)
    );
    assert!(engine.account.balance_budget().unwrap().is_none());
    // A fixed block hash/height has one immutable timestamp. Rebuilding the
    // fixture from wall time could change that timestamp across a second and
    // correctly trigger a conflict, unrelated to scheduler-age qualification.
    for _ in 0..2 {
        work.complete(
            &mut engine,
            job.clone(),
            Outcome::Balances(proof.clone()),
            Instant::now(),
        )
        .unwrap();
    }
    assert!(
        engine.account.balance_budget().unwrap().is_some(),
        "{}",
        serde_json::to_string(&engine.account.primary.balances.as_ref().unwrap().view()).unwrap()
    );
    let state = engine.account.summary(false).unwrap();
    drop(work);
    drop(engine);
    assert_eq!(
        Engine::load(&dir.0)
            .unwrap()
            .account
            .summary(false)
            .unwrap(),
        state
    );
}
#[test]
fn new_process_has_no_fresh_scan_authority_and_coverage_expires() {
    let (_dir, mut engine, _) = crate::engine::tests::private_prepared();
    let mut work = maintenance(&mut engine);
    assert!(!work.fresh(&engine.account));
    let now = Instant::now();
    work.scans.insert(
        1,
        Scan {
            due: now,
            completed: now.checked_sub(Duration::from_secs(29)),
            from_head: false,
            visited: BTreeSet::new(),
        },
    );
    assert!(work.fresh(&engine.account));
    work.scans.get_mut(&1).unwrap().completed = now.checked_sub(Duration::from_secs(31));
    assert!(!work.fresh(&engine.account));
}

fn finish_page(engine: &mut Engine, work: &mut Maintenance, next: Option<&str>) -> String {
    let now = Instant::now();
    let job = work.page_job(engine, now).unwrap().unwrap();
    let pages = pages_for(engine, &job, next);
    let cursor = pages.first().unwrap().cursor.clone();
    work.complete(engine, job, Outcome::Page(Ok(pages)), now)
        .unwrap();
    cursor
}
fn pages_for(engine: &Engine, job: &Job, next: Option<&str>) -> Vec<pm_venue::DiscoveryPage> {
    let Job::Page {
        orders,
        wallet,
        token,
        cursor,
        timestamp,
        ..
    } = job
    else {
        panic!("expected discovery page job");
    };
    let binding = engine.account.opening.clob.as_ref().unwrap();
    orders
        .iter()
        .map(|order| pm_venue::DiscoveryPage {
            provider: binding.provider().unwrap(),
            owner_sha256: binding.owner_sha256,
            order_hash: order.hash,
            wallet: *wallet,
            instrument: token.bytes(),
            buy: order.side == pm_types::Side::Buy,
            timestamp: *timestamp,
            cursor: cursor.clone(),
            next_cursor: next.map(str::to_owned),
            response_sha256: pm_codec::sha256(b"empty test page"),
            response_len: 15,
            trades: Vec::new(),
        })
        .collect()
}

#[test]
fn replayed_unfinished_scan_requires_a_new_head_pass_before_placement() {
    let (dir, mut engine, _) = crate::engine::tests::private_prepared();
    let mut work = maintenance(&mut engine);
    assert_eq!(finish_page(&mut engine, &mut work, Some("MTAw")), "MA==");
    assert!(!work.fresh(&engine.account));
    drop(work);
    drop(engine);

    let mut engine = Engine::load(&dir.0).unwrap();
    let mut work = maintenance(&mut engine);
    assert_eq!(finish_page(&mut engine, &mut work, None), "MTAw");
    assert!(!work.fresh(&engine.account));
    assert_eq!(finish_page(&mut engine, &mut work, None), "MA==");
    assert!(work.fresh(&engine.account));
}

#[test]
fn portfolio_balance_lane_rotates_over_due_instruments() {
    let (_dir, mut engine) = crate::engine::tests::portfolio::opened();
    let mut work = maintenance(&mut engine);
    let now = Instant::now();
    let a = pm_types::InstrumentId::from_decimal_str("1234").unwrap();
    let b = pm_types::InstrumentId::from_decimal_str("5678").unwrap();
    for expected in [a, b, a] {
        let Some(Job::Balances { token, .. }) =
            work.prepare(&mut engine, Lane::Balances, now).unwrap()
        else {
            panic!("expected a balance job");
        };
        assert_eq!(token, expected);
    }
    work.balances_due.insert(a, after(now, 1000).unwrap());
    let Some(Job::Balances { token, .. }) = work.prepare(&mut engine, Lane::Balances, now).unwrap()
    else {
        panic!("expected second instrument")
    };
    assert_eq!(token, b);
    assert!(engine.account.instrument(a).unwrap().balances.is_some());
    assert!(engine
        .account
        .instrument(b)
        .unwrap()
        .authorizations
        .is_some());
}
