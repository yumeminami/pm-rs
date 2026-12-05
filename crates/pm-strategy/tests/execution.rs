//! Exercise account execution through Pack's replay entry point. Explicit
//! timestamps make execution and recovery reproducible. Rejected: sleeps
//! or direct mutation of account state for test setup.
#![allow(clippy::disallowed_macros)]
#![allow(clippy::unwrap_used, clippy::arithmetic_side_effects, clippy::panic)]

use pm_strategy::{
    account::{RecordKind, Status},
    book::{Book, Level},
    fill::Fill,
    *,
};
use pm_types::Price;

const B0: i64 = 10_000_000_000;
const UP: TokenId = TokenId(1);
const DOWN: TokenId = TokenId(2);
const ID: WindowId = WindowId {
    asset: Asset::Btc,
    t0_s: 0,
};

struct Signal(StrategyId, GateMode);
impl Strategy for Signal {
    fn id(&self) -> StrategyId {
        self.0
    }
    fn spec(&self) -> &StrategySpec {
        static ENFORCE: StrategySpec =
            StrategySpec::new(Tier::Paper, Style::Take, GateMode::Enforce, &[Asset::Btc]);
        static REPORT: StrategySpec = StrategySpec::new(
            Tier::Control,
            Style::Take,
            GateMode::ReportOnly,
            &[Asset::Btc],
        );
        match self.1 {
            GateMode::Enforce => &ENFORCE,
            GateMode::ReportOnly => &REPORT,
        }
    }
    fn on_trade(&mut self, _: &Ctx, p: &Print) -> Option<Intent> {
        Some(Intent::Take {
            token: p.token,
            p_model_ppm: Some(625_000),
        })
    }
}

fn account(id: &'static str, cash: i64, card: Option<RiskCard>) -> Account {
    Account::new(StrategyId(id), cash, 1000, card).unwrap()
}

fn one(id: &'static str, gate: GateMode, card: Option<RiskCard>) -> Pack {
    Pack::new(vec![(
        Box::new(Signal(StrategyId(id), gate)),
        account(id, B0, card),
    )])
    .unwrap()
}

fn registered(id: &'static str) -> Pack {
    Pack::new(vec![(
        strategies::by_id(id).unwrap(),
        account(id, B0, None),
    )])
    .unwrap()
}

fn open(pack: &mut Pack, at: u64, id: WindowId) {
    pack.apply(Event::WindowOpen {
        at_ms: at,
        window: Window {
            id,
            len_s: 300,
            up: UP,
            down: DOWN,
            fee_rate_ppm: 50_000,
            tick_pips: 100,
            min_size_micros: 5_000_000,
            k_micros: None,
        },
    });
}

fn levels(values: &[(u32, i64)]) -> Vec<Level> {
    values
        .iter()
        .map(|&(p, n)| Level {
            price: Price::new(p),
            size_micros: n * 1_000_000,
        })
        .collect()
}

fn book(
    pack: &mut Pack,
    at_ms: u64,
    token: TokenId,
    bids: &[(u32, i64)],
    asks: &[(u32, i64)],
) -> Vec<(StrategyId, Record)> {
    pack.apply(Event::Book {
        at_ms,
        token,
        book: Book::new(levels(bids), levels(asks)).unwrap(),
    })
}

fn print(
    pack: &mut Pack,
    at_ms: u64,
    token: TokenId,
    side: TakerSide,
    price_pips: u32,
    size: i64,
) -> Vec<(StrategyId, Record)> {
    pack.apply(Event::Print(Print {
        token,
        at_ms,
        side,
        price_pips,
        size_micros: size * 1_000_000,
        wallet_tag: None,
    }))
}

fn tick(pack: &mut Pack, at_ms: u64) -> Vec<(StrategyId, Record)> {
    pack.apply(Event::Tick { at_ms })
}

fn fills(records: &[(StrategyId, Record)]) -> Vec<Fill> {
    records
        .iter()
        .flat_map(|(_, r)| match &r.kind {
            RecordKind::Fill { levels, .. } => levels.as_slice(),
            _ => &[],
        })
        .copied()
        .collect()
}

fn state(pack: &Pack) -> &Account {
    pack.accounts().next().unwrap().1
}

fn take_setup(pack: &mut Pack, id: WindowId, at: u64) {
    open(pack, at, id);
    book(pack, at, UP, &[], &[(5000, 1000)]);
    print(pack, at, UP, TakerSide::Buy, 5000, 50);
}

