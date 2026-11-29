//! Storage boundaries preserve request bindings, pending evidence and money.
use super::*;

#[test]
fn private_response_in_sealed_segment_is_completed_once_without_send_authority() {
    let (dir, mut engine, reply) = private_prepared();
    engine.writer.rotate_segment().unwrap();
    append(&mut engine.writer, 4, &reply).unwrap();
    commit(&mut engine.writer).unwrap();
    engine.writer.rotate_segment().unwrap();
    drop(engine);
    let mut replay = Engine::load(&dir.0).unwrap();
    assert_eq!(replay.writer.journal_segments(), 3);
    assert_eq!(
        replay.account.execution.orders()[&1].state(),
        pm_oms::OrderState::Ack
    );
    assert_eq!(replay.account.spendable().unwrap().0, 7_800_000);
    let expected = replay.account.summary(false).unwrap();
    replay.writer.rotate_segment().unwrap();
    drop(replay);
    let before = journal_files(&dir);
    let mut replay = Engine::load(&dir.0).unwrap();
    assert_eq!(replay.account.summary(false).unwrap(), expected);
    assert_eq!(journal_files(&dir), before);
    // Even a new durable application record cannot release a historical POST.
    append(&mut replay.writer, 2, &2u64).unwrap();
    let proof = commit(&mut replay.writer).unwrap();
    assert!(replay
        .writer
        .outbox::<PlaceOrder>()
        .release(&proof)
        .unwrap()
        .is_empty());
}

#[test]
fn interrupted_execution_in_old_segment_books_money_once() {
    let (dir, mut engine, hash) = prepared(2);
    engine.writer.rotate_segment().unwrap();
    append(&mut engine.writer, 13, &raw(hash)).unwrap();
    commit(&mut engine.writer).unwrap();
    engine.writer.rotate_segment().unwrap();
    drop(engine);
    let replay = Engine::load(&dir.0).unwrap();
    let expected = replay.account.summary(false).unwrap();
    let value: serde_json::Value = serde_json::from_str(&expected).unwrap();
    assert_eq!(value["cash_micros"], 8_000_000);
    assert_eq!(value["inventory_micros"], 5_000_000);
    drop(replay);
    let before = journal_files(&dir);
    assert_eq!(
        Engine::load(&dir.0)
            .unwrap()
            .account
            .summary(false)
            .unwrap(),
        expected
    );
    assert_eq!(journal_files(&dir), before);
}

#[test]
fn damage_later_in_chain_cannot_publish_interrupted_decisions() {
    let (dir, mut engine, reply) = private_prepared();
    append(&mut engine.writer, 4, &reply).unwrap();
    commit(&mut engine.writer).unwrap();
    engine.writer.rotate_segment().unwrap();
    engine
        .writer
        .append(6, 0, 0, b"invalid engine payload")
        .unwrap();
    commit(&mut engine.writer).unwrap();
    drop(engine);
    let before = journal_files(&dir);
    assert!(Engine::load(&dir.0).is_err());
    assert_eq!(journal_files(&dir), before);
}

fn journal_files(dir: &Directory) -> Vec<(PathBuf, Vec<u8>)> {
    let mut result: Vec<_> = fs::read_dir(&dir.0)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.extension()
                .is_some_and(|ext| ext == "pmj" || ext == "manifest")
        })
        .map(|path| {
            let bytes = fs::read(&path).unwrap();
            (path, bytes)
        })
        .collect();
    result.sort();
    result
}
