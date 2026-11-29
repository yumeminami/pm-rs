//! Independent raw frames exercise stream fences and credential-free recovery.
use super::*;
use crate::{
    automation::streams::Input as Stream,
    runtime_control::Action,
    strategy_runtime::source_binding::{Bindings, Link, PairedBinding},
};
use pm_feeds::{
    BookBinding, ReferenceChannel, ReferenceFact, ReferenceFrame, ReferencePoint, ReferenceSymbol,
    StreamEvent,
};

fn input(e: &mut Engine, input: Stream) {
    let now = e.account.automation.as_ref().unwrap().now;
    e.automation_event(
        now,
        Source::Stream {
            source: Box::new(input),
        },
    )
    .unwrap();
}
fn links(generation: u64, online: bool) -> Vec<Link> {
    vec![
        Link {
            generation,
            online,
            fault: None
        };
        3
    ]
}
fn bound() -> (super::super::super::tests::Directory, Engine) {
    let (dir, mut e) = super::super::super::tests::portfolio::ready();
    seed(&mut e, false);
    e.runtime_control(Action::Start, 0, "stream-start", "test session")
        .unwrap();
    input(
        &mut e,
        Stream::Start {
            session: 1,
            bindings: Bindings {
                version: 1,
                reference_provider: [7; 32],
                symbols: vec![ReferenceSymbol::Btc],
                books: [(Leg::Up, "1234"), (Leg::Down, "5678")]
                    .into_iter()
                    .map(|(leg, token)| PairedBinding {
                        market: 1,
                        leg,
                        book: BookBinding {
                            version: 2,
                            provider: [8; 32],
                            condition: [9; 32],
                            instrument: pm_types::InstrumentId::from_decimal_str(token)
                                .unwrap()
                                .bytes(),
                        },
                    })
                    .collect(),
            },
        },
    );
    input(
        &mut e,
        Stream::Links {
            links: links(1, true),
        },
    );
    (dir, e)
}
fn book(e: &mut Engine, source: usize, generation: u64, sequence: u64, age_ms: u64) {
    let now = e.account.automation.as_ref().unwrap().now;
    input(e, Stream::Market { source, age_ms, event: StreamEvent::Frame { generation, sequence,
        received_ns: now * 1_000_000,
        text: serde_json::json!({"event_type":"book","market":format!("0x{}",hex::encode([9;32])),
            "asset_id":if source==1 {"1234"} else {"5678"},"timestamp":now.to_string(),
            "bids":[{"price":"0.4","size":"20"}],"asks":[{"price":"0.6","size":"20"}],"tick_size":"0.01"}).to_string(),
    }});
}
#[test]
fn stream_snapshot_sequence_and_generation_barriers_replay_exactly() {
    let (dir, mut e) = bound();
    let now = e.account.automation.as_ref().unwrap().now;
    let mut sequence = 0;
    let mut reference = |e: &mut Engine, fact| {
        sequence += 1;
        input(
            e,
            Stream::Reference {
                generation: 1,
                sequence,
                received_ns: now * 1_000_000,
                age_ms: 0,
                fact,
            },
        );
    };
    reference(&mut e, ReferenceFact::Authenticated);
    for channel in [ReferenceChannel::Spot, ReferenceChannel::Twap] {
        reference(
            &mut e,
            ReferenceFact::Subscribed {
                symbol: ReferenceSymbol::Btc,
                channel,
            },
        );
        reference(
            &mut e,
            ReferenceFact::Data {
                frame: ReferenceFrame {
                    symbol: ReferenceSymbol::Btc,
                    channel,
                    sequence: 1,
                    at_ms: now,
                    snapshot: true,
                    points: vec![ReferencePoint {
                        at_ms: now,
                        exact: "100000.000000".into(),
                        price_micros: 100_000_000_000,
                    }],
                    raw_len: 100,
                    raw_sha256: [4; 32],
                },
            },
        );
    }
    for source in 1..=2 {
        input(
            &mut e,
            Stream::Market {
                source,
                age_ms: 0,
                event: StreamEvent::Connected { generation: 1 },
            },
        );
        book(&mut e, source, 1, 1, 0);
    }
    assert!(e
        .account
        .automation
        .as_ref()
        .unwrap()
        .sources
        .as_ref()
        .unwrap()
        .ready(1));
    book(&mut e, 1, 1, 3, 0); // A skipped delivery fences instead of patching a partial book.
    assert!(!e
        .account
        .automation
        .as_ref()
        .unwrap()
        .sources
        .as_ref()
        .unwrap()
        .ready(1));
    input(
        &mut e,
        Stream::Links {
            links: links(1, true),
        },
    );
    book(&mut e, 1, 1, 4, 0);
    assert!(
        e.account
            .automation
            .as_ref()
            .unwrap()
            .sources
            .as_ref()
            .unwrap()
            .books[0]
            .fenced
    );
    let digest = e.account.automation_digest().unwrap();
    drop(e);
    let e = Engine::load_mode(&dir.0, true).unwrap();
    assert_eq!(e.account.automation_digest().unwrap(), digest);
}
#[test]
fn stream_enrollment_rejects_direct_signal_injection_and_stale_deliveries() {
    let (_dir, mut e) = bound();
    let now = e.account.automation.as_ref().unwrap().now;
    let before = e.account.automation_digest().unwrap();
    assert!(e
        .automation_event(
            now,
            Source::Reference {
                symbol: Symbol::Btc,
                twap: false,
                points: vec![(now, 1)]
            }
        )
        .is_err());
    assert_eq!(e.account.automation_digest().unwrap(), before);
    input(
        &mut e,
        Stream::Market {
            source: 1,
            age_ms: 0,
            event: StreamEvent::Connected { generation: 1 },
        },
    );
    book(&mut e, 1, 1, 1, 2001);
    assert!(
        e.account
            .automation
            .as_ref()
            .unwrap()
            .sources
            .as_ref()
            .unwrap()
            .books[0]
            .fenced
    );
    let mut next = links(1, true);
    next[1].generation = 2;
    input(&mut e, Stream::Links { links: next });
    book(&mut e, 1, 1, 2, 0); // Queued old-generation data cannot populate the new connection.
    assert_eq!(
        e.account
            .automation
            .as_ref()
            .unwrap()
            .sources
            .as_ref()
            .unwrap()
            .books[0]
            .tracker
            .generation(),
        1
    );
    assert!(!e
        .account
        .automation
        .as_ref()
        .unwrap()
        .sources
        .as_ref()
        .unwrap()
        .ready(1));
    input(
        &mut e,
        Stream::Market {
            source: 1,
            age_ms: 0,
            event: StreamEvent::Connected { generation: 2 },
        },
    );
    book(&mut e, 1, 2, 1, 0);
    assert!(e
        .account
        .automation
        .as_ref()
        .unwrap()
        .sources
        .as_ref()
        .unwrap()
        .books[0]
        .tracker
        .ready());
    e.automation_event(now, Source::Restart).unwrap();
    assert!(!e
        .account
        .automation
        .as_ref()
        .unwrap()
        .sources
        .as_ref()
        .unwrap()
        .ready(1));
    assert!(e.account.automation.as_ref().unwrap().paused);
}