#[test]
fn taker_latency_price_cap_and_half_depth() {
    let mut p = one("report", GateMode::ReportOnly, None);
    take_setup(&mut p, ID, 100);
    assert!(fills(&book(&mut p, 1099, UP, &[], &[(4900, 50)])).is_empty());
    assert!(fills(&book(&mut p, 1100, DOWN, &[], &[(4800, 400)])).is_empty());
    let trades = fills(&book(
        &mut p,
        1100,
        UP,
        &[],
        &[(5000, 10), (5200, 20), (5201, 100)],
    ));
    assert_eq!(
        trades
            .iter()
            .map(|f| (f.price_pips, f.shares_micros))
            .collect::<Vec<_>>(),
        [(5000, 5_000_000), (5200, 10_000_000)]
    );
    assert!(fills(&book(&mut p, 1200, UP, &[], &[(4900, 1000)])).is_empty());
}

#[test]
fn expiry_includes_exact_twelve_second_boundary() {
    let mut p = one("test", GateMode::Enforce, None);
    take_setup(&mut p, ID, 100);
    assert_eq!(
        fills(&book(&mut p, 12_100, UP, &[], &[(5000, 10)])).len(),
        1
    );
    let mut p = one("test", GateMode::Enforce, None);
    take_setup(&mut p, ID, 100);
    let out = book(&mut p, 12_101, UP, &[], &[(5000, 10)]);
    assert!(fills(&out).is_empty());
    assert!(out.iter().any(|(_, r)| matches!(
        r.kind,
        RecordKind::NoFill {
            reason: "no_snapshot"
        }
    )));
}

#[test]
fn gate_checks_paid_price_and_report_only_logs_failure() {
    let mut p = Pack::new(vec![
        (
            Box::new(Signal(StrategyId("report"), GateMode::ReportOnly)),
            account("report", B0, None),
        ),
        (
            Box::new(Signal(StrategyId("enforce"), GateMode::Enforce)),
            account("enforce", B0, None),
        ),
    ])
    .unwrap();
    take_setup(&mut p, ID, 100);
    let out = book(&mut p, 1100, UP, &[], &[(5000, 10), (5100, 10)]);
    let [(first, _), (second, _)] = out.as_slice() else {
        panic!("expected two atomic journal records");
    };
    assert_eq!(
        (*first, *second),
        (StrategyId("enforce"), StrategyId("report"))
    );
    let trades = fills(&out);
    assert_eq!(trades.len(), 3);
    assert_eq!(trades.first().map(|f| f.edge_ppm), Some(Some(50_000)));
    let fail = trades.last().unwrap();
    assert_eq!(
        (fail.price_pips, fail.edge_ppm, fail.gate_pass),
        (5100, Some(45_005), false)
    );
    let mut accounts = p.accounts();
    assert_eq!(accounts.next().unwrap().1.counters().gate_report_fail, 0);
    assert_eq!(accounts.next().unwrap().1.counters().gate_report_fail, 1);
}

#[test]
fn independent_accounts_and_one_position_per_window() {
    let mut p = Pack::new(vec![
        (
            Box::new(Signal(StrategyId("small"), GateMode::Enforce)),
            account("small", 500_000_000, None),
        ),
        (
            Box::new(Signal(StrategyId("large"), GateMode::Enforce)),
            account("large", B0, None),
        ),
    ])
    .unwrap();
    take_setup(&mut p, ID, 100);
    let out = book(&mut p, 1100, UP, &[], &[(5000, 20)]);
    assert_eq!(
        fills(&out)
            .iter()
            .map(|f| f.shares_micros)
            .collect::<Vec<_>>(),
        [10_000_000, 9_000_000]
    );
    let balances = p
        .accounts()
        .map(|(_, a)| a.cash_micros())
        .collect::<Vec<_>>();
    assert_eq!(balances, [B0 - 5_125_000, 500_000_000 - 4_612_500]);
    assert!(print(&mut p, 1200, DOWN, TakerSide::Buy, 5000, 100).is_empty());
    assert!(fills(&book(&mut p, 2200, UP, &[], &[(5000, 1000)])).is_empty());
    assert_eq!(
        p.accounts()
            .map(|(_, a)| a.cash_micros())
            .collect::<Vec<_>>(),
        balances
    );
}

fn pair_setup(p: &mut Pack, first_at: u64, second_at: u64) {
    open(p, 0, ID);
    book(p, first_at, UP, &[], &[(4000, 100)]);
    book(p, second_at, DOWN, &[], &[(4500, 100)]);
}

