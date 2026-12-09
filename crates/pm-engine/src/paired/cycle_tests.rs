//! Literal economics across two windows, independent of the model's output rows.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
use super::{
    config::{Config, Leg, Symbol},
    cycle::Policy,
    owner::Record,
    state::{Event, Finality, Input, State},
};
use pm_feeds::{LifecycleReply, LifecycleRequest};
use serde_json::{json, Value};
fn config() -> Config {
    let mut c: Config =
        serde_json::from_str(include_str!("../../../../fixtures/paired/config.json")).unwrap();
    c.markets.clear();
    c
}
fn policy() -> Policy {
    Policy {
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
    }
}
fn metadata(id: u64) -> Value {
    let start = if id == 1 { 1200 } else { 1500 };
    json!({"id":id.to_string(),"slug":format!("btc-updown-5m-{start}"),"conditionId":format!("0x{}",format!("{id:02x}").repeat(32)),"version":"v1","outcomes":["Up","Down"],"outcomePrices":["0.5","0.5"],"clobTokenIds":[(id*2-1).to_string(),(id*2).to_string()],"negRisk":false,"orderPriceMinTickSize":"0.01","orderMinSize":"1","endDate":if id == 1 {"1970-01-01T00:25:00Z"} else {"1970-01-01T00:30:00Z"},"active":true,"acceptingOrders":true,"enableOrderBook":true,"closed":false})
}
fn discovery(id: u64, at: u64) -> Input {
    let v = metadata(id);
    Input::CycleReply {
        received_ms: at,
        age_ms: 0,
        reply: LifecycleReply {
            request: LifecycleRequest::Discover {
                slug: v["slug"].as_str().unwrap().into(),
            },
            status: 200,
            body: v.to_string(),
            fault: None,
        },
    }
}
fn resolved(id: u8, at: u64, payouts: [i64; 2]) -> Input {
    Input::CycleReply { received_ms:at, age_ms:0, reply:LifecycleReply { request:LifecycleRequest::Resolve { condition:[id;32] }, status:200, fault:None,
        body:json!({"data":[{"condition_id":format!("0x{}",format!("{id:02x}").repeat(32)),"status":"resolved","payouts":payouts,"resolved_at":if id == 1 {"1970-01-01T00:25:00Z"} else {"1970-01-01T00:30:00Z"},"resolved_block":1,"transaction_hash":format!("0x{}","07".repeat(32)),"log_index":"0","market_type":"BINARY","resolution_source":"reported"}]}).to_string() } }
}
fn apply(s: &mut State, records: &mut Vec<Record>, at: u64, input: Input) {
    let (next, r) = s
        .plan(Event {
            sequence: s.sequence + 1,
            at_ms: at,
            input,
        })
        .unwrap();
    *s = next;
    records.push(r);
}
fn without_type(mut input: Input) -> Input {
    if let Input::CycleReply { reply, .. } = &mut input {
        let mut v: Value = serde_json::from_str(&reply.body).unwrap();
        v["data"][0].as_object_mut().unwrap().remove("market_type");
        reply.body = v.to_string();
    }
    input
}
fn seed(s: &mut State, rows: &mut Vec<Record>, id: u64, at: u64) {
    apply(s, rows, at, discovery(id, at));
    let start = at / 1000;
    apply(
        s,
        rows,
        at,
        Input::Reference {
            symbol: Symbol::Btc,
            twap: false,
            points: (start - 60..=start)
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
        s,
        rows,
        at,
        Input::Reference {
            symbol: Symbol::Btc,
            twap: true,
            points: vec![(at, 100_000_000_000)],
        },
    );
    for leg in [Leg::Up, Leg::Down] {
        apply(
            s,
            rows,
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
    apply(s, rows, at, Input::Resume);
    apply(s, rows, at + 250, Input::Clock);
}
#[test]
fn two_windows_use_one_cash_account_and_payout_survives_replay_without_double_credit() {
    let mut s = State::new(config()).unwrap();
    let mut rows = Vec::new();
    apply(
        &mut s,
        &mut rows,
        1_200_000,
        Input::CycleStart { policy: policy() },
    );
    seed(&mut s, &mut rows, 1, 1_200_000);
    apply(
        &mut s,
        &mut rows,
        1_200_251,
        Input::Trade {
            market: 1,
            leg: Leg::Up,
            source_ms: 1_200_251,
            sell_aggressor: true,
            price_pips: 4000,
            qty_micros: 10_000_000,
        },
    );
    apply(&mut s, &mut rows, 1_200_252, Input::Pause);
    assert_eq!(s.rows[0].status, Finality::Provisional);
    assert_eq!(s.execution.book().cash().unwrap().micros(), 6_000_000);
    apply(&mut s, &mut rows, 1_500_000, Input::Clock);
    assert_eq!(s.positions().unwrap()[0].cost_micros, 4_000_000); // Expiry frees no capital.
    assert_eq!(s.positions().unwrap()[0].up_micros, 10_000_000);
    apply(
        &mut s,
        &mut rows,
        1_500_000,
        resolved(1, 1_500_000, [1_000_000, 0]),
    );
    assert_eq!(s.execution.book().cash().unwrap().micros(), 6_000_000); // Explicit model delay.
    apply(&mut s, &mut rows, 1_501_000, Input::Clock);
    assert_eq!(s.execution.book().settled_cash().micros(), 16_000_000);
    assert_eq!(s.cycle.as_ref().unwrap().realized().unwrap(), 6_000_000);
    assert_eq!(s.positions().unwrap()[0].cost_micros, 0);
    // Seed at the next market start with its fresh history, then execute at 1501s.
    // The reference at exactly start remains in the evidence.
    apply(&mut s, &mut rows, 1_501_000, discovery(2, 1_501_000));
    apply(
        &mut s,
        &mut rows,
        1_501_000,
        Input::Reference {
            symbol: Symbol::Btc,
            twap: true,
            points: vec![(1_500_000, 100_000_000_000)],
        },
    );
    seed(&mut s, &mut rows, 2, 1_501_000);
    apply(
        &mut s,
        &mut rows,
        1_501_251,
        Input::Trade {
            market: 2,
            leg: Leg::Down,
            source_ms: 1_501_251,
            sell_aggressor: true,
            price_pips: 4000,
            qty_micros: 10_000_000,
        },
    );
    apply(&mut s, &mut rows, 1_501_252, Input::Pause);
    assert_eq!(s.rows.len(), 2);
    apply(
        &mut s,
        &mut rows,
        1_801_000,
        resolved(2, 1_801_000, [1_000_000, 0]),
    );
    assert_eq!(s.execution.book().settled_cash().micros(), 12_000_000);
    assert_eq!(s.cycle.as_ref().unwrap().realized().unwrap(), 2_000_000);
    assert!(s
        .positions()
        .unwrap()
        .iter()
        .all(|p| p.cost_micros == 0 && p.up_micros == 0 && p.down_micros == 0));
    apply(
        &mut s,
        &mut rows,
        1_801_001,
        resolved(2, 1_801_001, [1_000_000, 0]),
    );
    assert_eq!(s.execution.book().settled_cash().micros(), 12_000_000);
    for resim in [false, true] {
        let mut recovered = State::new(config()).unwrap();
        for row in &rows {
            recovered.replay(row, resim).unwrap();
        }
        assert_eq!(recovered.digest().unwrap(), s.digest().unwrap());
    }
    apply(
        &mut s,
        &mut rows,
        1_801_002,
        resolved(2, 1_801_002, [0, 1_000_000]),
    );
    assert!(s.paused && s.cycle.as_ref().unwrap().halted);
    assert_eq!(s.execution.book().settled_cash().micros(), 12_000_000);
}
#[test]
fn policy_upgrade_preserves_rejected_history_and_only_changes_subsequent_resolution_reads() {
    let mut s = State::new(config()).unwrap();
    let mut records = Vec::new();
    apply(
        &mut s,
        &mut records,
        1_200_000,
        Input::CycleStart { policy: policy() },
    );
    seed(&mut s, &mut records, 1, 1_200_000);
    apply(
        &mut s,
        &mut records,
        1_200_251,
        Input::Trade {
            market: 1,
            leg: Leg::Up,
            source_ms: 1_200_251,
            sell_aggressor: true,
            price_pips: 4000,
            qty_micros: 10_000_000,
        },
    );
    apply(&mut s, &mut records, 1_200_252, Input::Pause);
    let response = without_type(resolved(1, 1_501_000, [1_000_000, 0]));
    apply(&mut s, &mut records, 1_501_000, response.clone());
    assert!(s.cycle.as_ref().unwrap().markets[&1].resolution.is_none());
    assert_eq!(s.execution.book().cash().unwrap().micros(), 6_000_000);
    let rejected_digest = s.digest().unwrap();
    let rejected_records = records.len();
    let mut upgraded = policy();
    upgraded.version = 2;
    let mut changed = upgraded.clone();
    changed.settlement_delay_ms += 1;
    for p in [changed, {
        let mut p = upgraded.clone();
        p.version = 3;
        p
    }] {
        assert!(s
            .plan(Event {
                sequence: s.sequence + 1,
                at_ms: s.now,
                input: Input::CycleStart { policy: p }
            })
            .is_err());
        assert_eq!(s.digest().unwrap(), rejected_digest);
    }
    let old_cycle = serde_json::to_value(s.cycle.as_ref().unwrap()).unwrap();
    apply(
        &mut s,
        &mut records,
        1_501_000,
        Input::CycleStart {
            policy: upgraded.clone(),
        },
    );
    let mut expected_cycle = old_cycle;
    expected_cycle["policy"]["version"] = json!(2);
    assert_eq!(
        serde_json::to_value(s.cycle.as_ref().unwrap()).unwrap(),
        expected_cycle
    );
    assert_eq!(s.execution.book().cash().unwrap().micros(), 6_000_000); // Upgrade is not a retry.
    assert!(s
        .plan(Event {
            sequence: s.sequence + 1,
            at_ms: s.now,
            input: Input::CycleStart { policy: policy() }
        })
        .is_err());
    apply(&mut s, &mut records, 1_501_000, response.clone());
    assert_eq!(s.execution.book().settled_cash().micros(), 16_000_000);
    apply(
        &mut s,
        &mut records,
        1_501_000,
        Input::CycleStart { policy: upgraded },
    );
    apply(&mut s, &mut records, 1_501_000, response);
    assert_eq!(s.execution.book().settled_cash().micros(), 16_000_000);
    for resim in [false, true] {
        let mut replay = State::new(config()).unwrap();
        for (i, record) in records.iter().enumerate() {
            replay.replay(record, resim).unwrap();
            if i + 1 == rejected_records {
                assert_eq!(replay.digest().unwrap(), rejected_digest);
            }
        }
        assert_eq!(replay.digest().unwrap(), s.digest().unwrap());
    }
}
#[test]
fn bad_discovery_is_atomic_and_stale_metadata_fences_both_legs() {
    let mut s = State::new(config()).unwrap();
    let mut rows = Vec::new();
    apply(
        &mut s,
        &mut rows,
        1_200_000,
        Input::CycleStart { policy: policy() },
    );
    seed(&mut s, &mut rows, 1, 1_200_000);
    assert!(s.execution.orders().values().any(|o| o.active()));
    let mut bad = discovery(2, 1_200_251);
    if let Input::CycleReply { reply, .. } = &mut bad {
        let mut value = metadata(2);
        value["clobTokenIds"] = json!(["3", "1"]);
        reply.body = value.to_string();
    }
    apply(&mut s, &mut rows, 1_200_251, bad);
    assert_eq!(s.config.markets.len(), 1);
    assert_eq!(s.execution.book().instruments().count(), 2);
    apply(&mut s, &mut rows, 1_230_001, Input::Clock);
    assert!(s.execution.orders().values().all(|o| !o.active()));
    assert!(s.cycle_books().unwrap().is_empty());
    let mut stale = discovery(2, 1_200_000);
    if let Input::CycleReply { age_ms, .. } = &mut stale {
        *age_ms = 30_001;
    }
    apply(&mut s, &mut rows, 1_230_002, stale);
    assert_eq!(s.config.markets.len(), 1);
}
#[test]
fn declared_outcome_order_maps_payout_to_the_correct_leg() {
    let mut s = State::new(config()).unwrap();
    let mut rows = Vec::new();
    apply(
        &mut s,
        &mut rows,
        1_200_000,
        Input::CycleStart { policy: policy() },
    );
    let mut input = discovery(1, 1_200_000);
    if let Input::CycleReply { reply, .. } = &mut input {
        let mut v = metadata(1);
        v["outcomes"] = json!(["Down", "Up"]);
        reply.body = v.to_string();
    }
    apply(&mut s, &mut rows, 1_200_000, input);
    assert_eq!(s.market(1).unwrap().up, "2");
    apply(
        &mut s,
        &mut rows,
        1_200_000,
        Input::Reference {
            symbol: Symbol::Btc,
            twap: false,
            points: (1140..=1200)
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
        &mut s,
        &mut rows,
        1_200_000,
        Input::Reference {
            symbol: Symbol::Btc,
            twap: true,
            points: vec![(1_200_000, 100_000_000_000)],
        },
    );
    for leg in [Leg::Up, Leg::Down] {
        apply(
            &mut s,
            &mut rows,
            1_200_000,
            Input::Book {
                market: 1,
                leg,
                source_ms: 1_200_000,
                bids: vec![(4000, 20_000_000)],
                asks: vec![(6000, 20_000_000)],
            },
        );
    }
    apply(&mut s, &mut rows, 1_200_000, Input::Resume);
    apply(
        &mut s,
        &mut rows,
        1_200_251,
        Input::Trade {
            market: 1,
            leg: Leg::Up,
            source_ms: 1_200_251,
            sell_aggressor: true,
            price_pips: 4000,
            qty_micros: 10_000_000,
        },
    );
    apply(
        &mut s,
        &mut rows,
        1_501_000,
        resolved(1, 1_501_000, [0, 1_000_000]),
    );
    assert_eq!(
        s.cycle.as_ref().unwrap().markets[&1]
            .payout
            .as_ref()
            .unwrap()
            .cash_micros,
        10_000_000
    );
    assert_eq!(s.execution.book().settled_cash().micros(), 16_000_000);
}
#[test]
fn subscription_selection_and_validation_share_the_same_boundary_instant() {
    use super::sources::Bindings;
    let mut s = State::new(config()).unwrap();
    let mut records = Vec::new();
    apply(
        &mut s,
        &mut records,
        1_499_999,
        Input::CycleStart { policy: policy() },
    );
    apply(&mut s, &mut records, 1_499_999, discovery(1, 1_499_999));
    apply(&mut s, &mut records, 1_499_999, discovery(2, 1_499_999));
    let old = s.cycle_books().unwrap();
    assert_eq!(old.len(), 4);
    apply(
        &mut s,
        &mut records,
        1_499_999,
        Input::StreamStart {
            uid: 42,
            bindings: Bindings {
                version: 1,
                reference_provider: [8; 32],
                symbols: vec![pm_feeds::ReferenceSymbol::Btc],
                books: old.clone(),
            },
        },
    );
    use pm_feeds::{
        ReferenceChannel, ReferenceFact, ReferenceFrame, ReferencePoint, ReferenceSymbol,
    };
    apply(
        &mut s,
        &mut records,
        1_499_999,
        Input::StreamLink {
            source: 0,
            generation: 1,
            online: true,
            fault: None,
        },
    );
    let mut facts = vec![ReferenceFact::Authenticated];
    for channel in [ReferenceChannel::Spot, ReferenceChannel::Twap] {
        facts.push(ReferenceFact::Subscribed {
            symbol: ReferenceSymbol::Btc,
            channel,
        });
        facts.push(ReferenceFact::Data {
            frame: ReferenceFrame {
                channel,
                symbol: ReferenceSymbol::Btc,
                sequence: 1,
                at_ms: 1_499_999,
                snapshot: true,
                points: vec![ReferencePoint {
                    at_ms: 1_499_000,
                    exact: "100000".into(),
                    price_micros: 100_000_000_000,
                }],
                raw_sha256: [9; 32],
                raw_len: 200,
            },
        });
    }
    for (i, fact) in facts.into_iter().enumerate() {
        apply(
            &mut s,
            &mut records,
            1_499_999,
            Input::StreamReference {
                generation: 1,
                sequence: u64::try_from(i).unwrap() + 1,
                received_ns: 1_499_999_000_000,
                age_ms: 0,
                fact,
            },
        );
    }
    assert!(s.sources.as_ref().unwrap().reference.ready());
    let reference = s.sources.as_ref().unwrap().reference.state_bytes().unwrap();
    let history = serde_json::to_value(&s.references).unwrap();
    let desired = s.cycle_books_at(1_500_000).unwrap();
    assert_eq!(desired.len(), 2);
    assert!(s
        .plan(Event {
            sequence: s.sequence + 1,
            at_ms: 1_500_000,
            input: Input::StreamBooks { books: old }
        })
        .is_err());
    apply(
        &mut s,
        &mut records,
        1_500_000,
        Input::StreamBooks { books: desired },
    );
    assert!(s
        .sources
        .as_ref()
        .unwrap()
        .books
        .iter()
        .all(|b| b.binding.market == 2));
    assert_eq!(
        s.sources.as_ref().unwrap().reference.state_bytes().unwrap(),
        reference
    );
    assert_eq!(serde_json::to_value(&s.references).unwrap(), history);
    let mut recovered = State::new(config()).unwrap();
    for record in records {
        recovered.replay(&record, true).unwrap();
    }
    assert_eq!(s.digest().unwrap(), recovered.digest().unwrap());
}
