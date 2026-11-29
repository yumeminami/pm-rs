//! Group publication preserves ordinary record bytes, holds and crash prefixes.
#![allow(clippy::indexing_slicing)]
use super::*;
use crate::engine::tests::{portfolio, Directory};

fn copy_journal(from: &Path, to: &Path) {
    fs::create_dir(to).unwrap();
    fs::copy(from.join(SEGMENT), to.join(SEGMENT)).unwrap();
}
fn seeded(count: u64) -> (Directory, Engine) {
    let (dir, mut engine) = portfolio::ready();
    for id in 1..=count {
        batches::add_order(&mut engine, id, "1234");
    }
    (dir, engine)
}
fn pages(engine: &mut Engine, rows: u64) -> Vec<DiscoveryRecord> {
    let mut work = maintenance(engine);
    let job = work.page_job(engine, Instant::now()).unwrap().unwrap();
    let Job::Page { orders, .. } = &job else {
        panic!("page job");
    };
    orders
        .iter()
        .zip(pages_for(engine, &job, None))
        .map(|(order, mut page)| {
            page.trades = (0..rows)
                .map(|n| pm_venue::DiscoveredTrade {
                    trade_id: format!("{n:0128}"),
                    transaction: None,
                    quantity_micros: 1,
                    price_pips: 4000,
                    match_time: 1700000001,
                    stage: pm_venue::TradeStage::Pending,
                })
                .collect();
            // These are independent projected records for the publication
            // oracle, not a claim that one HTTP body contains all these rows.
            let body = serde_json::to_vec(&page.trades).unwrap();
            page.response_len = body.len();
            page.response_sha256 = pm_codec::sha256(&body);
            DiscoveryRecord::Page {
                id: order.id,
                page: Box::new(page),
            }
        })
        .collect()
}

#[test]
fn record_and_byte_bounded_groups_match_sequential_publication_and_replay() {
    let (dir, mut engine) = seeded(33);
    let records = pages(&mut engine, 1000);
    let bytes: usize = records.iter().map(|r| payload(r).unwrap().len()).sum();
    assert!(u64::try_from(bytes).unwrap() > pm_codec::MAX_ROUND_BYTES);
    let reference = Directory(dir.0.with_extension("reference"));
    copy_journal(&dir.0, &reference.0);
    let mut sequential = Engine::load(&reference.0).unwrap();
    for record in &records {
        sequential
            .record_discovery(serde_json::from_slice(&serde_json::to_vec(record).unwrap()).unwrap())
            .unwrap();
    }
    engine.record_discovery_batch(&records).unwrap();
    let expected = sequential.account.summary(false).unwrap();
    assert_eq!(engine.account.summary(false).unwrap(), expected);
    assert_eq!(
        engine.account.execution.book().cash().unwrap().micros(),
        10_000_000
    );
    assert!(engine.account.financial_pending());
    assert_eq!(
        fs::read(dir.0.join(SEGMENT)).unwrap(),
        fs::read(reference.0.join(SEGMENT)).unwrap()
    );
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
fn invalid_member_or_existing_round_never_publishes_a_prefix() {
    let (dir, mut engine) = seeded(2);
    let before = engine.account.summary(false).unwrap();
    let journal = fs::read(dir.0.join(SEGMENT)).unwrap();
    for records in [
        vec![],
        vec![
            DiscoveryRecord::Start { id: 1 },
            DiscoveryRecord::Start { id: 1 },
        ],
        vec![
            DiscoveryRecord::Start { id: 1 },
            DiscoveryRecord::Start { id: 99 },
        ],
        vec![
            DiscoveryRecord::Start { id: 1 },
            DiscoveryRecord::Fault {
                id: 2,
                message: "not started".into(),
            },
        ],
        (1..=513).map(|id| DiscoveryRecord::Start { id }).collect(),
    ] {
        assert!(engine.record_discovery_batch(&records).is_err());
        assert_eq!(engine.account.summary(false).unwrap(), before);
        assert_eq!(fs::read(dir.0.join(SEGMENT)).unwrap(), journal);
    }
    append(&mut engine.writer, 6, &DiscoveryRecord::Start { id: 1 }).unwrap();
    assert!(engine
        .record_discovery_batch(&[DiscoveryRecord::Start { id: 2 }])
        .is_err());
    assert_eq!(fs::read(dir.0.join(SEGMENT)).unwrap(), journal);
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
fn merge_conflict_remains_durable_without_discarding_another_order() {
    let (dir, mut engine) = seeded(2);
    let original = pages(&mut engine, 1);
    engine.record_discovery_batch(&original).unwrap();
    let mut changed = pages(&mut engine, 2);
    let DiscoveryRecord::Page { page, .. } = &mut changed[0] else {
        panic!("page");
    };
    page.trades[0].price_pips = 5000;
    engine.record_discovery_batch(&changed).unwrap();
    assert!(engine.account.alarm);
    assert!(engine.account.execution.orders()[&1]
        .discovery
        .error
        .is_some());
    assert_eq!(
        engine.account.execution.orders()[&1].discovery.trades.len(),
        1
    );
    assert_eq!(
        engine.account.execution.orders()[&2].discovery.trades.len(),
        2
    );
    assert_eq!(
        engine.account.execution.book().cash().unwrap().micros(),
        10_000_000
    );
    let expected = engine.account.summary(false).unwrap();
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

#[cfg(feature = "fault-injection")]
#[test]
#[ignore = "independent process oracle supplies directory and mode"]
fn discovery_batch_process_fixture() {
    let path = std::path::PathBuf::from(std::env::var("PM_DISCOVERY_BATCH_DIR").unwrap());
    match std::env::var("PM_DISCOVERY_BATCH_MODE").unwrap().as_str() {
        "seed" => {
            let (dir, mut engine) = seeded(33);
            let starts: Vec<_> = (1..=33).map(|id| DiscoveryRecord::Start { id }).collect();
            engine.record_discovery_batch(&starts).unwrap();
            drop(engine);
            copy_journal(&dir.0, &path);
        }
        "apply" => {
            let mut engine = Engine::load(&path).unwrap();
            let mut work = maintenance(&mut engine);
            let started = Instant::now();
            let job = work.page_job(&mut engine, started).unwrap().unwrap();
            let mut pages = pages_for(&engine, &job, None);
            for page in &mut pages {
                page.trades.push(pm_venue::DiscoveredTrade {
                    trade_id: "process-fill".into(),
                    transaction: Some([0x44; 32]),
                    quantity_micros: 10_000,
                    price_pips: 4400,
                    match_time: 1700000001,
                    stage: pm_venue::TradeStage::Confirmed,
                });
            }
            work.complete(&mut engine, job, Outcome::Page(Ok(pages)), started)
                .unwrap();
            assert!(work.fresh(&engine.account));
            println!("{}", engine.account.summary(false).unwrap());
        }
        mode => panic!("unknown process fixture mode {mode}"),
    }
}
