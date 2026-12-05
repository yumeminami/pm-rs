//! Discovery and live market contracts: independent public bodies and replay.
use super::*;
use crate::{automation::cycle::Input as CycleInput, strategy_runtime::lifecycle::Policy};
use pm_feeds::{LifecycleReply, LifecycleRequest};

fn policy() -> Policy {
    Policy {
        version: 2,
        symbols: vec![Symbol::Btc],
        gamma_origin: "http://127.0.0.1:7".into(),
        data_origin: "http://127.0.0.1:8".into(),
        book_provider: [8; 32],
        quote_delay_s: 0,
        quote_cutoff_s: 20,
        settlement_delay_ms: 1000,
        btc5_trial_start_s: None,
        dual_mm_btc5: None,
    }
}

#[test]
fn btc5_trial_discovers_exactly_twelve_markets_and_prewarms_the_first() {
    let start = 1_200u64;
    let mut trial = policy();
    trial.btc5_trial_start_s = Some(start);
    trial.check().unwrap();
    let requests = |window: u64| trial.discovery(window.saturating_mul(1_000)).unwrap();
    assert_eq!(
        requests(900),
        [LifecycleRequest::Discover {
            slug: "btc-updown-5m-1200".into()
        }]
    );
    let windows = (0_u64..15)
        .flat_map(|n| requests(600 + 300 * n))
        .filter_map(|request| match request {
            LifecycleRequest::Discover { slug } => slug.rsplit('-').next()?.parse::<u64>().ok(),
            LifecycleRequest::Resolve { .. } => None,
        })
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(windows, (0_u64..12).map(|n| start + 300 * n).collect());
    assert!(requests(start + 3_600).is_empty());
    assert!(!trial.allows_market_start(900));
    assert!(!trial.allows_market_start(start + 3_600));
    trial.symbols.push(Symbol::Eth);
    assert!(trial.check().is_err());
}
fn body(next: bool) -> serde_json::Value {
    serde_json::json!({"id":if next {"2"} else {"1"}, "slug":if next {"btc-updown-5m-1200"} else {"btc-updown-5m-900"},
        "conditionId":format!("0x{}",hex::encode([if next {4} else {3};32])), "version":"v1", "outcomes":["Up","Down"],
        "outcomePrices":["0.5","0.5"], "clobTokenIds":if next {vec!["9100","9101"]} else {vec!["1234","5678"]},
        "negRisk":false,"orderPriceMinTickSize":"0.01","orderMinSize":"1", "endDate":if next {"1970-01-01T00:25:00Z"} else {"1970-01-01T00:20:00Z"},
        "active":true,"acceptingOrders":true,"enableOrderBook":true,"closed":false})
}
fn observe(e: &mut Engine, value: serde_json::Value, at: u64, age_ms: u64) {
    e.automation_event(
        at,
        Source::Cycle {
            source: Box::new(CycleInput::Reply {
                reply: LifecycleReply {
                    request: LifecycleRequest::Discover {
                        slug: value["slug"].as_str().unwrap().into(),
                    },
                    status: 200,
                    body: value.to_string(),
                    fault: None,
                },
                received_ms: at,
                age_ms,
            }),
        },
    )
    .unwrap();
}
fn bound() -> (super::super::super::tests::Directory, Engine) {
    bound_with(policy())
}
fn bound_with(policy: Policy) -> (super::super::super::tests::Directory, Engine) {
    let (dir, mut e) = super::super::super::tests::portfolio::ready();
    let mut c = config();
    c.markets[0].start_s = 900;
    c.markets[0].quote_start_s = 900;
    c.markets[0].quote_end_s = 1180;
    if policy.dual_mm_btc5.is_some() {
        c.params.base_qty_micros = 5_000_000;
    }
    seed_config(&mut e, false, c);
    e.automation_event(
        1_000_000,
        Source::Cycle {
            source: Box::new(CycleInput::Start { policy }),
        },
    )
    .unwrap();
    let clock: serde_json::Value =
        serde_json::from_str(include_str!("../../../fixtures/clock_v1.json")).unwrap();
    for row in clock["records"].as_array().unwrap().iter().take(3) {
        e.record_clock(serde_json::from_value(row["clock"].clone()).unwrap())
            .unwrap();
    }
    let mut market = body(false);
    market["feesEnabled"] = serde_json::json!(true);
    market["feeSchedule"] = serde_json::json!({"exponent":1,"takerOnly":true,"rate":0.05});
    observe(&mut e, market, 1_000_030, 0);
    e.automation_event(
        1_000_030,
        Source::Reference {
            symbol: Symbol::Btc,
            twap: true,
            points: vec![(900_000, 100_000_000_000)],
        },
    )
    .unwrap();
    (dir, e)
}

