//! Raw public feed records reproduce the book without a transport or live lease.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use super::*;
use crate::runtime_control::Action;
fn begin(engine: &mut Engine) {
    engine
        .runtime_control(Action::Start, 10, "start", "test book session")
        .unwrap();
    engine
        .record_book_feed(FeedInput::Session {
            session: 1,
            binding: pm_feeds::BookBinding {
                version: 1,
                provider: [1; 32],
                condition: [3; 32],
                instrument: pm_types::InstrumentId::from_decimal_str(&engine.account.opening.token)
                    .unwrap()
                    .bytes(),
            },
        })
        .unwrap();
    engine
        .record_book_feed(FeedInput::Stream {
            session: 1,
            input: StreamEvent::Connected { generation: 1 },
        })
        .unwrap();
}
fn snapshot(engine: &Engine) -> FeedInput {
    FeedInput::Stream { session:1,input:StreamEvent::Frame { generation:1,sequence:1,received_ns:1_000_000,text:serde_json::json!({"event_type":"book","market":format!("0x{}",hex::encode([3;32])),"asset_id":engine.account.opening.token,"timestamp":"1000","bids":[{"price":"0.42","size":"3.5"}],"asks":[{"price":"0.46","size":"2"}]}).to_string() } }
}
#[test]
fn book_records_replay_and_new_session_cannot_inherit_a_ready_snapshot() {
    let (dir, mut engine, _) = crate::engine::tests::prepared(2);
    begin(&mut engine);
    let input = snapshot(&engine);
    engine.record_book_feed(input).unwrap();
    assert!(engine
        .account
        .primary
        .book_feed
        .as_ref()
        .unwrap()
        .book
        .ready());
    let before = engine.account.summary(false).unwrap();
    let binding = engine
        .account
        .primary
        .book_feed
        .as_ref()
        .unwrap()
        .book
        .binding
        .clone();
    drop(engine);
    let mut engine = Engine::load(&dir.0).unwrap();
    assert_eq!(engine.account.summary(false).unwrap(), before);
    engine
        .runtime_control(Action::Start, 10, "restart", "test restart")
        .unwrap();
    engine
        .record_book_feed(FeedInput::Session {
            session: 2,
            binding,
        })
        .unwrap();
    assert!(!engine
        .account
        .primary
        .book_feed
        .as_ref()
        .unwrap()
        .book
        .ready());
    assert!(engine.account.plan_book_feed(snapshot(&engine)).is_err());
}
#[test]
fn replay_rejects_forged_feed_decisions_bytes_and_receive_sequence() {
    for mutation in 0..4 {
        let (dir, mut engine, _) = crate::engine::tests::prepared(2);
        begin(&mut engine);
        let record = engine.account.plan_book_feed(snapshot(&engine)).unwrap();
        let mut value = serde_json::to_value(record).unwrap();
        match mutation {
            0 => value["decision"]["book"]["best_bid"]["price_pips"] = serde_json::json!(4300),
            1 => value["book_feed"]["input"]["sequence"] = serde_json::json!(2),
            2 => value["book_feed"]["input"]["text"] = serde_json::json!("{}"),
            _ => value["book_feed"]["session"] = serde_json::json!(2),
        }
        append(&mut engine.writer, 13, &value).unwrap();
        commit(&mut engine.writer).unwrap();
        drop(engine);
        assert!(Engine::load(&dir.0).is_err());
    }
}
