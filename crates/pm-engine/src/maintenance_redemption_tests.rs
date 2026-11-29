//! Read failures cannot become money or retire pending external work.
#![allow(clippy::indexing_slicing)]
use super::*;
use crate::engine::automation_commands::tests::redemption_tests as fixture;
use crate::engine::tests::redemptions as money;

#[test]
fn redemption_worker_checks_deadline_transaction_and_retries_without_reexport() {
    let (_dir, mut engine, key) = fixture::requested();
    let proof = money::proof(&engine);
    fixture::submission(&mut engine, key, proof.transaction);
    let mut work = maintenance(&mut engine);
    // Maintenance enrolls authenticated history. Complete its actual page lane
    // before accepting a conversion, as the production owner must also do.
    for _ in 0..2 {
        let job = work
            .prepare(&mut engine, Lane::Page, Instant::now())
            .unwrap()
            .unwrap();
        let Job::AssetPage {
            wallet,
            token,
            cursor,
            timestamp,
            ..
        } = &job
        else {
            panic!("asset page expected");
        };
        let binding = engine.account.opening.clob.as_ref().unwrap();
        let page = pm_venue::AssetPage {
            provider: binding.provider().unwrap(),
            owner_sha256: binding.owner_sha256,
            wallet: *wallet,
            instrument: token.bytes(),
            timestamp: *timestamp,
            cursor: cursor.clone(),
            next_cursor: None,
            response_sha256: [1; 32],
            response_len: 100,
            allocations: vec![],
        };
        work.complete(
            &mut engine,
            job,
            Outcome::AssetPage(Ok(page)),
            Instant::now(),
        )
        .unwrap();
    }
    assert!(!engine.account.financial_pending());
    let job = work
        .prepare(&mut engine, Lane::Redemption, Instant::now())
        .unwrap()
        .unwrap();
    assert!(
        job == Job::Redemption {
            key,
            transaction: proof.transaction
        }
    );
    let cash = engine.account.execution.book().cash().unwrap();
    let bytes = engine.writer.journal_bytes().unwrap();
    let aged = Instant::now().checked_sub(Duration::from_secs(9)).unwrap();
    work.complete(
        &mut engine,
        job.clone(),
        Outcome::Receipt(Ok(proof.clone())),
        aged,
    )
    .unwrap();
    let mut wrong = proof.clone();
    wrong.transaction = [1; 32];
    work.complete(
        &mut engine,
        job.clone(),
        Outcome::Receipt(Ok(wrong)),
        Instant::now(),
    )
    .unwrap();
    work.complete(
        &mut engine,
        job.clone(),
        Outcome::Receipt(Err(Error::Invalid("fixture unavailable"))),
        Instant::now(),
    )
    .unwrap();
    assert_eq!(engine.writer.journal_bytes().unwrap(), bytes);
    assert_eq!(engine.account.execution.book().cash().unwrap(), cash);
    assert!(!work.redemption_faults.is_empty());
    assert_eq!(
        engine.account.redemption_exports(1202)["requests"],
        serde_json::json!([])
    );
    assert!(work
        .prepare(&mut engine, Lane::Redemption, Instant::now())
        .unwrap()
        .is_none());
    assert!(matches!(
        work.prepare(&mut engine, Lane::Balances, Instant::now())
            .unwrap(),
        Some(Job::Balances { .. })
    ));
    work.complete(
        &mut engine,
        job.clone(),
        Outcome::Receipt(Ok(proof.clone())),
        Instant::now(),
    )
    .unwrap();
    assert!(work.redemption_faults.is_empty());
    assert_eq!(
        engine.account.execution.book().cash().unwrap().micros(),
        10_462_666
    );
    assert!(engine
        .account
        .redemption_complete(engine.account.redemption_work(key).unwrap()));
    let bytes = engine.writer.journal_bytes().unwrap();
    work.complete(
        &mut engine,
        job,
        Outcome::Receipt(Ok(proof)),
        Instant::now(),
    )
    .unwrap();
    assert_eq!(engine.writer.journal_bytes().unwrap(), bytes);
    assert!(work
        .prepare(
            &mut engine,
            Lane::Redemption,
            Instant::now().checked_add(Duration::from_secs(1)).unwrap()
        )
        .unwrap()
        .is_none());
}
