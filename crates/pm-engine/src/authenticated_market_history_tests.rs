//! One authenticated account crosses market retirement with real signed contexts.
#![allow(clippy::panic)]
use super::*;
use crate::engine::tests::{redemptions as money, Directory};
use crate::history::Event as History;
use pm_types::InstrumentId;

fn enroll(e: &mut Engine, at: u64) {
    let balances = e.account.primary.balances.as_ref().unwrap().binding.clone();
    let auth = e
        .account
        .primary
        .authorizations
        .as_ref()
        .unwrap()
        .binding
        .clone();
    let ids: Vec<_> = e.account.instrument_ids().collect();
    for id in ids {
        if e.account.instrument(id).unwrap().balances.is_none() {
            e.record_balances_for(
                id,
                BalanceEvent::Bind {
                    at,
                    binding: balances.clone(),
                },
            )
            .unwrap();
            e.record_authorizations_for(
                id,
                crate::authorizations::Event::Bind {
                    at,
                    binding: auth.clone(),
                },
            )
            .unwrap();
        }
    }
}
fn scan(e: &mut Engine, token: InstrumentId, at: u64) {
    e.record_history(History::Begin {
        token: token.bytes(),
    })
    .unwrap();
    let generation = e.account.history.as_ref().unwrap().scopes[&token].scan_generation;
    let binding = e.account.opening.clob.as_ref().unwrap();
    e.record_history(History::Page {
        generation,
        page: Box::new(pm_venue::AssetPage {
            provider: binding.provider().unwrap(),
            owner_sha256: binding.owner_sha256,
            wallet: e.account.identity.maker,
            instrument: token.bytes(),
            timestamp: at,
            cursor: "MA==".into(),
            next_cursor: None,
            response_sha256: [10; 32],
            response_len: 100,
            allocations: Vec::new(),
        }),
    })
    .unwrap();
}
fn ready() -> (
    Directory,
    Engine,
    pm_venue::ReceiptEvidence,
    pm_venue::ReceiptEvidence,
) {
    let (dir, mut e, key) = redemption_tests::requested();
    let order = &e.account.execution.orders()[&1];
    let fill = money::fill_receipt(
        &e,
        1,
        order.hash,
        &order.input.token,
        5_000_000,
        2_000_000,
        2_000,
    );
    let conversion = money::proof(&e);
    redemption_tests::submission(&mut e, key, conversion.transaction);
    e.record_redemption(conversion.clone()).unwrap();
    assert!(e.release_automation_cost(1_201_010).unwrap());
    assert!(e.release_automation_cost(1_201_020).unwrap());
    redemption_tests::discover(&mut e, true, 1_202_000);
    enroll(&mut e, 1202);
    e.enable_market_history().unwrap();
    for at in [1202, 1203] {
        money::balance(&mut e, at, at - 1001, 10_462_666, &[0, 0, 0, 0]);
    }
    money::authorize(&mut e, 1203);
    let ids: Vec<_> = e.account.instrument_ids().collect();
    for id in ids {
        scan(&mut e, id, 1203);
    }
    e.automation_event(1_203_000, Source::Clock).unwrap();
    assert_eq!(e.account.market_retirement_candidate(), Some(vec![1]));
    (dir, e, fill, conversion)
}
fn replay(dir: &Directory, e: Engine) {
    let summary = e.account.summary(false).unwrap();
    let digest = e.account.automation_digest().unwrap();
    drop(e);
    for resimulate in [false, true] {
        let e = Engine::load_mode(&dir.0, resimulate).unwrap();
        assert_eq!(e.account.summary(false).unwrap(), summary);
        assert_eq!(e.account.automation_digest().unwrap(), digest);
    }
}
#[test]
fn market_history_retires_all_resident_owners_rotates_primary_and_preserves_exact_cash() {
    let (dir, mut e, fill, conversion) = ready();
    let original = e.account.primary.id;
    let opening = e.account.opening.token.clone();
    e.retire_market_history().unwrap();
    let state = e.account.automation.as_ref().unwrap();
    assert_eq!(
        state
            .config
            .markets
            .iter()
            .map(|m| m.id)
            .collect::<Vec<_>>(),
        vec![2]
    );
    assert!(state.cost_releases.is_empty() && state.budget_taken.is_empty());
    assert!(e.account.redemptions.is_empty() && e.account.redemption_work.is_empty());
    assert_eq!(e.account.instrument_ids().count(), 2);
    assert_ne!(e.account.primary.id, original);
    assert_eq!(e.account.opening.token, opening);
    assert!(e.account.instrument(original).is_err());
    assert_eq!(e.account.execution.book().instruments().count(), 2);
    assert!(e.account.execution.book().ledger(original).is_err());
    assert_eq!(e.account.execution.orders().len(), 0);
    assert_eq!(e.account.execution.book().len(), 0);
    assert_eq!(e.account.receipt_anchors.len(), 0);
    let h = e.account.history.as_ref().unwrap();
    assert_eq!(
        (
            h.markets.groups,
            h.markets.markets,
            h.markets.instruments,
            h.markets.redemptions
        ),
        (1, 1, 2, 1)
    );
    assert_eq!(h.markets.cash_micros, 3_666_666);
    assert_eq!((h.retired, h.executions.count, h.scopes.len()), (2, 2, 2));
    assert_eq!(h.executions.view(0)["assets"], serde_json::json!([]));
    assert_eq!(
        e.account.execution.book().cash().unwrap().micros(),
        10_462_666
    );
    assert_eq!(e.account.execution.book().cash_fees().micros(), 4_000);
    assert_eq!(e.account.available().unwrap(), (10_462_666, 0));
    assert!(e.account.authorization_budget().unwrap().is_some());
    assert_eq!(
        e.account
            .balance_at_for(
                e.account.primary.id,
                pm_venue::BalanceBlock {
                    height: 202,
                    hash: [3; 32],
                    timestamp: 1203
                }
            )
            .unwrap(),
        Some(pm_reconcile::Amounts {
            cash: 10_462_666,
            shares: 0
        })
    );
    assert!(e
        .account
        .balance_at_for(
            e.account.primary.id,
            pm_venue::BalanceBlock {
                height: 199,
                hash: [3; 32],
                timestamp: 1200
            }
        )
        .unwrap()
        .is_none());
    let capsule = e.history.market_view(&e.account, 1).unwrap();
    assert_eq!(capsule["redemptions"][0]["cash_micros"], 3_666_666);
    assert_eq!(capsule["assets"].as_array().unwrap().len(), 2);
    assert_eq!(capsule["work"].as_array().unwrap().len(), 1);
    let journal = fs::read(dir.0.join(SEGMENT)).unwrap();
    e.record_redemption(conversion).unwrap();
    assert_eq!(fs::read(dir.0.join(SEGMENT)).unwrap(), journal);
    e.with_order(1, |engine| {
        assert_eq!(
            engine.account.execution.orders()[&1].intent.instrument(),
            original
        );
        assert_eq!(
            engine
                .account
                .execution
                .book()
                .ledger(original)?
                .inventory()?
                .micros(),
            0
        );
        assert!(engine.account.execution.book().closed(original));
        assert_eq!(engine.account.instrument_ids().count(), 2);
        assert!(engine.account.automation_snapshot().is_err());
        Ok(())
    })
    .unwrap();
    e.apply_receipt(1, fill).unwrap();
    assert!(!e.account.alarm);
    assert!(e.account.historical_instrument.is_none());
    assert_eq!(e.account.execution.book().instruments().count(), 2);
    assert_eq!(
        e.account.execution.book().cash().unwrap().micros(),
        10_462_666
    );
    replay(&dir, e);
}
#[test]
fn market_history_guards_require_post_resolution_scans_and_released_conversion() {
    let (_dir, e, _, _) = ready();
    for fault in [
        "disabled",
        "scan",
        "old-scan",
        "stale",
        "resolution",
        "work",
        "cost",
        "cash-cut",
        "alarm",
        "replacement",
    ] {
        let mut a = e.account.automation_snapshot().unwrap();
        let old = a.primary.id;
        match fault {
            "disabled" => a.history.as_mut().unwrap().markets.enabled = false,
            "scan" => {
                a.history
                    .as_mut()
                    .unwrap()
                    .scopes
                    .get_mut(&old)
                    .unwrap()
                    .completed_at = None
            }
            "old-scan" => {
                a.history
                    .as_mut()
                    .unwrap()
                    .scopes
                    .get_mut(&old)
                    .unwrap()
                    .completed_at = Some(1200)
            }
            "stale" => a.automation.as_mut().unwrap().now = 1_234_000,
            "resolution" => {
                a.automation
                    .as_mut()
                    .unwrap()
                    .cycle
                    .as_mut()
                    .unwrap()
                    .markets
                    .get_mut(&1)
                    .unwrap()
                    .resolution = None
            }
            "work" => a.redemption_work.get_mut(&1).unwrap().submitted = None,
            "cost" => a.automation.as_mut().unwrap().cost_releases.clear(),
            "cash-cut" => a.additional.values_mut().next_back().unwrap().balances = None,
            "alarm" => a.alarm = true,
            "replacement" => {
                for asset in a.additional.values_mut().filter(|a| a.id != old) {
                    asset.authorizations = None;
                }
            }
            _ => panic!("unknown test fault"),
        }
        assert!(a.market_retirement_candidate().is_none(), "{fault}");
    }
}
#[test]
fn market_history_rejects_forged_capsule_and_old_identity_before_any_journal_change() {
    let (dir, mut e, _, _) = ready();
    let journal = fs::read(dir.0.join(SEGMENT)).unwrap();
    assert!(e
        .record_history(History::RetireMarkets {
            markets: vec![1],
            digest: [1; 32]
        })
        .is_err());
    assert_eq!(fs::read(dir.0.join(SEGMENT)).unwrap(), journal);
    e.retire_market_history().unwrap();
    let capsule = e.history.market_view(&e.account, 1).unwrap();
    let current = e
        .account
        .automation
        .as_ref()
        .unwrap()
        .cycle
        .as_ref()
        .unwrap()
        .markets[&2]
        .metadata
        .clone();
    let old = &capsule["markets"][0]["tracked"]["metadata"];
    for key in ["market", "condition", "instrument"] {
        let mut body = serde_json::json!({"id":"3","slug":current.slug,"conditionId":format!("0x{}",hex::encode([5;32])),
            "version":"v2","outcomes":["Up","Down"],"outcomePrices":["0.5","0.5"],"positionIds":["9200","9201"],
            "negRisk":false,"orderPriceMinTickSize":"0.01","orderMinSize":"1","endDate":"1970-01-01T00:25:00Z",
            "active":true,"acceptingOrders":true,"enableOrderBook":true,"closed":false});
        match key {
            "market" => body["id"] = old["id"].clone(),
            "condition" => {
                body["conditionId"] = serde_json::json!(format!("0x{}", hex::encode([3; 32])))
            }
            "instrument" => {
                body["positionIds"][0] = capsule["assets"][0]["config"]["token"].clone();
            }
            _ => panic!("unknown test key"),
        }
        let journal = fs::read(dir.0.join(SEGMENT)).unwrap();
        assert!(
            e.automation_event(
                1_203_001,
                Source::Cycle {
                    source: Box::new(crate::automation::cycle::Input::Reply {
                        reply: pm_feeds::LifecycleReply {
                            request: pm_feeds::LifecycleRequest::Discover {
                                slug: current.slug.clone()
                            },
                            status: 200,
                            body: body.to_string(),
                            fault: None
                        },
                        received_ms: 1_203_001,
                        age_ms: 0,
                        resolution_evidence: None,
                    })
                }
            )
            .is_err(),
            "{key}"
        );
        assert_eq!(fs::read(dir.0.join(SEGMENT)).unwrap(), journal);
    }
    replay(&dir, e);
}
#[test]
fn market_history_late_unknown_fill_is_durable_alarm_and_cannot_recreate_inventory() {
    let (dir, mut e, mut fill, _) = ready();
    e.retire_market_history().unwrap();
    fill.transaction[1] = 99;
    for reading in &mut fill.readings {
        let mut value: serde_json::Value = serde_json::from_str(&reading.receipt).unwrap();
        value["result"]["transactionHash"] =
            serde_json::json!(format!("0x{}", hex::encode(fill.transaction)));
        for log in value["result"]["logs"].as_array_mut().unwrap() {
            log["transactionHash"] =
                serde_json::json!(format!("0x{}", hex::encode(fill.transaction)));
        }
        reading.receipt = value.to_string();
    }
    e.apply_receipt(1, fill).unwrap();
    assert!(e.account.alarm);
    assert_eq!(
        e.account.execution.book().cash().unwrap().micros(),
        10_462_666
    );
    assert_eq!(e.account.execution.book().cash_fees().micros(), 4_000);
    assert_eq!(e.account.instrument_ids().count(), 2);
    assert_eq!(e.account.execution.book().len(), 0);
    assert!(e.account.historical_instrument.is_none());
    replay(&dir, e);
}
#[test]
fn market_history_conversion_requires_a_new_head_scan_after_enrollment() {
    let (dir, mut e, key) = redemption_tests::requested();
    let proof = money::proof(&e);
    redemption_tests::submission(&mut e, key, proof.transaction);
    e.enable_market_history().unwrap();
    let ids: Vec<_> = e.account.instrument_ids().collect();
    for id in &ids {
        scan(&mut e, *id, 1201);
    }
    assert!(!e.account.financial_pending());
    let generation = e.account.history.as_ref().unwrap().scopes[&ids[0]].generation;
    e.record_redemption(proof).unwrap();
    assert!(e.account.financial_pending());
    for id in ids {
        let scope = &e.account.history.as_ref().unwrap().scopes[&id];
        assert_eq!(scope.generation, generation + 1);
        assert_ne!(scope.completed, Some(scope.generation));
        scan(&mut e, id, 1202);
    }
    assert!(!e.account.financial_pending());
    replay(&dir, e);
}
#[test]
fn market_history_per_order_pages_keep_retired_asset_out_of_resident_scopes() {
    let (dir, mut e, _, _) = ready();
    let order = &e.account.execution.orders()[&1];
    let (hash, instrument) = (order.hash, order.intent.instrument());
    e.retire_market_history().unwrap();
    e.record_discovery(DiscoveryRecord::Start { id: 1 })
        .unwrap();
    for (cursor, next) in [("MA==", Some("page2")), ("page2", None)] {
        let binding = e.account.opening.clob.as_ref().unwrap();
        e.record_discovery(DiscoveryRecord::Page {
            id: 1,
            page: Box::new(pm_venue::DiscoveryPage {
                provider: binding.provider().unwrap(),
                owner_sha256: binding.owner_sha256,
                order_hash: hash,
                wallet: e.account.identity.maker,
                instrument: instrument.bytes(),
                buy: true,
                timestamp: 1204,
                cursor: cursor.into(),
                next_cursor: next.map(str::to_owned),
                response_sha256: [9; 32],
                response_len: 100,
                trades: Vec::new(),
            }),
        })
        .unwrap();
        assert_eq!(e.account.history.as_ref().unwrap().scopes.len(), 2);
        assert!(e.account.instrument(instrument).is_err());
        assert!(e.account.historical_instrument.is_none());
        assert_eq!(
            e.read_order(1, |o| Ok(o.discovery.cursor.clone())).unwrap(),
            next.map(str::to_owned)
        );
    }
    assert_eq!(
        e.account.execution.book().cash().unwrap().micros(),
        10_462_666
    );
    replay(&dir, e);
}
#[test]
fn market_history_changed_cold_fill_cannot_change_money_and_cache_damage_stops_owner() {
    let (dir, mut e, _, _) = ready();
    let order = &e.account.execution.orders()[&1];
    let changed = money::fill_receipt(
        &e,
        1,
        order.hash,
        &order.input.token,
        5_000_000,
        2_000_001,
        2_000,
    );
    e.retire_market_history().unwrap();
    e.apply_receipt(1, changed).unwrap();
    assert!(e.account.alarm);
    assert_eq!(
        e.account.execution.book().cash().unwrap().micros(),
        10_462_666
    );
    assert_eq!(e.account.execution.book().cash_fees().micros(), 4_000);
    let before = e.account.summary(false).unwrap();
    for directory in fs::read_dir(dir.0.join("evidence")).unwrap() {
        for file in fs::read_dir(directory.unwrap().path()).unwrap() {
            let file = file.unwrap();
            if file.file_name().to_str().unwrap().starts_with("b-") {
                fs::write(file.path(), b"bad").unwrap();
            }
        }
    }
    assert!(e.history.market_view(&e.account, 1).is_err());
    assert!(e.history.check().is_err());
    assert_eq!(e.account.summary(false).unwrap(), before);
    drop(e);
    let mut e = Engine::load_mode(&dir.0, true).unwrap();
    assert_eq!(e.account.summary(false).unwrap(), before);
    assert_eq!(e.history.market_view(&e.account, 1).unwrap()["ordinal"], 1);
}
#[test]
fn market_history_conversion_identity_group_is_transitive_and_rejects_unmanaged_assets() {
    let (_dir, mut e, _, _) = ready();
    discover(&mut e, 3, 1203);
    let mut a = e.account.automation_snapshot().unwrap();
    let markets = a.automation.as_ref().unwrap().config.markets.clone();
    // Test only the grouping algorithm; these altered copies are never journaled
    // or represented as verified economic conversions.
    a.redemptions[0].positions[1].instrument = markets[1].token(Leg::Up).unwrap().bytes();
    let mut next = a.redemptions[0].clone();
    next.transaction = [6; 32];
    next.positions[0].instrument = markets[1].token(Leg::Down).unwrap().bytes();
    next.positions[1].instrument = markets[2].token(Leg::Up).unwrap().bytes();
    a.redemptions.push(next);
    assert_eq!(a.retirement_group(1).unwrap(), vec![1, 2, 3]);
    assert_eq!(a.retirement_group(3).unwrap(), vec![1, 2, 3]);
    a.redemptions[1].positions[1].instrument = [99; 32];
    assert!(a.retirement_group(1).is_err());
}

