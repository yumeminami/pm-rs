//! One journal, known money, durable archival and late historical observations.
#![allow(
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing
)]
use super::{
    archive::Key,
    config::{Config, Leg, Symbol},
    cycle::Policy,
    owner::Owner,
    state::{Event, Input},
};
use pm_feeds::{LifecycleReply, LifecycleRequest};
use serde_json::{json, Value};
use std::{
    fs,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};
struct Home(PathBuf);
impl Home {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!(
                "pm-archive-owner-{}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            )))
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        if self.0.exists() {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }
}
fn iso(s: u64) -> String {
    format!(
        "1970-01-01T{:02}:{:02}:{:02}Z",
        s / 3600,
        (s / 60) % 60,
        s % 60
    )
}
fn condition(id: u64) -> [u8; 32] {
    let mut c = [0; 32];
    c[24..].copy_from_slice(&id.to_be_bytes());
    c
}
fn start(id: u64) -> u64 {
    1200 + (id - 1) * 300
}
fn metadata(id: u64) -> Value {
    json!({"id":id.to_string(),"slug":format!("btc-updown-5m-{}",start(id)),"conditionId":format!("0x{}",hex::encode(condition(id))),"version":"v1","outcomes":["Up","Down"],"outcomePrices":["0.5","0.5"],"clobTokenIds":[(id*2-1).to_string(),(id*2).to_string()],"negRisk":false,"orderPriceMinTickSize":"0.01","orderMinSize":"1","endDate":iso(start(id)+300),"active":true,"acceptingOrders":true,"enableOrderBook":true,"closed":false})
}
fn reply(request: LifecycleRequest, body: Value, at: u64) -> Input {
    Input::CycleReply {
        reply: LifecycleReply {
            request,
            status: 200,
            body: body.to_string(),
            fault: None,
        },
        received_ms: at,
        age_ms: 0,
    }
}
fn discover(data: Value, at: u64) -> Input {
    reply(
        LifecycleRequest::Discover {
            slug: data["slug"].as_str().unwrap().into(),
        },
        data,
        at,
    )
}
fn resolve(id: u64, payouts: [i64; 2], at: u64) -> Input {
    reply(
        LifecycleRequest::Resolve {
            condition: condition(id),
        },
        json!({"data":[{"condition_id":format!("0x{}",hex::encode(condition(id))),"status":"resolved","payouts":payouts,"resolved_at":iso(start(id)+300),"resolved_block":id,"transaction_hash":format!("0x{}","07".repeat(32)),"log_index":"0","market_type":"BINARY","resolution_source":"reported"}]}),
        at,
    )
}
fn apply(owner: &mut Owner, at: u64, input: Input) {
    owner
        .apply(Event {
            sequence: owner.state.sequence + 1,
            at_ms: at,
            input,
        })
        .unwrap();
}
fn init(home: &Home) -> Owner {
    let mut c: Config =
        serde_json::from_str(include_str!("../../../../fixtures/paired/config.json")).unwrap();
    c.markets.clear();
    c.cash_micros = 100_000_000;
    c.optimistic = true;
    c.params.shrink_ppt = 1_000_000_000_000;
    let mut owner = Owner::init(&home.0, c).unwrap();
    let policy = Policy {
        version: 1,
        symbols: vec![Symbol::Btc],
        gamma_origin: "https://gamma-api.polymarket.com".into(),
        data_origin: "https://data-api.polymarket.com".into(),
        book_provider: [7; 32],
        quote_delay_s: 0,
        quote_cutoff_s: 0,
        settlement_delay_ms: 1000,
        btc5_trial_start_s: None,
        dual_mm_btc5: None,
        wvm_btc5: None,
    };
    apply(&mut owner, 1_200_000, Input::CycleStart { policy });
    owner
}
fn window(owner: &mut Owner, id: u64) {
    let at = (start(id) * 1000).max(owner.state.now);
    apply(owner, at, discover(metadata(id), at));
    apply(
        owner,
        at,
        Input::Reference {
            symbol: Symbol::Btc,
            twap: false,
            points: (start(id) - 60..=at / 1000)
                .map(|t| {
                    (
                        t * 1000,
                        100_000_000_000 + if t % 2 == 0 { 0 } else { 8_000_000 },
                    )
                })
                .collect(),
        },
    );
    apply(
        owner,
        at,
        Input::Reference {
            symbol: Symbol::Btc,
            twap: true,
            points: vec![(start(id) * 1000, 100_000_000_000)],
        },
    );
    for leg in [Leg::Up, Leg::Down] {
        apply(
            owner,
            at,
            Input::Book {
                market: id,
                leg,
                source_ms: at,
                bids: vec![(4000, 20_000_000)],
                asks: vec![(6000, 20_000_000)],
            },
        );
    }
    apply(owner, at, Input::Resume);
    apply(owner, at + 250, Input::Clock);
    apply(
        owner,
        at + 251,
        Input::Trade {
            market: id,
            leg: Leg::Up,
            source_ms: at + 251,
            sell_aggressor: true,
            price_pips: 4000,
            qty_micros: 10_000_000,
        },
    );
    apply(owner, at + 252, Input::Pause);
    if id == 2 {
        apply(
            owner,
            at + 252,
            Input::Finality {
                execution: 2,
                reversed: true,
            },
        );
    }
    let end = (start(id) + 300) * 1000 + 1000;
    apply(owner, end, resolve(id, [1_000_000, 0], end));
}
// Populate history without manufacturing executions or bypassing the owner.
fn empty_window(owner: &mut Owner, id: u64) {
    let at = (start(id) * 1000).max(owner.state.now);
    apply(owner, at, discover(metadata(id), at));
    let end = (start(id) + 300) * 1000 + 1000;
    apply(owner, end, resolve(id, [1_000_000, 0], end));
}

#[test]
fn effective_revision_survives_rollover_archive_and_owner_reconstruction() {
    let home = Home::new();
    let mut owner = init(&home);
    window(&mut owner, 1);
    let current = owner.state.effective_parameters();
    let mut document = current.document.clone();
    document.reference = "synthetic-archive-parameters".into();
    document.profiles[0].base_qty_micros = 3_000_000;
    let at = owner.state.now;
    apply(
        &mut owner,
        at,
        Input::Parameters {
            expected: super::owner::hash(&current).unwrap(),
            document,
        },
    );
    let parameters = owner.state.parameter_view().unwrap();
    let cash = owner.state.execution.book().cash().unwrap();
    for id in 2..=65 {
        empty_window(&mut owner, id);
    }
    assert_eq!(owner.state.parameter_view().unwrap(), parameters);
    assert_eq!(owner.state.execution.book().cash().unwrap(), cash);
    assert_eq!(owner.state.history.as_ref().unwrap().markets, 2);
    assert_eq!(
        owner
            .archive_lookup(Key::Market(1))
            .unwrap()
            .unwrap()
            .executions[0]
            .cash,
        4_000_000
    );
    let digest = owner.state.digest().unwrap();
    drop(owner);
    for resim in [false, true] {
        let recovered = Owner::load(&home.0, resim).unwrap();
        assert_eq!(recovered.state.parameter_view().unwrap(), parameters);
        assert_eq!(recovered.state.digest().unwrap(), digest);
        assert_eq!(recovered.state.execution.book().cash().unwrap(), cash);
    }
}

#[test]
fn budget_fill_payout_and_historical_finality_survive_market_archival() {
    let home = Home::new();
    let mut owner = init(&home);
    let current = owner.state.effective_parameters();
    let mut document = current.document.clone();
    for p in &mut document.profiles {
        p.shrink_ppt = 0;
        p.maker_edge_ppt = 1_000_000_000_000;
        p.base_qty_micros = 2_000_000;
        p.fee_rate_ppt = 100_000_000_000;
    }
    document.v3_budget_taker = Some(crate::strategy_runtime::budget::Profile {
        version: 1,
        share_limits: crate::strategy_runtime::budget::ShareLimits::NominalTargets,
        btc_cash_cap_micros: 400_000,
        eth_cash_cap_micros: 0,
        fee_rate_bound_ppt: 100_000_000_000,
    });
    apply(
        &mut owner,
        1_200_000,
        Input::Parameters {
            expected: super::owner::hash(&current).unwrap(),
            document,
        },
    );
    apply(&mut owner, 1_200_000, discover(metadata(1), 1_200_000));
    for twap in [false, true] {
        let points = if twap {
            vec![(1_200_000, 90_000_000_000)]
        } else {
            (1180..=1200)
                .map(|t| {
                    (
                        t * 1000,
                        100_000_000_000 + if t % 2 == 0 { 0 } else { 8_000_000 },
                    )
                })
                .collect()
        };
        apply(
            &mut owner,
            1_200_000,
            Input::Reference {
                symbol: Symbol::Btc,
                twap,
                points,
            },
        );
    }
    for leg in [Leg::Up, Leg::Down] {
        apply(
            &mut owner,
            1_200_000,
            Input::Book {
                market: 1,
                leg,
                source_ms: 1_200_000,
                bids: vec![(500, 20_000_000)],
                asks: vec![(2000, 20_000_000)],
            },
        );
    }
    apply(&mut owner, 1_200_000, Input::Resume);
    apply(
        &mut owner,
        1_200_250,
        Input::Book {
            market: 1,
            leg: Leg::Up,
            source_ms: 1_200_250,
            bids: vec![(500, 20_000_000)],
            asks: vec![(1000, 20_000_000)],
        },
    );
    apply(&mut owner, 1_200_251, Input::Pause);
    apply(&mut owner, 1_501_000, resolve(1, [1_000_000, 0], 1_501_000));
    // 100 - 0.40 - 0.036 + 4 winning shares = 103.564, including final fees.
    assert_eq!(
        owner.state.execution.book().settled_cash().micros(),
        103_564_000
    );
    for id in 2..=65 {
        empty_window(&mut owner, id);
    }
    let capsule = owner.archive_lookup(Key::Market(1)).unwrap().unwrap();
    let row = &capsule.executions[0];
    assert_eq!(
        (row.shares, row.cash, row.fee),
        (4_000_000, 400_000, 36_000)
    );
    assert_eq!(row.status, super::state::Finality::Final);
    assert!(!owner.state.config.markets.iter().any(|m| m.id == 1));
    let now = owner.state.now;
    apply(
        &mut owner,
        now,
        Input::Finality {
            execution: 1,
            reversed: false,
        },
    );
    let digest = owner.state.digest().unwrap();
    assert!(owner
        .apply(Event {
            sequence: owner.state.sequence + 1,
            at_ms: now,
            input: Input::Finality {
                execution: 1,
                reversed: true
            },
        })
        .is_err());
    assert_eq!(owner.state.digest().unwrap(), digest);
    drop(owner);
    for resim in [false, true] {
        let mut recovered = Owner::load(&home.0, resim).unwrap();
        assert_eq!(recovered.state.digest().unwrap(), digest);
        assert_eq!(
            recovered.state.execution.book().settled_cash().micros(),
            103_564_000
        );
        assert_eq!(
            recovered.state.execution.book().cash_fees().micros(),
            36_000
        );
        assert_eq!(
            recovered
                .archive_lookup(Key::Execution(1))
                .unwrap()
                .unwrap(),
            capsule
        );
    }
}

#[test]
fn archive_record_and_context_cannot_omit_or_replace_derived_evidence() {
    let home = Home::new();
    let mut owner = init(&home);
    window(&mut owner, 1);
    for id in 2..=63 {
        empty_window(&mut owner, id);
    }
    let before = owner.state.clone();
    let event = Event {
        sequence: before.sequence + 1,
        at_ms: before.now,
        input: discover(metadata(64), before.now),
    };
    let (next, record, capsule) = before
        .plan_archived(event, &super::archive::Historical::default())
        .unwrap();
    let capsule = capsule.unwrap();
    assert_eq!(record.paired_event, 3);
    assert_eq!(capsule.market.id, 1);
    for resim in [false, true] {
        let mut replay = before.clone();
        replay.replay(&record, resim).unwrap();
        assert_eq!(replay.digest().unwrap(), next.digest().unwrap());
        for case in 0..5 {
            let mut bad = record.clone();
            match case {
                0 => bad.archive = None,
                1 => bad.archive.as_mut().unwrap().sha256[0] ^= 1,
                2 => bad.archive.as_mut().unwrap().ordinal += 1,
                3 => bad.archive.as_mut().unwrap().market = 2,
                _ => bad.paired_event = 2,
            }
            assert!(before.clone().replay(&bad, resim).is_err());
        }
    }
    let event = Event {
        sequence: next.sequence + 1,
        at_ms: next.now,
        input: Input::Finality {
            execution: 1,
            reversed: false,
        },
    };
    assert!(next.plan(event.clone()).is_err());
    let mut historical = super::archive::Historical {
        input_hash: Some(super::owner::hash(&event).unwrap()),
        execution: Some(capsule.executions[0].clone()),
        ..Default::default()
    };
    next.plan_archived(event.clone(), &historical).unwrap();
    historical.input_hash.as_mut().unwrap()[0] ^= 1;
    assert!(next.plan_archived(event, &historical).is_err());

    // A paid flag alone cannot evict a provisional row or active order. Other
    // paid markets remain eligible; disabling every payout removes all choices.
    let mut blocked = before.clone();
    blocked
        .ingest_with_history(&record.input, &super::archive::Historical::default())
        .unwrap();
    let mut bound = blocked.clone();
    // Construct the retained subscription independently of cycle restart's
    // current-window selection; reclamation must wait for its actual removal.
    let cycle = bound.cycle.take();
    bound
        .ingest_source(&Input::StreamStart {
            uid: 42,
            bindings: super::sources::Bindings {
                version: 1,
                reference_provider: [8; 32],
                symbols: vec![pm_feeds::ReferenceSymbol::Btc],
                books: [Leg::Up, Leg::Down]
                    .into_iter()
                    .map(|leg| super::sources::PairedBinding {
                        market: 1,
                        leg,
                        book: pm_feeds::BookBinding {
                            version: 2,
                            provider: [7; 32],
                            condition: condition(1),
                            instrument: bound.market(1).unwrap().token(leg).unwrap().bytes(),
                        },
                    })
                    .collect(),
            },
        })
        .unwrap();
    bound.cycle = cycle;
    assert_eq!(bound.archive_candidate(), Some(2));
    blocked.rows[0].status = super::state::Finality::Provisional;
    assert_eq!(blocked.archive_candidate(), Some(2));
    blocked.rows[0].status = super::state::Finality::Final;
    let old = blocked
        .execution
        .orders()
        .values()
        .find(|o| o.spec.market == 1)
        .unwrap();
    let ceiling = old.core().risk().ceiling().unwrap();
    let mut spec = old.spec.clone();
    spec.id = blocked.next_id;
    let intent = blocked.intent(&spec).unwrap();
    // Adversarial archive fixture: a new resident order still awaits delivery.
    // Admission uses the normal owner; no existing execution counters are reset.
    blocked
        .execution
        .insert(
            super::state::Order::new(
                pm_risk::OrderRisk::cash_ceiling(intent, ceiling).unwrap(),
                super::state::OrderData {
                    spec,
                    cancel_at: None,
                    reason: String::new(),
                },
            )
            .unwrap(),
        )
        .unwrap();
    assert_ne!(blocked.archive_candidate(), Some(1));
    for m in blocked.cycle.as_mut().unwrap().markets.values_mut() {
        m.payout = None;
    }
    assert_eq!(blocked.archive_candidate(), None);
}

#[test]
fn owner_stops_on_missing_history_or_corrupt_capsule_and_rebuilds_from_journal() {
    for capsule_damage in [false, true] {
        let home = Home::new();
        let mut owner = init(&home);
        window(&mut owner, 1);
        for id in 2..=74 {
            empty_window(&mut owner, id);
        }
        let first = owner.archive_lookup(Key::Ordinal(1)).unwrap().unwrap();
        // Remove ordinal 1 from the fixed eight-capsule RAM cache.
        for ordinal in 2..=11 {
            owner
                .archive_lookup(Key::Ordinal(ordinal))
                .unwrap()
                .unwrap();
        }
        let root = fs::read_dir(home.0.join("evidence"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        if capsule_damage {
            fs::write(
                root.join(format!("v-{}", hex::encode(first.record().unwrap().sha256))),
                b"{}",
            )
            .unwrap();
        } else {
            let key = Key::Execution(1).hash().unwrap();
            let shard = u16::from_be_bytes([key[0], key[1]]) / 16;
            fs::remove_file(root.join(format!("b-{shard:03x}"))).unwrap();
        }
        let digest = owner.state.digest().unwrap();
        let segment = home.0.join("seg-00000000000000000001.pmj");
        let bytes = fs::read(&segment).unwrap();
        let event = Event {
            sequence: owner.state.sequence + 1,
            at_ms: owner.state.now,
            input: Input::Finality {
                execution: 1,
                reversed: false,
            },
        };
        assert!(owner.apply(event.clone()).is_err());
        assert!(owner.info(false).is_err());
        assert!(owner
            .apply(Event {
                input: Input::Clock,
                ..event.clone()
            })
            .is_err());
        assert_eq!(owner.state.digest().unwrap(), digest);
        assert_eq!(fs::read(&segment).unwrap(), bytes);
        drop(owner);
        let mut recovered = Owner::load(&home.0, true).unwrap();
        assert_eq!(recovered.state.digest().unwrap(), digest);
        recovered.apply(event).unwrap();
        assert_eq!(
            recovered.state.execution.book().cash().unwrap().micros(),
            106_000_000
        );
        // Valid disappearance is an outcome conflict; a transient HTTP error
        // remains only an observation fault and cannot rewrite the payout.
        let at = recovered.state.now;
        let mut http = resolve(1, [1_000_000, 0], at);
        if let Input::CycleReply { reply, .. } = &mut http {
            reply.status = 503;
        }
        apply(&mut recovered, at, http);
        assert!(!recovered.state.cycle.as_ref().unwrap().halted);
        apply(
            &mut recovered,
            at,
            reply(
                LifecycleRequest::Resolve {
                    condition: condition(1),
                },
                json!({"data": []}),
                at,
            ),
        );
        assert!(recovered.state.cycle.as_ref().unwrap().halted);
        assert_eq!(
            recovered.state.execution.book().cash().unwrap().micros(),
            106_000_000
        );
    }
}
#[test]
fn more_than_128_markets_keep_one_account_and_all_historical_guards() {
    let home = Home::new();
    let mut owner = init(&home);
    for id in 1..=140 {
        window(&mut owner, id);
    }
    assert_eq!(
        owner.state.execution.book().cash().unwrap().micros(),
        934_000_000
    );
    assert_eq!(owner.state.realized().unwrap(), 834_000_000);
    assert_eq!(owner.state.execution_count().unwrap(), 140);
    assert_eq!(owner.state.config.markets.len(), 63);
    assert_eq!(owner.state.rows.len(), 63);
    assert_eq!(owner.state.history.as_ref().unwrap().markets, 77);
    assert_eq!(owner.state.history.as_ref().unwrap().executions, 77);
    assert_eq!(owner.state.holds().unwrap(), 0);
    for key in [
        Key::Market(1),
        Key::Slug(metadata(1)["slug"].as_str().unwrap().into()),
        Key::Condition(condition(1)),
        Key::Instrument(
            owner
                .archive_lookup(Key::Ordinal(1))
                .unwrap()
                .unwrap()
                .market
                .token(Leg::Up)
                .unwrap()
                .bytes(),
        ),
        Key::Execution(1),
        Key::Ordinal(1),
    ] {
        let archived = owner.archive_lookup(key).unwrap().unwrap();
        assert_eq!(archived.market.id, 1);
        assert_eq!(archived.executions.len(), 1);
        assert_eq!(archived.executions[0].id, 1);
        assert_eq!(archived.tracked.payout.unwrap().realized_micros, 6_000_000);
    }
    let at = owner.state.now;
    apply(
        &mut owner,
        at,
        Input::Finality {
            execution: 1,
            reversed: false,
        },
    );
    apply(
        &mut owner,
        at,
        Input::Finality {
            execution: 2,
            reversed: true,
        },
    );
    let digest = owner.state.digest().unwrap();
    let segment = home.0.join("seg-00000000000000000001.pmj");
    let size = fs::metadata(&segment).unwrap().len();
    for (execution, reversed) in [(1, true), (2, false), (141, false)] {
        assert!(owner
            .apply(Event {
                sequence: owner.state.sequence + 1,
                at_ms: at,
                input: Input::Finality {
                    execution,
                    reversed
                }
            })
            .is_err());
        assert_eq!(owner.state.digest().unwrap(), digest);
        assert_eq!(fs::metadata(&segment).unwrap().len(), size);
    }
    for field in ["id", "conditionId", "up", "down"] {
        let mut data = metadata(141);
        match field {
            "id" => data["id"] = json!("1"),
            "conditionId" => data["conditionId"] = metadata(1)["conditionId"].clone(),
            "up" => data["clobTokenIds"][0] = json!("1"),
            _ => data["clobTokenIds"][1] = json!("2"),
        }
        apply(&mut owner, at, discover(data, at));
        assert_eq!(owner.state.config.markets.len(), 63);
        assert!(owner
            .state
            .cycle
            .as_ref()
            .unwrap()
            .last
            .as_ref()
            .unwrap()
            .fault
            .is_some());
    }
    let mut policy = owner.state.cycle.as_ref().unwrap().policy.clone();
    policy.version = 2;
    apply(&mut owner, at, Input::CycleStart { policy });
    let without_type = |mut input: Input| {
        if let Input::CycleReply { reply, .. } = &mut input {
            let mut value: Value = serde_json::from_str(&reply.body).unwrap();
            value["data"][0]
                .as_object_mut()
                .unwrap()
                .remove("market_type");
            reply.body = value.to_string();
        }
        input
    };
    apply(&mut owner, at, without_type(resolve(1, [1_000_000, 0], at)));
    assert!(!owner.state.cycle.as_ref().unwrap().halted);
    assert!(owner
        .state
        .cycle
        .as_ref()
        .unwrap()
        .last
        .as_ref()
        .unwrap()
        .fault
        .is_none());
    assert_eq!(
        owner.state.execution.book().cash().unwrap().micros(),
        934_000_000
    );
    apply(&mut owner, at, without_type(resolve(1, [0, 1_000_000], at)));
    assert!(owner.state.cycle.as_ref().unwrap().halted && owner.state.paused);
    assert_eq!(owner.state.realized().unwrap(), 834_000_000);
    let digest = owner.state.digest().unwrap();
    drop(owner);
    for resim in [false, true] {
        let mut owner = Owner::load(&home.0, resim).unwrap();
        assert_eq!(owner.state.digest().unwrap(), digest);
        assert_eq!(
            owner.state.execution.book().cash().unwrap().micros(),
            934_000_000
        );
        assert_eq!(
            owner
                .archive_lookup(Key::Execution(2))
                .unwrap()
                .unwrap()
                .executions[0]
                .status,
            super::state::Finality::Reversed
        );
    }
}