fn dual_mm_policy() -> Policy {
    let mut p = policy();
    p.btc5_trial_start_s = Some(900);
    p.dual_mm_btc5 = Some(crate::strategy_runtime::lifecycle::DualMmBtc5 {
        window_loss_micros: 7_500_000,
        cumulative_loss_micros: 20_000_000,
        defensive_loss_micros: Some(2_000_000),
        take_profit_micros: 15_000_000,
        fee_rate_ppm: 50_000,
        admit_partial_gtc_matches: false,
    });
    p
}

#[test]
fn dual_mm_commits_both_maker_reservations_and_requires_pair_dispatch() {
    let (dir, mut e) = bound_with(dual_mm_policy());
    for instrument in ["1234", "5678"] {
        let token = pm_types::InstrumentId::from_decimal_str(instrument).unwrap();
        assert_eq!(e.account.btc5_trade_condition(token), Some([3; 32]));
    }
    e.automation_event(1_000_030, Source::Resume).unwrap();
    e.automation_event(1_000_500, Source::Clock).unwrap();
    let [a, b] = e.account.btc5_pair_inputs(1).unwrap().unwrap();
    assert_ne!(a.token, b.token);
    assert_eq!(a.size, b.size);
    assert!(a.post_only && b.post_only && a.order_type == "GTC" && b.order_type == "GTC");
    assert_eq!(e.account.available().unwrap().0, 6_000_000);
    assert!(matches!(
        e.place_from(Transport::Mock("127.0.0.1:9".parse().unwrap()), a, true),
        Err(Error::Invalid("BTC5 opening requires paired dispatch"))
    ));
    let digest = e.account.automation_digest().unwrap();
    drop(e);
    for recalculate in [false, true] {
        let replay = Engine::load_mode(&dir.0, recalculate).unwrap();
        assert_eq!(replay.account.automation_digest().unwrap(), digest);
    }
}

#[test]
fn dual_mm_does_not_reopen_after_a_profitable_pair_below_take_profit() {
    use pm_types::{InstrumentId, Micros, Side};

    let (_dir, mut e) = bound_with(dual_mm_policy());
    e.automation_event(1_000_030, Source::Resume).unwrap();
    assert!(e.account.btc5_pair_inputs(1).unwrap().is_some());
    for id in [1, 2] {
        let order = &e.account.execution.orders()[&id];
        let input = order.input.clone();
        let intent = order.intent;
        let quantity = intent.signed_shares();
        let cash = pm_types::notional(intent.price(), quantity).unwrap();
        e.account
            .prepared(input, [u8::try_from(id).unwrap(); 32])
            .unwrap();
        e.account
            .observe(&Observation {
                response_seq: 1,
                id,
                state: "Matched".into(),
                matched: quantity.micros(),
                alarm: false,
                definitive: true,
            })
            .unwrap();
        let key = pm_ledger::ExecutionKey::new(intent.id(), b"confirmed-maker").unwrap();
        e.account
            .execution
            .observe(crate::account::ExecutionFact {
                instrument: intent.instrument(),
                key,
                execution: pm_ledger::Execution::new(
                    Side::Buy,
                    cash,
                    quantity,
                    Micros::new(0),
                    Micros::new(0),
                )
                .unwrap(),
                state: pm_ledger::Settlement::Final,
                evidence: pm_ledger::Evidence::Direct,
            })
            .unwrap();
        e.account.receipt_anchors.insert(
            key,
            crate::balances::Anchor {
                height: 102,
                hash: [3; 32],
            },
        );
    }
    let [up, down] = ["1234", "5678"].map(|token| InstrumentId::from_decimal_str(token).unwrap());
    let book = e.account.execution.book();
    let cash = book.settled_cash().micros();
    let mut minimum_shares = i64::MAX;
    for token in [up, down] {
        let shares = book.ledger(token).unwrap().settled_shares().micros();
        minimum_shares = minimum_shares.min(shares);
    }
    let floor = minimum_shares + cash - e.account.opening.cash;
    assert!(floor > 0 && floor < 15_000_000);
    assert!(cash > 0);
    for token in [up, down] {
        let shares = e
            .account
            .execution
            .book()
            .ledger(token)
            .unwrap()
            .settled_shares()
            .micros();
        let balance =
            super::super::super::tests::portfolio::balance(&e, token, 1002, 102, cash, shares);
        e.record_balances_for(token, balance).unwrap();
        super::super::super::tests::portfolio::authorize(&mut e, token, 1002);
    }
    assert!(!e.account.financial_pending());
    e.automation_event(1_000_150, Source::Clock).unwrap();
    assert_eq!(e.account.execution.orders().len(), 2);
}