#[test]
fn stale_pair_never_schedules() {
    let mut p = registered("S002");
    pair_setup(&mut p, 13_999, 15_000);
    assert!(tick(&mut p, 15_000)
        .iter()
        .any(|(_, r)| r.kind == RecordKind::StaleLeg));
    assert_eq!(state(&p).counters().stale_leg, 1);
    assert!(book(&mut p, 16_000, UP, &[], &[(4000, 100)]).is_empty());
    assert!(book(&mut p, 16_001, DOWN, &[], &[(4500, 100)]).is_empty());
}

#[test]
fn lock_never_books_one_leg_and_uses_first_snapshots() {
    let mut p = registered("S002");
    pair_setup(&mut p, 14_000, 15_000);
    tick(&mut p, 15_000);
    assert!(fills(&book(&mut p, 16_000, UP, &[], &[(4100, 20)])).is_empty());
    book(&mut p, 16_100, UP, &[], &[(4000, 100)]);
    assert_eq!(state(&p).cash_micros(), B0);
    let out = book(&mut p, 16_400, DOWN, &[], &[(4600, 50)]);
    assert_eq!(
        fills(&out)
            .iter()
            .map(|f| (f.price_pips, f.shares_micros))
            .collect::<Vec<_>>(),
        [(4100, 10_000_000), (4600, 10_000_000)]
    );
    let out = p.apply(Event::WindowResolved {
        at_ms: 300_000,
        window: ID,
        up_won: false,
    });
    assert!(out.iter().any(|(_, r)| matches!(
        r.kind,
        RecordKind::Settle {
            payoff_micros: 10_000_000,
            ..
        }
    )));
}

#[test]
fn lock_missing_or_too_small_complement_is_atomic() {
    for complement in [false, true] {
        let mut p = registered("S002");
        pair_setup(&mut p, 14_000, 15_000);
        tick(&mut p, 15_000);
        book(&mut p, 16_000, UP, &[], &[(4100, 30)]);
        let out = if complement {
            book(&mut p, 16_100, DOWN, &[], &[(4600, 8)])
        } else {
            tick(&mut p, 27_001)
        };
        assert!(fills(&out).is_empty());
        assert_eq!(state(&p).cash_micros(), B0);
        assert!(state(&p).positions().is_empty());
    }
}

#[test]
fn negative_control_always_rejects_even_when_book_improves() {
    let mut p = registered("S035");
    open(&mut p, 0, ID);
    book(&mut p, 270_000, UP, &[], &[(5000, 100)]);
    for price in [9000, 9500, 9900] {
        let out = print(&mut p, 270_000, UP, TakerSide::Buy, price, 20);
        assert!(out
            .iter()
            .any(|(_, r)| matches!(r.kind, RecordKind::GateReject(_))));
    }
    assert!(fills(&book(&mut p, 271_000, UP, &[], &[(4000, 100)])).is_empty());
    assert_eq!(state(&p).counters().gate_rejects, 3);
}

#[test]
fn late_control_logs_missing_model_and_respects_absolute_cap() {
    let mut p = registered("S034");
    open(&mut p, 0, ID);
    book(&mut p, 300_000, UP, &[], &[(300, 100)]);
    print(&mut p, 300_001, UP, TakerSide::Sell, 300, 20);
    let out = book(&mut p, 301_001, UP, &[], &[(300, 20), (301, 100)]);
    let trades = fills(&out);
    assert_eq!(trades.len(), 1);
    let f = trades.first().unwrap();
    assert_eq!((f.edge_ppm, f.gate_pass), (None, false));
    assert_eq!(state(&p).counters().gate_report_fail, 1);
}

