//! Account-wide cash and instrument-bound qualification, using explicit amount oracles.
use super::*;
use crate::{authorizations::Event as Auth, instruments::Config};
use pm_types::{InstrumentId, Micros, Qty, Side};

fn token(n: &str) -> InstrumentId {
    InstrumentId::from_decimal_str(n).unwrap()
}
pub(in crate::engine) fn opened() -> (Directory, Engine) {
    opened_at("http://127.0.0.1:9")
}
pub(in crate::engine) fn opened_at(origin: &str) -> (Directory, Engine) {
    let dir = Directory(std::env::temp_dir().join(format!(
        "pm-portfolio-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )));
    let engine = Engine::initialize(
        &dir.0,
        Opening {
            portfolio: Some(vec![
                Config {
                    token: "1234".into(),
                    tick: "0.01".into(),
                },
                Config {
                    token: "5678".into(),
                    tick: "0.01".into(),
                },
            ]),
            version: 6,
            cash: 10_000_000,
            token: "1234".into(),
            tick: "0.01".into(),
            identity: Some(crate::identity::Identity::legacy().unwrap()),
            clob: Some(pm_venue::ClobBinding {
                origin: origin.trim_end_matches('/').into(),
                owner_sha256: pm_codec::sha256(b"test-owner"),
            }),
        },
    )
    .unwrap();
    (dir, engine)
}
pub(in crate::engine) fn balance(
    engine: &Engine,
    instrument: InstrumentId,
    at: u64,
    height: u64,
    cash: i64,
    shares: i64,
) -> BalanceEvent {
    let mut value = serde_json::to_value(balance_replay::round(engine, at, height)).unwrap();
    value["evidence"]["token"] = json!(instrument.bytes());
    for row in value["evidence"]["observations"].as_array_mut().unwrap() {
        match row["id"].as_u64().unwrap() {
            4 => row["selected"]["micros"] = json!(cash),
            5 => row["selected"]["micros"] = json!(shares),
            _ => {}
        }
    }
    serde_json::from_value(value).unwrap()
}
pub(in crate::engine) fn authorize(engine: &mut Engine, instrument: InstrumentId, at: u64) {
    let context = engine
        .account
        .authorization_context_for(instrument)
        .unwrap();
    engine
        .record_authorizations_for(instrument, Auth::Begin { at, context })
        .unwrap();
    engine
        .record_authorizations_for(
            instrument,
            authorization_replay::round(engine, context, at, 5_000_000),
        )
        .unwrap();
}
pub(in crate::engine) fn ready() -> (Directory, Engine) {
    ready_at("http://127.0.0.1:9")
}
pub(in crate::engine) fn ready_at(origin: &str) -> (Directory, Engine) {
    let providers = ["http://127.0.0.1:1".into(), "http://127.0.0.1:2".into()];
    ready_with_providers(origin, &providers)
}
pub(in crate::engine) fn ready_with_providers(
    origin: &str,
    providers: &[String; 2],
) -> (Directory, Engine) {
    let (dir, mut e) = opened_at(origin);
    let rpc = pm_venue::BalanceRpc::new(providers).unwrap();
    let auth =
        pm_venue::AuthorizationRpc::for_wallet_signer(providers, pm_venue::WalletSigner::Owner)
            .unwrap();
    for instrument in [token("1234"), token("5678")] {
        e.record_balances_for(
            instrument,
            BalanceEvent::Bind {
                at: 1000,
                binding: rpc.binding().clone(),
            },
        )
        .unwrap();
        for at in [1000, 1001] {
            e.record_balances_for(
                instrument,
                balance(
                    &e,
                    instrument,
                    at,
                    at.checked_sub(900).unwrap(),
                    10_000_000,
                    0,
                ),
            )
            .unwrap();
        }
        e.record_authorizations_for(
            instrument,
            Auth::Bind {
                at: 1001,
                binding: auth.binding().clone(),
            },
        )
        .unwrap();
        authorize(&mut e, instrument, 1001);
    }
    (dir, e)
}
fn input(id: u64, token: &str, side: &str) -> Input {
    serde_json::from_value(json!({"id":id,"token":token,"side":side,"price":"0.44","size":"5","order_type":"GTD","expiration":2000000000,"salt":id,"timestamp_ms":1700000000000u64})).unwrap()
}
fn book(e: &mut Engine, id: u64, asset: &str, side: Side, cash: i64, height: u64) {
    e.account
        .prepared(
            input(id, asset, if side == Side::Buy { "BUY" } else { "SELL" }),
            pm_codec::sha256(&id.to_le_bytes()),
        )
        .unwrap();
    let key =
        pm_ledger::ExecutionKey::new(pm_types::IntentId::new(id).unwrap(), b"fixture").unwrap();
    e.account
        .execution
        .observe(crate::account::ExecutionFact {
            instrument: token(asset),
            key,
            execution: pm_ledger::Execution::new(
                side,
                Micros::new(cash),
                Qty::new(5_000_000).unwrap(),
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
            height,
            hash: [3; 32],
        },
    );
}
#[test]
fn two_instruments_spend_one_cash_and_allowance_pool() {
    let (_dir, mut e) = ready();
    for (id, t) in [(1, "1234"), (2, "5678")] {
        e.account
            .prepared(input(id, t, "BUY"), pm_codec::sha256(&id.to_le_bytes()))
            .unwrap();
    }
    for t in ["1234", "5678"] {
        assert_eq!(e.account.available_for(token(t)).unwrap(), (5_600_000, 0));
        assert_eq!(e.account.spendable_for(token(t)).unwrap(), (600_000, 0));
        assert!(e.account.reserve(&input(3, t, "BUY")).is_err());
    }
    assert!(e.account.reserve(&input(3, "9999", "BUY")).is_err());
    assert_eq!(
        e.account.execution.book().settled_cash().micros(),
        10_000_000
    );
}
#[test]
fn receipt_block_cuts_sum_all_cash_but_only_the_selected_inventory() {
    let (_dir, mut e) = ready();
    book(&mut e, 1, "1234", Side::Buy, 2_000_000, 102);
    book(&mut e, 2, "5678", Side::Buy, 1_000_000, 103);
    let block = pm_venue::BalanceBlock {
        height: 102,
        hash: [3; 32],
        timestamp: 1002,
    };
    assert_eq!(
        e.account
            .balance_at_for(token("1234"), block)
            .unwrap()
            .unwrap(),
        pm_reconcile::Amounts {
            cash: 8_000_000,
            shares: 5_000_000
        }
    );
    assert_eq!(
        e.account
            .balance_at_for(token("5678"), block)
            .unwrap()
            .unwrap(),
        pm_reconcile::Amounts {
            cash: 8_000_000,
            shares: 0
        }
    );
    for t in ["1234", "5678"] {
        assert_eq!(
            e.account.balance_debts_for(token(t), 102).unwrap(),
            pm_reconcile::Amounts {
                cash: 1_000_000,
                shares: 0
            }
        );
        e.record_balances_for(
            token(t),
            balance(&e, token(t), 1003, 103, 7_000_000, 5_000_000),
        )
        .unwrap();
        authorize(&mut e, token(t), 1003);
    }
    book(&mut e, 3, "1234", Side::Sell, 2_500_000, 104);
    assert_eq!(
        e.account
            .balance_debts_for(token("1234"), 103)
            .unwrap()
            .shares,
        5_000_000
    );
    assert_eq!(
        e.account
            .balance_debts_for(token("5678"), 103)
            .unwrap()
            .shares,
        0
    );
    assert_eq!(
        e.account.available_for(token("1234")).unwrap(),
        (9_500_000, 0)
    );
    assert_eq!(
        e.account.available_for(token("5678")).unwrap(),
        (9_500_000, 5_000_000)
    );
    e.account.receipt_anchors.clear();
    for t in ["1234", "5678"] {
        assert!(e.account.balance_at_for(token(t), block).unwrap().is_none());
    }
}
#[test]
fn sell_reserves_cannot_borrow_another_instruments_inventory() {
    let (_dir, mut e) = ready();
    book(&mut e, 1, "1234", Side::Buy, 2_000_000, 102);
    for (t, shares) in [("1234", 5_000_000), ("5678", 0)] {
        e.record_balances_for(
            token(t),
            balance(&e, token(t), 1002, 102, 8_000_000, shares),
        )
        .unwrap();
        authorize(&mut e, token(t), 1002);
    }
    assert!(e.account.reserve(&input(2, "5678", "SELL")).is_err());
    e.account
        .prepared(input(2, "1234", "SELL"), [2; 32])
        .unwrap();
    assert_eq!(e.account.available_for(token("1234")).unwrap().1, 0);
    assert!(e.account.reserve(&input(3, "1234", "SELL")).is_err());
    assert!(e.account.reserve(&input(3, "5678", "SELL")).is_err());
}
#[test]
fn evidence_and_decision_scopes_cannot_cross_instruments() {
    let (_dir, mut e) = ready();
    let a = token("1234");
    let b = token("5678");
    let before = e.account.summary(false).unwrap();
    assert!(e
        .account
        .plan_balances_for(b, balance(&e, a, 1002, 102, 10_000_000, 0))
        .is_err());
    let mut record = e
        .account
        .plan_balances_for(a, balance(&e, a, 1002, 102, 10_000_000, 0))
        .unwrap();
    record.instrument = Some(b.bytes());
    assert!(e.account.apply_balances(&record).is_err());
    record.instrument = None;
    assert!(e.account.apply_balances(&record).is_err());
    assert_eq!(e.account.summary(false).unwrap(), before);
    let context = e.account.authorization_context_for(a).unwrap();
    assert!(e
        .account
        .plan_authorizations_for(b, Auth::Begin { at: 1002, context })
        .is_err());
    for id in [a, b] {
        let c = e.account.authorization_context_for(id).unwrap();
        e.record_authorizations_for(
            id,
            Auth::Begin {
                at: 1002,
                context: c,
            },
        )
        .unwrap();
    }
    let before = e.account.summary(false).unwrap();
    assert!(e
        .account
        .plan_authorizations_for(b, authorization_replay::round(&e, context, 1002, 5_000_000))
        .is_err());
    assert_eq!(e.account.summary(false).unwrap(), before);
}
#[test]
fn qualification_is_independent_and_reconstructs_from_explicit_scope() {
    let (dir, mut e) = ready();
    let a = token("1234");
    let b = token("5678");
    let context = e.account.authorization_context_for(b).unwrap();
    e.record_authorizations_for(b, Auth::Begin { at: 1002, context })
        .unwrap();
    assert!(e.account.spendable_for(b).is_err());
    assert_eq!(e.account.spendable_for(a).unwrap(), (5_000_000, 0));
    let before = e.account.summary(false).unwrap();
    drop(e);
    let e = Engine::load(&dir.0).unwrap();
    assert_eq!(e.account.summary(false).unwrap(), before);
    assert_eq!(
        e.account.authorization_context_for(a).unwrap().generation,
        2
    );
    assert_eq!(
        e.account.authorization_context_for(b).unwrap().generation,
        3
    );
}
#[test]
fn shared_cash_qualification_observed_on_one_token_constrains_the_other() {
    let (dir, mut e) = ready();
    let a = token("1234");
    let b = token("5678");
    e.record_balances_for(a, balance(&e, a, 1002, 102, 6_000_000, 0))
        .unwrap();
    assert_eq!(
        e.account.balance_budget_for(b).unwrap().unwrap().cash,
        6_000_000
    );
    e.record_balances_for(a, balance(&e, a, 1003, 103, 6_000_000, 0))
        .unwrap();
    assert!(e.account.balance_budget_for(b).unwrap().is_none());
    assert!(e.account.reserve(&input(1, "5678", "BUY")).is_err());
    let before = e.account.summary(false).unwrap();
    drop(e);
    assert_eq!(
        Engine::load(&dir.0)
            .unwrap()
            .account
            .summary(false)
            .unwrap(),
        before
    );
}
#[test]
fn shared_allowance_revocation_survives_a_different_tokens_old_read_and_refresh_begin() {
    let (dir, mut e) = ready();
    let a = token("1234");
    let b = token("5678");
    e.record_balances_for(b, balance(&e, b, 1002, 102, 10_000_000, 0))
        .unwrap();
    let context = e.account.authorization_context_for(b).unwrap();
    e.record_authorizations_for(b, Auth::Begin { at: 1002, context })
        .unwrap();
    e.record_authorizations_for(b, authorization_replay::round(&e, context, 1002, 0))
        .unwrap();
    assert_eq!(e.account.spendable_for(a).unwrap().0, 0);
    assert!(e.account.reserve(&input(1, "1234", "BUY")).is_err());
    let context = e.account.authorization_context_for(b).unwrap();
    e.record_authorizations_for(b, Auth::Begin { at: 1003, context })
        .unwrap();
    assert_eq!(e.account.spendable_for(a).unwrap().0, 0);
    e.record_authorizations_for(
        b,
        Auth::Unavailable {
            at: 1003,
            generation: context.generation,
        },
    )
    .unwrap();
    assert_eq!(e.account.spendable_for(a).unwrap().0, 0);
    let before = e.account.summary(false).unwrap();
    drop(e);
    let mut e = Engine::load(&dir.0).unwrap();
    assert_eq!(e.account.summary(false).unwrap(), before);
    assert_eq!(e.account.spendable_for(a).unwrap().0, 0);
    e.record_balances_for(b, balance(&e, b, 1004, 103, 10_000_000, 0))
        .unwrap();
    authorize(&mut e, b, 1004);
    assert_eq!(e.account.spendable_for(a).unwrap().0, 5_000_000);
}
#[test]
fn shared_operator_revocation_blocks_another_tokens_inventory() {
    let (_dir, mut e) = ready();
    let a = token("1234");
    let b = token("5678");
    book(&mut e, 1, "1234", Side::Buy, 2_000_000, 102);
    for (id, shares) in [(a, 5_000_000), (b, 0)] {
        e.record_balances_for(id, balance(&e, id, 1002, 102, 8_000_000, shares))
            .unwrap();
        authorize(&mut e, id, 1002);
    }
    assert_eq!(e.account.spendable_for(a).unwrap().1, 5_000_000);
    let context = e.account.authorization_context_for(b).unwrap();
    e.record_authorizations_for(b, Auth::Begin { at: 1003, context })
        .unwrap();
    let mut value =
        serde_json::to_value(authorization_replay::round(&e, context, 1003, 5_000_000)).unwrap();
    for row in value["evidence"]["observations"].as_array_mut().unwrap() {
        if row["id"] == 5 {
            row["selected"]["word"] = json!(([0; 32]));
        }
    }
    let event: Auth = serde_json::from_value(value).unwrap();
    let record = e.account.plan_authorizations_for(b, event.clone()).unwrap();
    let mut erased = serde_json::to_value(record).unwrap();
    erased["decision"].as_object_mut().unwrap().remove("shared");
    assert!(e
        .account
        .apply_authorizations(&serde_json::from_value(erased).unwrap())
        .is_err());
    e.record_authorizations_for(b, event).unwrap();
    assert_eq!(e.account.spendable_for(a).unwrap().1, 0);
    assert!(e.account.reserve(&input(2, "1234", "SELL")).is_err());
    let context = e.account.authorization_context_for(b).unwrap();
    e.record_authorizations_for(b, Auth::Begin { at: 1004, context })
        .unwrap();
    assert_eq!(e.account.spendable_for(a).unwrap().1, 0);
}
#[test]
fn portfolio_initialization_and_record_versions_are_bounded() {
    let (_dir, e) = opened();
    assert!(e.account.reserve(&input(1, "1234", "BUY")).is_err());
    assert!(e.account.reserve(&input(1, "5678", "BUY")).is_err());
    for fault in ["missing", "legacy", "duplicate", "primary", "tick", "bound"] {
        let mut opening = e.account.opening.clone();
        match fault {
            "missing" => opening.portfolio = None,
            "legacy" => opening.version = 4,
            "duplicate" => {
                opening.portfolio = Some(vec![
                    Config {
                        token: "1234".into(),
                        tick: "0.01".into()
                    };
                    2
                ])
            }
            "primary" => opening.token = "9999".into(),
            "tick" => opening.portfolio.as_mut().unwrap()[1].tick = "0.00".into(),
            "bound" => {
                opening.portfolio = Some(vec![
                    Config {
                        token: "1234".into(),
                        tick: "0.01".into()
                    };
                    257
                ])
            }
            _ => {}
        }
        assert!(Account::new(opening).is_err(), "{fault}");
    }
    let (_dir, mut legacy, _) = private_prepared();
    let rpc =
        pm_venue::BalanceRpc::new(&["http://127.0.0.1:1".into(), "http://127.0.0.1:2".into()])
            .unwrap();
    let mut record = legacy
        .account
        .plan_balances(BalanceEvent::Bind {
            at: 1000,
            binding: rpc.binding().clone(),
        })
        .unwrap();
    record.instrument = Some(legacy.account.primary.id.bytes());
    assert!(legacy.account.apply_balances(&record).is_err());
}