#[test]
fn dual_mm_binance_and_both_book_frames_are_folded_before_paired_admission() {
    use crate::{
        automation::streams::Input as Stream,
        runtime_control::{self, Action, State},
        strategy_runtime::source_binding::{binance_btc_provider, Bindings, Link},
    };
    let (dir, mut e) = bound_with(dual_mm_policy());
    for (action, id) in [
        (Action::Start, "fixture-start"),
        (Action::Resume, "fixture-resume"),
    ] {
        let control = runtime_control::plan(
            e.account.runtime.as_ref(),
            State {
                maintenance: false,
                session: 1,
                paused: true,
                cancel_all: false,
                action,
                actor_uid: 0,
                request_id: id.into(),
                reason: "btc5-fixture".into(),
                at: 1000,
            },
        )
        .unwrap();
        append(&mut e.writer, 9, &control).unwrap();
        commit(&mut e.writer).unwrap();
        runtime_control::apply(&mut e.account.runtime, &control).unwrap();
        if action == Action::Start {
            let books = e
                .account
                .automation
                .as_ref()
                .unwrap()
                .cycle_books()
                .unwrap();
            let start = Stream::Start {
                session: 1,
                bindings: Bindings {
                    version: 1,
                    reference_provider: binance_btc_provider(),
                    symbols: vec![pm_feeds::ReferenceSymbol::Btc],
                    books,
                },
            };
            for source in [
                start,
                Stream::Links {
                    links: vec![
                        Link {
                            generation: 1,
                            online: true,
                            fault: None
                        };
                        3
                    ],
                },
            ] {
                e.automation_event(
                    1_000_050,
                    Source::Stream {
                        source: Box::new(source),
                    },
                )
                .unwrap();
            }
        }
    }
    e.automation_event(1_000_100, Source::Resume).unwrap();
    assert!(e.account.execution.orders().is_empty());
    let now = 1_000_150;
    let mut frames = vec![Stream::BinanceBtc {
        generation: 1,
        received_ms: now,
        spot: (980_i64..=1000)
            .map(|s| {
                (
                    u64::try_from(s).unwrap() * 1000,
                    100_000_000_000 + (s % 2) * 8_000_000,
                )
            })
            .collect(),
        twap: vec![(900_000, 100_000_000_000)],
    }];
    for (source, token) in [(1, "1234"), (2, "5678")] {
        frames.push(Stream::Market {
            source,
            age_ms: 0,
            event: pm_feeds::StreamEvent::Connected { generation: 1 },
        });
        frames.push(Stream::Market { source, age_ms: 0, event: pm_feeds::StreamEvent::Frame {
            generation: 1, sequence: 1, received_ns: now * 1_000_000,
            text: serde_json::json!({"event_type":"book", "market":format!("0x{}", "03".repeat(32)),
                "asset_id":token,"timestamp":now.to_string(),"bids":[{"price":"0.4","size":"20"}],
                "asks":[{"price":"0.6","size":"20"}],"tick_size":"0.01"}).to_string(),
        }});
    }
    e.automation_event(now, Source::Btc5Frames { frames })
        .unwrap();
    assert_eq!(e.account.execution.orders().len(), 2);
    assert!(e.account.btc5_pair_inputs(1).unwrap().is_some());
    let digest = e.account.automation_digest().unwrap();
    drop(e);
    assert_eq!(
        Engine::load_mode(&dir.0, true)
            .unwrap()
            .account
            .automation_digest()
            .unwrap(),
        digest
    );
}