#[test]
fn settlement_pnl_drawdown_throttle_stop_and_recovery() {
    let card = Some(RiskCard {
        dd_throttle_ppm: 5000,
        throttle_size_multiplier_ppm: 500_000,
        dd_stop_ppm: 13_000,
    });
    let mut p = one("test", GateMode::Enforce, card);
    let mut recovered = account("test", B0, card);
    for (index, won) in [false, false, true].into_iter().enumerate() {
        let start = u64::try_from(index).unwrap() * 301;
        let at = start * 1000;
        let id = WindowId { t0_s: start, ..ID };
        take_setup(&mut p, id, at);
        let out = book(&mut p, at + 1000, UP, &[], &[(5000, 1000)]);
        for (_, r) in &out {
            recovered.recover(r).unwrap();
        }
        let qty = fills(&out).first().map(|f| f.shares_micros);
        assert_eq!(
            qty,
            [Some(195_000_000), Some(96_000_000), None]
                .get(index)
                .copied()
                .unwrap()
        );
        let out = p.apply(Event::WindowResolved {
            at_ms: at + 300_000,
            window: id,
            up_won: won,
        });
        for (_, r) in &out {
            recovered.recover(r).unwrap();
            if matches!(r.kind, RecordKind::Settle { .. }) {
                assert_eq!(recovered.status(), state(&p).status());
            }
        }
        assert_eq!(recovered.cash_micros(), state(&p).cash_micros());
        assert_eq!(recovered.positions(), state(&p).positions());
        assert_eq!(recovered.counters(), state(&p).counters());
    }
    let state = state(&p);
    assert_eq!(state.net_pnl_micros(), -149_137_500);
    assert_eq!(state.max_drawdown_ppm(), 14_913);
    assert_eq!(state.status(), Status::Stopped { reason: "drawdown" });
    assert_eq!(state.counters().trades, 2);
    assert_eq!(state.counters().losses, 2);
}

#[test]
fn wallet_follow_uses_exact_delayed_decision_then_execution_latency() {
    let mut p = registered("S018");
    open(&mut p, 0, ID);
    book(&mut p, 100, UP, &[], &[(5000, 100)]);
    assert!(print(&mut p, 110, UP, TakerSide::Buy, 5000, 1).is_empty());
    assert!(p
        .apply(Event::Print(Print {
            token: UP,
            at_ms: 125,
            side: TakerSide::Buy,
            price_pips: 5000,
            size_micros: 1_000_000,
            wallet_tag: Some(WalletTag::Fvm),
        }))
        .is_empty());
    let out = book(&mut p, 2000, UP, &[], &[(6000, 100)]);
    assert!(out
        .iter()
        .any(|(_, r)| r.at_ms == 1125 && matches!(r.kind, RecordKind::Decision { .. })));
    assert!(fills(&out).is_empty());
    let out = book(&mut p, 2125, UP, &[], &[(5000, 100)]);
    assert_eq!(
        fills(&out).first().map(|f| f.shares_micros),
        Some(50_000_000)
    );
}

#[test]
fn winning_settlement_recovers_cash_and_rejects_duplicate_resolution() {
    let mut p = one("test", GateMode::Enforce, None);
    take_setup(&mut p, ID, 100);
    let mut recovered = account("test", B0, None);
    let out = book(&mut p, 1100, UP, &[], &[(5000, 10)]);
    for (_, r) in &out {
        recovered.recover(r).unwrap();
    }
    assert_eq!(recovered.positions(), state(&p).positions());
    for at_ms in [300_000, 300_001] {
        for (_, r) in p.apply(Event::WindowResolved {
            at_ms,
            window: ID,
            up_won: true,
        }) {
            recovered.recover(&r).unwrap();
        }
    }
    assert_eq!(state(&p).cash_micros(), B0 + 2_437_500);
    assert_eq!(recovered.cash_micros(), state(&p).cash_micros());
    assert_eq!(recovered.net_pnl_micros(), 2_437_500);
    assert_eq!(recovered.max_drawdown_ppm(), 0);
    assert_eq!(recovered.counters().wins, 1);
    assert!(recovered.card_missing());
}

#[test]
fn shadow_depth_clips_only_the_account_that_consumed_it() {
    use pm_strategy::{
        book::ShadowDepth,
        fill::{walk, TakeRules},
    };
    let book = Book::new(vec![], levels(&[(5000, 20)])).unwrap();
    let rule = TakeRules {
        token: UP,
        cap_pips: 5200,
        rate_ppm: 50_000,
        model_ppm: Some(625_000),
        gate: GateMode::Enforce,
    };
    let mut consumed = ShadowDepth::default();
    consumed.consume(5000, 6_000_000).unwrap();
    consumed.refresh(&book);
    assert_eq!(
        walk(&book, &consumed, rule, 20_000_000, B0)
            .unwrap()
            .shares(),
        Some(4_000_000)
    );
    assert_eq!(
        walk(&book, &ShadowDepth::default(), rule, 20_000_000, B0)
            .unwrap()
            .shares(),
        Some(10_000_000)
    );
    assert_eq!(
        walk(&book, &ShadowDepth::default(), rule, 20_000_000, 2_562_500)
            .unwrap()
            .shares(),
        Some(5_000_000)
    );
}