fn iso(at: u64) -> String {
    assert!(at < 86400);
    format!(
        "1970-01-01T{:02}:{:02}:{:02}Z",
        at / 3600,
        (at / 60) % 60,
        at % 60
    )
}
fn discover(e: &mut Engine, id: u64, at: u64) {
    let start = 900 + (id - 1) * 300;
    let condition = pm_codec::sha256(&id.to_le_bytes());
    let slug = format!("btc-updown-5m-{start}");
    let body = serde_json::json!({"id":id.to_string(),"slug":slug,"conditionId":format!("0x{}",hex::encode(condition)),
        "version":"v2","outcomes":["Up","Down"],"outcomePrices":["0.5","0.5"],"positionIds":[(10000+id*2).to_string(),(10001+id*2).to_string()],
        "negRisk":false,"orderPriceMinTickSize":"0.01","orderMinSize":"1","endDate":iso(start+300),
        "active":true,"acceptingOrders":true,"enableOrderBook":true,"closed":false});
    e.automation_event(
        at * 1000,
        Source::Cycle {
            source: Box::new(crate::automation::cycle::Input::Reply {
                reply: pm_feeds::LifecycleReply {
                    request: pm_feeds::LifecycleRequest::Discover { slug },
                    status: 200,
                    body: body.to_string(),
                    fault: None,
                },
                received_ms: at * 1000,
                age_ms: 0,
                resolution_evidence: None,
            }),
        },
    )
    .unwrap();
}
fn resolve(e: &mut Engine, id: u64, at: u64) {
    let data = e
        .account
        .automation
        .as_ref()
        .unwrap()
        .cycle
        .as_ref()
        .unwrap()
        .markets[&id]
        .metadata
        .clone();
    let body = serde_json::json!({"data":[{"condition_id":format!("0x{}",hex::encode(data.condition)),"status":"resolved","payouts":[1000000,0],
        "resolved_at":iso(data.end_ns/1_000_000_000),"resolved_block":300+id,"transaction_hash":format!("0x{}",hex::encode(pm_codec::sha256(&id.to_be_bytes()))),
        "log_index":"1","market_type":"BINARY","resolution_source":"reported"}]});
    e.automation_event(
        at * 1000,
        Source::Cycle {
            source: Box::new(crate::automation::cycle::Input::Reply {
                reply: pm_feeds::LifecycleReply {
                    request: pm_feeds::LifecycleRequest::Resolve {
                        condition: data.condition,
                    },
                    status: 200,
                    body: body.to_string(),
                    fault: None,
                },
                received_ms: at * 1000,
                age_ms: 0,
                resolution_evidence: None,
            }),
        },
    )
    .unwrap();
}
fn roll(e: &mut Engine, next: u64) {
    let at = e.account.automation.as_ref().unwrap().now / 1000;
    discover(e, next, at);
    enroll(e, at);
    let end = 900 + (next - 1) * 300;
    resolve(e, next - 1, end + 1);
    for offset in [1, 2] {
        money::balance(
            e,
            end + offset,
            400 + next * 2 + offset,
            10_462_666,
            &[0, 0, 0, 0],
        );
    }
    money::authorize(e, end + 2);
    let ids: Vec<_> = e.account.instrument_ids().collect();
    for id in ids {
        scan(e, id, end + 2);
    }
    e.automation_event((end + 2) * 1000, Source::Clock).unwrap();
    assert_eq!(
        e.account.market_retirement_candidate(),
        Some(vec![next - 1])
    );
    assert_eq!(e.account.instrument_ids().count(), 4);
    e.retire_market_history().unwrap();
    assert_eq!(e.account.instrument_ids().count(), 2);
    assert_eq!(e.account.execution.book().instruments().count(), 2);
    let h = e.account.history.as_ref().unwrap();
    assert_eq!(h.markets.markets, next - 1);
    assert_eq!(h.scopes.len(), 2);
    assert_eq!(e.account.redemption_balances.len(), 2);
    assert!(e.account.redemption_work.is_empty() && e.account.redemptions.is_empty());
    assert_eq!(
        e.account.execution.book().cash().unwrap().micros(),
        10_462_666
    );
    assert_eq!(e.account.execution.book().cash_fees().micros(), 4_000);
}
#[test]
fn market_history_reuses_account_across_multiple_lifecycle_rounds() {
    let (dir, mut e, fill, _) = ready();
    e.retire_market_history().unwrap();
    for next in 3..=5 {
        roll(&mut e, next);
    }
    e.apply_receipt(1, fill).unwrap();
    assert!(!e.account.alarm);
    replay(&dir, e);
}
#[test]
#[ignore = "isolated 132-window capacity and replay acceptance"]
fn market_history_crosses_original_instrument_capacity() {
    let (dir, mut e, fill, conversion) = ready();
    e.retire_market_history().unwrap();
    for next in 3..=132 {
        roll(&mut e, next);
    }
    assert_eq!(e.account.history.as_ref().unwrap().markets.instruments, 262);
    e.apply_receipt(1, fill).unwrap();
    e.record_redemption(conversion).unwrap();
    assert!(!e.account.alarm && !e.account.financial_pending());
    assert_eq!(e.history.market_view(&e.account, 1).unwrap()["ordinal"], 1);
    assert_eq!(
        e.history.market_view(&e.account, 131).unwrap()["ordinal"],
        131
    );
    replay(&dir, e);
}
#[cfg(feature = "fault-injection")]
#[test]
#[ignore = "external SIGKILL matrix supplies directory and operation"]
fn market_history_process_fixture() {
    let path = std::path::PathBuf::from(std::env::var("PM_MARKET_HISTORY_DIR").unwrap());
    match std::env::var("PM_MARKET_HISTORY_MODE").unwrap().as_str() {
        "legacy" => {
            let (dir, mut e, key) = redemption_tests::requested();
            let proof = money::proof(&e);
            redemption_tests::submission(&mut e, key, proof.transaction);
            e.record_redemption(proof).unwrap();
            drop(e);
            fs::create_dir(&path).unwrap();
            fs::copy(dir.0.join(SEGMENT), path.join(SEGMENT)).unwrap();
        }
        "seed" => {
            let (dir, mut e, fill, conversion) = ready();
            let ids: Vec<_> = e.account.execution.orders().keys().copied().collect();
            for id in ids {
                e.record_history(e.history.retire_event(&e.account, id).unwrap())
                    .unwrap();
            }
            let keys: Vec<_> = e
                .account
                .execution
                .book()
                .trades()
                .map(|(k, _)| *k)
                .collect();
            for key in keys {
                e.record_history(e.history.retire_execution_event(&e.account, key).unwrap())
                    .unwrap();
            }
            drop(e);
            fs::create_dir(&path).unwrap();
            fs::copy(dir.0.join(SEGMENT), path.join(SEGMENT)).unwrap();
            // Journal roots accept only chain entries and dedicated evidence directories.
            let evidence = path.join("evidence");
            fs::create_dir(&evidence).unwrap();
            fs::write(
                evidence.join("old-fill.json"),
                serde_json::to_vec(&fill).unwrap(),
            )
            .unwrap();
            fs::write(
                evidence.join("old-conversion.json"),
                serde_json::to_vec(&conversion).unwrap(),
            )
            .unwrap();
        }
        "retire" => {
            let mut e = Engine::load(&path).unwrap();
            e.retire_market_history().unwrap();
        }
        "late" => {
            let mut e = Engine::load(&path).unwrap();
            let evidence = path.join("evidence");
            e.apply_receipt(
                1,
                serde_json::from_slice(&fs::read(evidence.join("old-fill.json")).unwrap()).unwrap(),
            )
            .unwrap();
            e.record_redemption(
                serde_json::from_slice(&fs::read(evidence.join("old-conversion.json")).unwrap())
                    .unwrap(),
            )
            .unwrap();
            assert!(!e.account.alarm);
        }
        other => panic!("market history fixture mode {other}"),
    }
}