#[test]
fn dual_mm_hedges_confirmed_inventory_only_after_other_leg_drains() {
    let (_dir, mut e) = bound_with(dual_mm_policy());
    e.automation_event(1_000_030, Source::Resume).unwrap();
    for id in [1, 2] {
        let mut hash = [3; 32];
        hash[0] = u8::try_from(id).unwrap();
        let input = e.account.execution.orders()[&id].input.clone();
        e.account.prepared(input, hash).unwrap();
    }
    let observed = |id, state: &str, matched| Observation {
        response_seq: 1,
        id,
        state: state.into(),
        matched,
        alarm: false,
        definitive: true,
    };
    e.account
        .observe(&observed(1, "Matched", 5_000_000))
        .unwrap();
    e.automation_event(1_000_100, Source::Clock).unwrap();
    assert_eq!(e.account.execution.orders().len(), 2);
    let intent = e.account.execution.orders()[&1].intent;
    e.account
        .execution
        .observe(crate::account::ExecutionFact {
            instrument: intent.instrument(),
            key: pm_ledger::ExecutionKey::new(intent.id(), b"first-leg").unwrap(),
            execution: pm_ledger::Execution::new(
                pm_types::Side::Buy,
                pm_types::Micros::new(2_000_000),
                pm_types::Qty::new(5_000_000).unwrap(),
                pm_types::Micros::new(0),
                pm_types::Micros::new(0),
            )
            .unwrap(),
            state: pm_ledger::Settlement::Final,
            evidence: pm_ledger::Evidence::Direct,
        })
        .unwrap();
    e.automation_event(
        1_000_125,
        Source::Book {
            market: 1,
            leg: Leg::Down,
            source_ms: 1_000_125,
            bids: vec![(5000, 20_000_000)],
            asks: vec![(5500, 20_000_000)],
        },
    )
    .unwrap();
    assert_eq!(e.account.execution.orders().len(), 2);
    e.account.observe(&observed(2, "Canceled", 0)).unwrap();
    e.account.receipt_anchors.insert(
        pm_ledger::ExecutionKey::new(intent.id(), b"first-leg").unwrap(),
        crate::balances::Anchor {
            height: 102,
            hash: [3; 32],
        },
    );
    for (asset, shares) in [("1234", 5_000_000), ("5678", 0)] {
        let asset = pm_types::InstrumentId::from_decimal_str(asset).unwrap();
        let balance =
            super::super::super::tests::portfolio::balance(&e, asset, 1002, 102, 8_000_000, shares);
        e.record_balances_for(asset, balance).unwrap();
        super::super::super::tests::portfolio::authorize(&mut e, asset, 1002);
    }
    e.automation_event(1_000_150, Source::Clock).unwrap();
    let order = e.account.execution.orders().get(&3).unwrap();
    assert_eq!(order.input.order_type, "GTC");
    assert_eq!(order.intent.signed_shares().micros(), 5_000_000);
    assert_eq!(order.input.cash_fee_cap, 137_500);
    assert!(!order.input.post_only);
    let input = order.input.clone();
    e.account.prepared(input, [6; 32]).unwrap();
    e.account.observe(&observed(3, "Live", 0)).unwrap();
    e.automation_event(1_000_200, Source::Clock).unwrap();
    assert_eq!(e.account.automation_action().unwrap(), Some((3, true)));
    assert_eq!(
        e.account.execution.orders()[&3].hold().unwrap(),
        pm_risk::Hold::Cash(pm_types::Micros::new(2_887_500))
    );
}

