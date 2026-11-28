//! Recorded decisions must detect changed clocks, digests and mixed mode payloads.
#![allow(clippy::unwrap_used)]
use super::*;
fn config() -> Config {
    serde_json::from_str(include_str!("../../../../../examples/paper.json")).unwrap()
}
#[test]
fn recorded_decision_refuses_changed_input_digest_and_schema() {
    let state = State::new(config()).unwrap();
    let input = Event {
        at_ms: 10_000,
        input: Input::Start { uid: 1 },
    };
    let mut next = state.clone();
    next.fold(&input).unwrap();
    let raw = serde_json::to_value(Record {
        paper_event: 1,
        input,
        after: next.digest().unwrap(),
    })
    .unwrap();
    let mut replay = state.clone();
    replay
        .replay(serde_json::from_value(raw.clone()).unwrap())
        .unwrap();
    assert_eq!(replay.view().unwrap(), next.view().unwrap());
    for (field, value) in [
        ("paper_event", serde_json::json!(2)),
        ("after", serde_json::to_value([0u8; 32]).unwrap()),
    ] {
        let mut altered = raw.clone();
        *altered.get_mut(field).unwrap() = value;
        assert!(state
            .clone()
            .replay(serde_json::from_value(altered).unwrap())
            .is_err());
    }
    let mut changed = raw;
    *changed.get_mut("input").unwrap().get_mut("at_ms").unwrap() = serde_json::json!(10_001);
    assert!(state
        .clone()
        .replay(serde_json::from_value(changed).unwrap())
        .is_err());
}
#[test]
fn paper_payload_discriminator_rejects_live_or_mixed_records() {
    let config = config();
    let bytes = payload(&config).unwrap();
    assert!(parse::<Config>(&bytes).is_ok());
    let mut mixed = b"engine_json=".to_vec();
    mixed.extend(serde_json::to_vec(&config).unwrap());
    assert!(parse::<Config>(&mixed).is_err());
    let mut mixed = b"paper_json=".to_vec();
    mixed.extend(
        serde_json::to_vec(&serde_json::json!({"version":2,"cash_micros":1,"token":"1234"}))
            .unwrap(),
    );
    assert!(parse::<Config>(&mixed).is_err());
}
