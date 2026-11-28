//! Causal source/session scenarios use literal facts and independent cash amounts.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
use super::{
    config::{Config, Leg, Symbol},
    owner::Record,
    sources::{Bindings, Link, PairedBinding},
    state::{Event, Input, Phase, State},
};
use pm_feeds::{
    BookBinding, ReferenceChannel, ReferenceFact, ReferenceFrame, ReferencePoint, ReferenceSymbol,
    StreamEvent,
};
use serde_json::{json, Value};
fn config() -> Config {
    let mut c: Config =
        serde_json::from_str(include_str!("../../../../fixtures/paired/config.json")).unwrap();
    c.params.shrink_ppt = 1_000_000_000_000;
    c
}
fn bindings() -> Bindings {
    Bindings {
        version: 1,
        reference_provider: [8; 32],
        symbols: vec![ReferenceSymbol::Btc],
        books: [Leg::Up, Leg::Down]
            .into_iter()
            .map(|leg| PairedBinding {
                market: 1,
                leg,
                book: BookBinding {
                    version: 2,
                    provider: [7; 32],
                    condition: [3; 32],
                    instrument: config().markets[0].token(leg).unwrap().bytes(),
                },
            })
            .collect(),
    }
}
fn apply(s: &mut State, at: u64, input: Input) -> Record {
    let (next, r) = s
        .plan(Event {
            sequence: s.sequence + 1,
            at_ms: at,
            input,
        })
        .unwrap();
    *s = next;
    r
}
fn control(session: u64, id: &str, action: pm_ctl::Action) -> Input {
    Input::Control {
        uid: 42,
        request: pm_ctl::Request {
            version: 1,
            session,
            request_id: id.into(),
            action,
        },
    }
}
fn book(leg: Leg, at: u64) -> Value {
    json!({"event_type":"book","market":format!("0x{}",hex::encode([3;32])),"asset_id":if leg==Leg::Up {"1"} else {"2"},
    "timestamp":at.to_string(),"bids":[{"price":"0.4","size":"20"}],"asks":[{"price":"0.6","size":"20"}],"tick_size":"0.01"})
}
fn frame(s: &State, source: usize, at: u64, value: Value) -> Input {
    let b = &s.sources.as_ref().unwrap().books[source - 1];
    Input::StreamMarket {
        source,
        age_ms: 0,
        event: StreamEvent::Frame {
            generation: b.link.generation,
            sequence: b.tracker.summary().unwrap().sequence + 1,
            received_ns: at * 1_000_000,
            text: value.to_string(),
        },
    }
}
fn trade(at: u64) -> Value {
    json!({"event_type":"last_trade_price","market":format!("0x{}",hex::encode([3;32])),"asset_id":"1","timestamp":at.to_string(),"side":"SELL","price":"0.4","size":"25"})
}
fn ready() -> (State, Vec<Record>) {
    let mut s = State::new(config()).unwrap();
    let mut records = vec![];
    records.push(apply(
        &mut s,
        1_000_000,
        Input::StreamStart {
            uid: 42,
            bindings: bindings(),
        },
    ));
    records.push(apply(
        &mut s,
        1_000_000,
        Input::StreamLinks {
            links: vec![
                Link {
                    generation: 1,
                    online: true,
                    fault: None
                };
                3
            ],
        },
    ));
    let mut facts = vec![ReferenceFact::Authenticated];
    for channel in [ReferenceChannel::Spot, ReferenceChannel::Twap] {
        facts.push(ReferenceFact::Subscribed {
            symbol: ReferenceSymbol::Btc,
            channel,
        });
        let points = if channel == ReferenceChannel::Spot {
            (980..=1000)
                .map(|t| ReferencePoint {
                    at_ms: t * 1000,
                    exact: if t % 2 == 0 { "100000" } else { "100008" }.into(),
                    price_micros: if t % 2 == 0 {
                        100_000_000_000
                    } else {
                        100_008_000_000
                    },
                })
                .collect()
        } else {
            vec![ReferencePoint {
                at_ms: 1_000_000,
                exact: "100000".into(),
                price_micros: 100_000_000_000,
            }]
        };
        facts.push(ReferenceFact::Data {
            frame: ReferenceFrame {
                channel,
                symbol: ReferenceSymbol::Btc,
                sequence: 1,
                at_ms: 1_000_000,
                snapshot: true,
                points,
                raw_sha256: [9; 32],
                raw_len: 200,
            },
        });
    }
    for (i, fact) in facts.into_iter().enumerate() {
        records.push(apply(
            &mut s,
            1_000_000,
            Input::StreamReference {
                generation: 1,
                sequence: u64::try_from(i + 1).unwrap(),
                received_ns: 1_000_000_000_000,
                age_ms: 0,
                fact,
            },
        ));
    }
    for (i, leg) in [Leg::Up, Leg::Down].into_iter().enumerate() {
        records.push(apply(
            &mut s,
            1_000_000,
            Input::StreamMarket {
                source: i + 1,
                age_ms: 0,
                event: StreamEvent::Connected { generation: 1 },
            },
        ));
        let input = frame(&s, i + 1, 1_000_000, book(leg, 1_000_000));
        records.push(apply(&mut s, 1_000_000, input));
    }
    records.push(apply(
        &mut s,
        1_000_000,
        control(
            1,
            "resume-1",
            pm_ctl::Action::Resume {
                approval: "test".into(),
            },
        ),
    ));
    assert!(s.fresh(1));
    assert_eq!(s.execution.orders().len(), 2);
    assert_eq!(s.holds().unwrap(), 8_016_384);
    (s, records)
}
#[test]
fn stream_sources_drive_shared_account_and_recover_without_network_or_policy() {
    let (mut s, mut records) = ready();
    let input = frame(&s, 1, 1_000_250, trade(1_000_250));
    records.push(apply(&mut s, 1_000_250, input));
    assert_eq!(s.rows.len(), 1);
    assert_eq!(s.rows[0].cash, 4_000_000);
    assert_eq!(s.rows[0].shares, 10_000_000);
    assert_eq!(s.execution.book().cash().unwrap().micros(), 6_000_000);
    for resim in [false, true] {
        let mut recovered = State::new(config()).unwrap();
        for r in &records {
            recovered.replay(r, resim).unwrap();
        }
        assert_eq!(recovered.digest().unwrap(), s.digest().unwrap());
    }
}
#[test]
fn one_leg_gap_retains_other_book_and_old_queue_cannot_restore_readiness() {
    let (mut s, _) = ready();
    let old = frame(&s, 2, 1_000_250, book(Leg::Down, 1_000_250));
    apply(
        &mut s,
        1_000_250,
        Input::StreamLink {
            source: 2,
            generation: 2,
            online: false,
            fault: Some("stream-connecting".into()),
        },
    );
    assert!(!s.fresh(1));
    assert!(s.venue(1, Leg::Up).unwrap().depth.timestamp_ms().is_some());
    assert!(s.execution.orders().values().all(|o| !o.active()));
    apply(&mut s, 1_000_250, old);
    assert!(!s.fresh(1));
    apply(
        &mut s,
        1_000_250,
        Input::StreamLink {
            source: 2,
            generation: 2,
            online: true,
            fault: None,
        },
    );
    apply(
        &mut s,
        1_000_250,
        Input::StreamMarket {
            source: 2,
            age_ms: 0,
            event: StreamEvent::Connected { generation: 2 },
        },
    );
    let input = frame(&s, 2, 1_000_250, book(Leg::Down, 1_000_250));
    apply(&mut s, 1_000_250, input);
    assert!(s.fresh(1));
    apply(
        &mut s,
        1_000_250,
        Input::StreamLink {
            source: 0,
            generation: 1,
            online: false,
            fault: Some("reference-sequence".into()),
        },
    );
    assert!(!s.fresh(1));
    assert!(s.references[&Symbol::Btc].spot.is_empty());
    for leg in [Leg::Up, Leg::Down] {
        assert!(s.venue(1, leg).unwrap().depth.timestamp_ms().is_some());
    }
    assert_eq!(s.rows.len(), 0);
}
#[test]
fn complete_frame_validation_fences_before_due_arrivals_or_earlier_trade() {
    for tail in [json!({"event_type":"unknown"}), book(Leg::Up, 1_000_251)] {
        let (mut s, _) = ready();
        let input = frame(&s, 1, 1_000_250, json!([trade(1_000_250), tail]));
        apply(&mut s, 1_000_250, input);
        assert!(s.rows.is_empty());
        assert!(s.execution.orders().values().all(|o| !o.active()));
        assert!(!s.fresh(1));
    }
}
#[test]
fn bad_reference_projection_age_or_sequence_cancels_before_arrival() {
    for age in [0, 2001] {
        let (mut s, _) = ready();
        let input = Input::StreamReference {
            generation: 1,
            sequence: if age == 0 { 7 } else { 6 },
            received_ns: 1_000_250_000_000,
            age_ms: age,
            fact: ReferenceFact::Data {
                frame: ReferenceFrame {
                    channel: ReferenceChannel::Spot,
                    symbol: ReferenceSymbol::Btc,
                    sequence: 2,
                    at_ms: 1_000_250,
                    snapshot: false,
                    points: vec![ReferencePoint {
                        at_ms: 1_000_250,
                        exact: "100001".into(),
                        price_micros: 100_001_000_000,
                    }],
                    raw_len: 100,
                    raw_sha256: [1; 32],
                },
            },
        };
        apply(&mut s, 1_000_250, input);
        assert!(!s.fresh(1));
        assert!(s.rows.is_empty());
        assert!(s.execution.orders().values().all(|o| !o.active()));
    }
}
#[test]
fn tick_changes_cancel_quotes_require_snapshot_and_keep_new_grid_on_recovery() {
    let (mut s, _) = ready();
    let tick = json!({"event_type":"tick_size_change","market":format!("0x{}",hex::encode([3;32])),"asset_id":"1","timestamp":"1000250","old_tick_size":"0.01","new_tick_size":"0.1"});
    let input = frame(&s, 1, 1_000_250, tick);
    let old = s.clone();
    let record = apply(&mut s, 1_000_250, input);
    assert!(!s.fresh(1));
    assert_eq!(s.venue(1, Leg::Up).unwrap().tick_pips, 1000);
    assert!(s.execution.orders().values().all(|o| !o.active()));
    let mut recovered = old;
    recovered.replay(&record, false).unwrap();
    assert_eq!(recovered.digest().unwrap(), s.digest().unwrap());
}
#[test]
fn controls_are_bound_to_owner_session_and_stream_restart_pauses() {
    let (mut s, _) = ready();
    for input in [
        Input::Resume,
        control(
            9,
            "stale",
            pm_ctl::Action::Resume {
                approval: "test".into(),
            },
        ),
        control(
            1,
            "resume-1",
            pm_ctl::Action::Resume {
                approval: "test".into(),
            },
        ),
    ] {
        assert!(s
            .plan(Event {
                sequence: s.sequence + 1,
                at_ms: 1_000_250,
                input
            })
            .is_err());
    }
    let mut wrong = control(
        1,
        "wrong-uid",
        pm_ctl::Action::Pause {
            reason: "test".into(),
        },
    );
    if let Input::Control { uid, .. } = &mut wrong {
        *uid = 43;
    }
    assert!(s
        .plan(Event {
            sequence: s.sequence + 1,
            at_ms: 1_000_250,
            input: wrong
        })
        .is_err());
    apply(
        &mut s,
        1_000_250,
        Input::StreamStart {
            uid: 42,
            bindings: bindings(),
        },
    );
    assert!(s.paused);
    assert!(!s.fresh(1));
    assert_eq!(s.sources.as_ref().unwrap().runtime.session, 2);
    assert!(s
        .execution
        .orders()
        .values()
        .all(|o| o.phase() == Phase::Finished));
}