#[test]
fn dual_mm_drains_the_accepted_leg_when_the_other_ack_is_unconfirmed() {
    let (_dir, mut e) = bound_with(dual_mm_policy());
    e.automation_event(1_000_030, Source::Resume).unwrap();
    for id in [1, 2] {
        let input = e.account.execution.orders()[&id].input.clone();
        e.account
            .prepared(input, [u8::try_from(id).unwrap(); 32])
            .unwrap();
    }
    e.account
        .observe(&Observation {
            response_seq: 1,
            id: 1,
            state: "Live".into(),
            matched: 0,
            alarm: false,
            definitive: true,
        })
        .unwrap();
    e.automation_event(1_000_050, Source::Clock).unwrap();
    assert_eq!(e.account.automation_action().unwrap(), Some((1, true)));
    assert_eq!(e.account.available().unwrap().0, 6_000_000);
}
#[test]
fn admission_preserves_cash_reservations_and_replays_both_instruments_atomically() {
    let (dir, mut e) = bound();
    e.automation_event(1_000_030, Source::Resume).unwrap();
    assert_eq!(e.account.execution.orders().len(), 2);
    let available = e.account.available().unwrap();
    assert_eq!(available.0, 9_183_616);
    assert!(e
        .account
        .execution
        .orders()
        .values()
        .all(|o| o.input.expiration == 1260));
    let input = e.account.execution.orders()[&1].input.clone();
    e.account.automation_sendable(&input, 1_000_300).unwrap();
    let mut wrong = input.clone();
    wrong.expiration = 1180;
    assert!(e.account.automation_sendable(&wrong, 1_000_030).is_err());
    observe(&mut e, body(true), 1_000_040, 0);
    assert_eq!(e.account.available().unwrap(), available);
    assert_eq!(e.account.execution.orders().len(), 2);
    assert_eq!(e.account.instrument_ids().count(), 4);
    assert_eq!(e.account.opening.portfolio.as_ref().unwrap().len(), 2);
    for token in ["9100", "9101"] {
        let id = pm_types::InstrumentId::from_decimal_str(token).unwrap();
        assert_eq!(
            e.account
                .execution
                .book()
                .ledger(id)
                .unwrap()
                .inventory()
                .unwrap()
                .micros(),
            0
        );
        let asset = e.account.instrument(id).unwrap();
        assert!(asset.balances.is_none() && asset.authorizations.is_none());
    }
    let digest = e.account.automation_digest().unwrap();
    drop(e);
    for resimulate in [false, true] {
        let e = Engine::load_mode(&dir.0, resimulate).unwrap();
        assert_eq!(e.account.automation_digest().unwrap(), digest);
        assert!(e.time_lease.is_none());
    }
}
#[test]
fn invalid_admission_cannot_register_one_token_and_identity_conflicts_latch() {
    let (_dir, mut e) = bound();
    let before = e.account.available().unwrap();
    let mut invalid = body(true);
    invalid["clobTokenIds"] = serde_json::json!(["9100", "5678"]);
    observe(&mut e, invalid, 1_000_040, 0);
    assert_eq!(e.account.instrument_ids().count(), 2);
    assert_eq!(e.account.available().unwrap(), before);
    observe(&mut e, body(true), 1_000_050, 30_001);
    assert_eq!(e.account.instrument_ids().count(), 2);
    let mut wrong = body(false);
    wrong["conditionId"] = serde_json::json!(format!("0x{}", hex::encode([9; 32])));
    observe(&mut e, wrong, 1_000_060, 0);
    observe(&mut e, body(false), 1_000_070, 0);
    let cycle = e
        .account
        .automation
        .as_ref()
        .unwrap()
        .cycle
        .as_ref()
        .unwrap();
    assert!(cycle.halted && !cycle.ready(1, 1_000_070));
}
#[test]
fn closure_restart_and_metadata_age_never_restore_old_quote_authority() {
    let (_dir, mut e) = bound();
    assert!(e
        .account
        .automation
        .as_ref()
        .unwrap()
        .cycle
        .as_ref()
        .unwrap()
        .ready(1, 1_000_030));
    assert!(!e
        .account
        .automation
        .as_ref()
        .unwrap()
        .cycle
        .as_ref()
        .unwrap()
        .ready(1, 1_030_031));
    e.automation_event(1_000_040, Source::Restart).unwrap();
    assert!(!e
        .account
        .automation
        .as_ref()
        .unwrap()
        .cycle
        .as_ref()
        .unwrap()
        .ready(1, 1_000_040));
    observe(&mut e, body(false), 1_000_050, 0);
    let mut closed = body(false);
    closed["closed"] = serde_json::json!(true);
    observe(&mut e, closed, 1_000_060, 0);
    observe(&mut e, body(false), 1_000_070, 0);
    let cycle = e
        .account
        .automation
        .as_ref()
        .unwrap()
        .cycle
        .as_ref()
        .unwrap();
    assert!(cycle.markets[&1].closed_seen && !cycle.ready(1, 1_000_070));
}

#[test]
fn qualified_clock_closes_maker_window_before_strategy_quote_deadline() {
    let (_dir, mut e) = bound();
    let clock: serde_json::Value =
        serde_json::from_str(include_str!("../../../fixtures/clock_v1.json")).unwrap();
    e.record_clock(crate::clocks::Event::Begin {
        at_ns: 1_076_000_000_000,
        generation: 2,
    })
    .unwrap();
    let mut round = clock["records"][2]["clock"].clone();
    round["generation"] = serde_json::json!(2);
    round["observation"]["sent_ns"] = serde_json::json!(1_076_010_000_000u64);
    round["observation"]["received_ns"] = serde_json::json!(1_076_030_000_000u64);
    round["observation"]["seconds"] = serde_json::json!(1076);
    round["observation"]["sha256"] = serde_json::json!(pm_codec::sha256(b"1076"));
    e.record_clock(serde_json::from_value(round).unwrap())
        .unwrap();
    observe(&mut e, body(false), 1_076_030, 0);
    e.automation_event(1_076_030, Source::Resume).unwrap();
    let lane = crate::strategy_runtime::Runtime::lane(&e.account, 1, Leg::Up)
        .unwrap()
        .unwrap();
    assert_eq!(lane.send_window, [false, true]);
    assert!(lane.market.quoting(lane.now));
    assert!(e.account.execution.orders().is_empty());
}
