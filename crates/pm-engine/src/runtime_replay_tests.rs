//! Reject altered runtime decisions and expired work without changing money.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
use super::*;

#[test]
fn service_restart_is_paused_and_one_shot_cannot_bypass_durable_management() {
    let (_directory, mut engine, _) = crate::engine::tests::prepared(2);
    engine
        .runtime_control(Action::Start, 10, "start", "start paused")
        .unwrap();
    engine
        .runtime_control(Action::Resume, 10, "resume", "approval-1")
        .unwrap();
    assert!(!engine.account.runtime.as_ref().unwrap().paused);
    let mut input = engine.account.execution.orders()[&1].input.clone();
    input.id = 2;
    let before = fs::read(engine.directory.join(SEGMENT)).unwrap();
    assert!(engine
        .place(Transport::Mock("127.0.0.1:1".parse().unwrap()), input)
        .is_err());
    assert_eq!(fs::read(engine.directory.join(SEGMENT)).unwrap(), before);
    engine
        .runtime_control(Action::Start, 10, "restart", "restart paused")
        .unwrap();
    assert!(engine.account.runtime.as_ref().unwrap().paused);
    assert_eq!(engine.account.runtime.as_ref().unwrap().session, 2);
}

#[test]
fn replay_rejects_forged_runtime_state_and_false_cancel_completion() {
    for mutation in 0..6 {
        let (directory, mut engine, _) = crate::engine::tests::prepared(2);
        engine
            .runtime_control(Action::Start, 10, "start", "start paused")
            .unwrap();
        let record = runtime_control::plan(
            engine.account.runtime.as_ref(),
            State {
                maintenance: false,
                session: 1,
                paused: true,
                cancel_all: false,
                action: Action::Pause,
                actor_uid: 10,
                request_id: "pause".into(),
                reason: "operator paused".into(),
                at: 1,
            },
        )
        .unwrap();
        let mut value = serde_json::to_value(record).unwrap();
        match mutation {
            0 => value["after"]["paused"] = serde_json::json!(false),
            1 => value["after"]["session"] = serde_json::json!(2),
            2 => value["runtime_control"] = serde_json::json!(2),
            3 => value["after"]["action"] = serde_json::json!("cancel-all-finished"),
            4 => value["after"]["cancel_all"] = serde_json::json!(true),
            _ => value["after"]["maintenance"] = serde_json::json!(true),
        }
        append(&mut engine.writer, 9, &value).unwrap();
        commit(&mut engine.writer).unwrap();
        drop(engine);
        assert!(
            Engine::load(&directory.0).is_err(),
            "accepted runtime mutation {mutation}"
        );
    }
}
#[test]
fn expired_request_is_rejected_before_any_journal_mutation() {
    let (_directory, mut engine, _) = crate::engine::tests::prepared(2);
    engine
        .runtime_control(Action::Start, 10, "start", "start paused")
        .unwrap();
    let (reply, _response) = tokio::sync::oneshot::channel();
    let work = Work {
        request: pm_ctl::Request {
            version: 1,
            session: 1,
            request_id: "expired".into(),
            action: Command::Resume {
                approval: "review-1".into(),
            },
        },
        uid: 10,
        deadline: Instant::now(),
        reply,
    };
    let before = fs::read(engine.directory.join(SEGMENT)).unwrap();
    let (response, shutdown) = engine
        .handle(
            &Mode::Standard,
            Transport::Mock("127.0.0.1:1".parse().unwrap()),
            &work,
            true,
            true,
        )
        .unwrap();
    assert_eq!(response.code, "request-expired");
    assert!(!shutdown);
    assert_eq!(fs::read(engine.directory.join(SEGMENT)).unwrap(), before);
}

#[cfg(all(unix, feature = "auto-strategy"))]
#[test]
fn read_only_pilot_control_cannot_begin_a_cancel_job() {
    let (_directory, mut engine, _) = crate::engine::tests::prepared(2);
    engine
        .runtime_control(Action::Start, 10, "start", "start paused")
        .unwrap();
    let (reply, _response) = tokio::sync::oneshot::channel();
    let mut work = Work {
        request: pm_ctl::Request {
            version: 1,
            session: 1,
            request_id: "check".into(),
            action: Command::CancelAll,
        },
        uid: 10,
        deadline: Instant::now() + Duration::from_secs(10),
        reply,
    };
    assert!(current_cancel_all(&engine.account, &work));
    work.request.session = 0;
    assert!(!current_cancel_all(&engine.account, &work));
    work.request.session = 1;
    let before = fs::read(engine.directory.join(SEGMENT)).unwrap();
    let route = Transport::Mock("127.0.0.1:1".parse().unwrap());
    for mode in [Mode::PilotCheck, Mode::PilotObserve, Mode::WvmPilotCheck] {
        work.request.action = Command::CancelAll;
        let (response, shutdown) = engine.handle(&mode, route, &work, true, true).unwrap();
        assert_eq!(response.code, "pilot-check-read-only");
        assert!(!shutdown);
        assert_eq!(fs::read(engine.directory.join(SEGMENT)).unwrap(), before);
        work.request.action = Command::Info;
        let (response, _) = engine.handle(&mode, route, &work, true, true).unwrap();
        assert!(response.ok);
    }
}
