//! Repeated hashes retain every allocation identity check inside one page.
use super::*;

#[test]
fn valid_first_allocation_cannot_authorize_changed_later_identity() {
    let (_dir, mut e, hash) = archived();
    for field in 0..4 {
        let mut p = late(&e, hash);
        let mut second = p.allocations[0].clone();
        second.trade.trade_id = "changed-later-allocation".into();
        match field {
            0 => second.owner_sha256 = [3; 32],
            1 => second.wallet = [3; 20],
            2 => second.instrument = [3; 32],
            _ => second.buy = false,
        }
        p.allocations.push(second);
        e.record_history(History::Begin {
            token: p.instrument,
        })
        .unwrap();
        let generation =
            e.account.history.as_ref().unwrap().scopes[&e.account.primary.id].scan_generation;
        let before = e.account.summary(false).unwrap();
        let bytes = e.writer.journal_bytes().unwrap();
        assert!(e
            .record_history(History::Page {
                generation,
                page: Box::new(p)
            })
            .is_err());
        assert_eq!(e.account.summary(false).unwrap(), before);
        assert_eq!(e.writer.journal_bytes().unwrap(), bytes);
    }
}

#[test]
fn repeated_owned_and_unknown_hashes_preserve_holds_and_exact_replay() {
    let (dir, mut e, hash) = archived();
    let mut p = late(&e, hash);
    p.allocations[0].trade.quantity_micros = 500_000;
    let mut second = p.allocations[0].clone();
    second.trade.trade_id = "second-owned-fill".into();
    second.trade.transaction = Some([52; 32]);
    p.allocations.push(second.clone());
    second.order_hash = [90; 32];
    second.trade.trade_id = "first-unknown-fill".into();
    p.allocations.push(second.clone());
    second.trade.trade_id = "second-unknown-fill".into();
    p.allocations.push(second);
    finish(&mut e, p.clone());
    assert_eq!(e.account.available().unwrap().0, 9_591_808);
    assert_eq!(e.account.history.as_ref().unwrap().receipts.len(), 2);
    finish(&mut e, p);
    assert_eq!(e.account.available().unwrap().0, 9_591_808);
    assert_eq!(e.account.history.as_ref().unwrap().receipts.len(), 2);
    let expected = e.account.summary(false).unwrap();
    drop(e);
    assert_eq!(
        Engine::load_mode(&dir.0, true)
            .unwrap()
            .account
            .summary(false)
            .unwrap(),
        expected
    );
}

#[test]
fn owned_other_asset_is_not_unknown_and_later_wrong_token_is_rejected() {
    let (_dir, mut e, hash) = archived();
    let other = *e.account.additional.keys().next().unwrap();
    let mut p = late(&e, hash);
    p.instrument = other.bytes();
    let mut second = p.allocations[0].clone();
    second.trade.trade_id = "second-other-asset-fill".into();
    p.allocations.push(second);
    finish(&mut e, p.clone());
    assert!(!e.account.financial_pending());
    assert!(e.account.history.as_ref().unwrap().receipts.is_empty());
    p.allocations[1].instrument = other.bytes();
    e.record_history(History::Begin {
        token: p.instrument,
    })
    .unwrap();
    let generation = e.account.history.as_ref().unwrap().scopes[&other].scan_generation;
    let before = e.account.summary(false).unwrap();
    let bytes = e.writer.journal_bytes().unwrap();
    assert!(e
        .record_history(History::Page {
            generation,
            page: Box::new(p)
        })
        .is_err());
    assert_eq!(e.account.summary(false).unwrap(), before);
    assert_eq!(e.writer.journal_bytes().unwrap(), bytes);
}
