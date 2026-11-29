//! Freshness is process local and signing-generation specific, including tails.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
use super::super::tests::maintenance;
use super::*;
fn account() -> (crate::engine::tests::Directory, Engine) {
    let (dir, mut engine) = crate::engine::tests::portfolio::ready();
    let mut config: serde_json::Value =
        serde_json::from_str(include_str!("../../../examples/paired-cycle-account.json")).unwrap();
    config["markets"] = serde_json::json!([{"id":1,"symbol":"btc","start_s":1000,
        "quote_start_s":1000,"quote_end_s":1300,"up":"1234","down":"5678","tick_pips":100,"min_qty_micros":1000000}]);
    engine
        .automation_event(
            1_000_000,
            crate::automation::Input::Bind {
                config: serde_json::from_value(config).unwrap(),
                namespace: [7; 32],
            },
        )
        .unwrap();
    (dir, engine)
}
fn complete(engine: &mut Engine, work: &mut Maintenance, job: Job, next: Option<&str>, age: u64) {
    let Job::AssetPage {
        wallet,
        token,
        cursor,
        timestamp,
        ..
    } = &job
    else {
        panic!("expected asset page job");
    };
    let binding = engine.account.opening.clob.as_ref().unwrap();
    let page = pm_venue::AssetPage {
        provider: binding.provider().unwrap(),
        owner_sha256: binding.owner_sha256,
        wallet: *wallet,
        instrument: token.bytes(),
        timestamp: *timestamp,
        cursor: cursor.clone(),
        next_cursor: next.map(str::to_owned),
        response_sha256: [1; 32],
        response_len: 100,
        allocations: Vec::new(),
    };
    work.complete_asset(
        engine,
        job,
        Ok(page),
        Instant::now()
            .checked_sub(Duration::from_secs(age))
            .unwrap(),
    )
    .unwrap();
}
fn finish_scopes(engine: &mut Engine, work: &mut Maintenance) {
    for _ in 0..2 {
        let job = work
            .asset_page_job(engine, Instant::now())
            .unwrap()
            .unwrap();
        complete(engine, work, job, None, 0);
    }
}
fn due_only(work: &mut Maintenance, token: InstrumentId) {
    let now = Instant::now();
    for scan in work.asset_scans.values_mut() {
        scan.due = now.checked_add(Duration::from_secs(100)).unwrap();
    }
    work.asset_scans.get_mut(&token).unwrap().due = now;
}
#[test]
fn signing_during_scan_and_restart_cannot_borrow_a_completed_pass() {
    let (dir, mut engine) = account();
    let mut work = maintenance(&mut engine);
    assert!(!work.fresh(&engine.account));
    finish_scopes(&mut engine, &mut work);
    assert!(work.fresh(&engine.account));
    let token = engine.account.primary.id;
    due_only(&mut work, token);
    let job = work
        .asset_page_job(&mut engine, Instant::now())
        .unwrap()
        .unwrap();
    let state = engine.account.history.as_mut().unwrap();
    // The signed-generation transition is tested through Prepared in owner tests.
    state.signed(token, state.next_generation(token).unwrap());
    complete(&mut engine, &mut work, job, None, 0);
    assert!(!work.fresh(&engine.account));
    drop(work);
    drop(engine);
    let mut engine = Engine::load(&dir.0).unwrap();
    let mut work = maintenance(&mut engine);
    assert!(!work.fresh(&engine.account));
    finish_scopes(&mut engine, &mut work);
    assert!(work.fresh(&engine.account));
    work.asset_scans
        .get_mut(&token)
        .unwrap()
        .completed
        .as_mut()
        .unwrap()
        .1 = Instant::now().checked_sub(Duration::from_secs(31)).unwrap();
    assert!(!work.fresh(&engine.account));
}
#[test]
fn cyclic_or_expired_asset_reads_hold_placement_and_restart_from_head() {
    let (_dir, mut engine) = account();
    let mut work = maintenance(&mut engine);
    finish_scopes(&mut engine, &mut work);
    let token = engine.account.primary.id;
    due_only(&mut work, token);
    let job = work
        .asset_page_job(&mut engine, Instant::now())
        .unwrap()
        .unwrap();
    complete(&mut engine, &mut work, job, Some("MTAw"), 0);
    let job = work
        .asset_page_job(&mut engine, Instant::now())
        .unwrap()
        .unwrap();
    complete(&mut engine, &mut work, job, Some("MA=="), 0);
    assert!(work
        .asset_page_job(&mut engine, Instant::now())
        .unwrap()
        .is_none());
    assert!(!work.fresh(&engine.account));
    assert!(engine.account.financial_pending());
    due_only(&mut work, token);
    let job = work
        .asset_page_job(&mut engine, Instant::now())
        .unwrap()
        .unwrap();
    assert!(matches!(&job, Job::AssetPage { cursor, .. } if cursor == "MA=="));
    complete(&mut engine, &mut work, job, None, 4);
    assert!(engine.account.history.as_ref().unwrap().scopes[&token]
        .error
        .is_some());
    assert!(!work.fresh(&engine.account));
}
