//! Job: Verify fair-value quotes, inventory skew and taker edge.
//! Why: A rounding error can cross the touch or spend the required edge.
//! Guarantees: Fixed vectors and seeded grid enumeration reproduce each decision.
//! Failure: Report mismatching inputs and prices.
//! Rejected: Using production tick rounding as the reference model.
//! Design: DESIGN.md section 14.3

use pm_loop::{error::LoopError, latest::*, pricing::*};
use pm_types::{InstrumentId, Price, Qty};
use std::fmt::Debug;
use Freshness::{Aging, Fresh, Invalid, Stale};
use QuoteMode::{Normal, Pulled, Widened};
type Test = Result<(), String>;
const FV: i64 = 500_000_000_000;
const SCALE: i64 = 1_000_000_000_000;
const PIP: i128 = 100_000_000;
fn err(e: impl Debug) -> String {
    format!("{e:?}")
}
fn equal<T: Debug + PartialEq>(actual: T, expected: T) -> Test {
    if actual == expected {
        Ok(())
    } else {
        Err(format!("got {actual:?}, expected {expected:?}"))
    }
}
fn qty(q: i64) -> Result<Qty, String> {
    Qty::new(q).map_err(err)
}
fn spec() -> Result<PricingSpec, String> {
    Ok(PricingSpec {
        tick: Price::new(100),
        quote_qty: qty(10_000_000)?,
        base_half_spread_pips: 150,
        skew_pips_per_unit: 20,
        skew_unit_micros: 10_000_000,
        max_skew_pips: 100,
        aging_widen_pips: 100,
        max_position_micros: 100_000_000,
        last_phase_secs: 60,
        quote_in_last_phase: false,
        pull_before_expiry_secs: 5,
    })
}
fn params(s: PricingSpec) -> Result<PricingParams, String> {
    PricingParams::new(s).map_err(err)
}
fn input(bid: Option<u32>, ask: Option<u32>) -> Result<PricingInput, String> {
    let size = qty(1)?;
    let level = |p| (Price::new(p), size);
    Ok(PricingInput {
        fair_value_ppt: FV,
        fair_value_at: MonoNs(5),
        seconds_remaining: 240,
        net_position_micros: 0,
        book: BookSnapshot {
            instrument: InstrumentId::new([1; 32]).map_err(err)?,
            generation: Generation(1),
            version: 1,
            received: MonoNs(0),
            tradable: true,
            venue_ms: None,
            top: BookTop {
                bid: bid.map(level),
                ask: ask.map(level),
            },
        },
    })
}
type Sides = (Option<u32>, Option<u32>);
fn sides(q: TargetQuote) -> Sides {
    (q.bid.map(|p| p.pips()), q.ask.map(|p| p.pips()))
}
fn check(
    i: &PricingInput,
    p: &PricingParams,
    f: Freshness,
    mode: QuoteMode,
    expected: Sides,
) -> Test {
    let q = target_quote(i, p, f).map_err(err)?;
    equal(
        (q.instrument, q.qty),
        (i.book.instrument, p.spec().quote_qty),
    )?;
    equal((q.mode, sides(q)), (mode, expected)).map_err(|e| format!("{i:?} {f:?}: {e}"))
}
fn shrink_vector() -> Result<i64, String> {
    let weight = 250_000_000_000_i128;
    let mid = 4900_i128
        .checked_add(5100)
        .and_then(|n| n.checked_mul(PIP))
        .and_then(|n| n.checked_div(2))
        .ok_or("mid")?;
    let model = i128::from(SCALE)
        .checked_sub(weight)
        .and_then(|w| w.checked_mul(620_000_000_000))
        .ok_or("model")?;
    let result = weight
        .checked_mul(mid)
        .and_then(|x| x.checked_add(model))
        .and_then(|x| x.checked_div(SCALE.into()))
        .ok_or("shrink")?;
    i64::try_from(result).map_err(err)
}
#[test]
fn golden_quote_vectors() -> Test {
    let p = params(spec()?)?;
    let shrink = shrink_vector()?;
    equal(shrink, 590_000_000_000)?;
    let both = (Some(4900), Some(5100));
    let aging = Aging { age_ms: 100 };
    let none = (None, None);
    let pair = |b, a| (Some(b), Some(a));
    #[rustfmt::skip]
    let vectors = [
        (FV, 240, 0, both, Fresh, Normal, pair(4800, 5200), 0),
        (shrink, 200, 0, both, Fresh, Normal, pair(5000, 6100), 0),
        (FV, 240, 30_000_000, both, Fresh, Normal, pair(4700, 5100), 60),
        (FV, 240, -30_000_000, both, Fresh, Normal, pair(4900, 5300), -60),
        (FV, 240, 90_000_000, both, Fresh, Normal, pair(4700, 5100), 100),
        (FV, 240, -90_000_000, both, Fresh, Normal, pair(4900, 5300), -100),
        (FV, 240, 0, both, aging, Widened, pair(4700, 5300), 0),
        (FV, 240, 0, both, Stale { age_ms: 1000 }, Pulled, none, 0),
        (FV, 240, 0, both, Invalid, Pulled, none, 0),
        (FV, 240, 0, (Some(4900), None), Fresh, Normal, pair(4800, 5200), 0),
        (FV, 240, 0, (None, Some(5100)), Fresh, Normal, pair(4800, 5200), 0),
        (800_000_000_000, 240, 0, both, Fresh, Normal, pair(5000, 8200), 0),
        (200_000_000_000, 240, 0, both, Fresh, Normal, pair(1800, 5000), 0),
        (0, 240, 0, both, Fresh, Normal, (None, Some(5000)), 0),
        (SCALE, 240, 0, both, Fresh, Normal, (Some(5000), None), 0),
        (FV, 61, 0, both, Fresh, Normal, pair(4800, 5200), 0),
        (FV, 60, 0, both, Fresh, Pulled, none, 0),
        (FV, 0, 0, both, Fresh, Pulled, none, 0),
        (FV, 240, 100_000_000, both, Fresh, Normal, (None, Some(5100)), 100),
        (FV, 240, -100_000_000, both, Fresh, Normal, (Some(4900), None), -100),
        (FV, 240, 0, pair(4955, 5045), Fresh, Normal, pair(4800, 5200), 0),
    ];
    for (fv, secs, net, book, f, m, expected, skew) in vectors {
        let i = PricingInput {
            fair_value_ppt: fv,
            seconds_remaining: secs,
            net_position_micros: net,
            ..input(book.0, book.1)?
        };
        equal(inventory_skew_pips(net, &p), Ok(skew))?;
        check(&i, &p, f, m, expected)?;
    }
    phase_cases(true)
}
fn phase_cases(approved: bool) -> Test {
    let p = params(PricingSpec {
        quote_in_last_phase: approved,
        ..spec()?
    })?;
    let mut i = input(Some(4900), Some(5100))?;
    for (secs, active) in [
        (0, false),
        (5, false),
        (6, approved),
        (60, approved),
        (61, true),
        (u32::MAX, true),
    ] {
        i.seconds_remaining = secs;
        let (mode, prices) = if active {
            (Normal, (Some(4800), Some(5200)))
        } else {
            (Pulled, (None, None))
        };
        check(&i, &p, Fresh, mode, prices)?;
    }
    Ok(())
}
#[test]
fn both_sides_dropped_is_pulled() -> Test {
    let p = params(spec()?)?;
    let i = PricingInput {
        fair_value_ppt: 0,
        net_position_micros: p
            .spec()
            .max_position_micros
            .checked_neg()
            .ok_or("position")?,
        ..input(Some(4900), None)?
    };
    for f in [Fresh, Aging { age_ms: 200 }] {
        check(&i, &p, f, Pulled, (None, None))?;
    }
    Ok(())
}
#[test]
fn crossed_or_locked_book_is_pulled() -> Test {
    let p = params(spec()?)?;
    let policy = FreshnessPolicy::new(100, 1000).map_err(err)?;
    for (bid, ask) in [(5100, 4900), (5000, 5000)] {
        let i = input(Some(bid), Some(ask))?;
        equal(classify_book(&i.book, i.book.received, policy), Ok(Invalid))?;
        for f in [Fresh, Aging { age_ms: 200 }, Stale { age_ms: 1000 }] {
            check(&i, &p, f, Pulled, (None, None))?;
        }
    }
    Ok(())
}
#[test]
fn time_segmentation_boundaries() -> Test {
    phase_cases(false)?;
    phase_cases(true)
}
fn sweep(start: i64, end: i64, step: i64) -> impl Iterator<Item = i64> {
    std::iter::successors(Some(start), move |n| n.checked_add(step)).take_while(move |&n| n <= end)
}
#[test]
fn skew_symmetry_monotonic_and_cap() -> Test {
    let p = params(spec()?)?;
    let mut previous = i32::MIN;
    for net in [i64::MIN]
        .into_iter()
        .chain(sweep(-120_000_000, 120_000_000, 100_000))
        .chain([i64::MAX])
    {
        let skew = inventory_skew_pips(net, &p).map_err(err)?;
        equal(skew >= previous && skew.unsigned_abs() <= 100, true)?;
        if let Some(opposite) = net.checked_neg() {
            equal(
                inventory_skew_pips(opposite, &p),
                Ok(skew.checked_neg().ok_or("sign")?),
            )?;
        }
        previous = skew;
    }
    for (net, want) in [
        (0, 0),
        (5_000_000, 10),
        (-5_000_000, -10),
        (30_000_000, 60),
        (-30_000_000, -60),
        (90_000_000, 100),
        (-90_000_000, -100),
        (i64::MIN, -100),
        (i64::MAX, 100),
    ] {
        equal(inventory_skew_pips(net, &p), Ok(want))?;
    }
    Ok(())
}
#[test]
fn quotes_move_down_with_long_inventory() -> Test {
    let p = params(spec()?)?;
    let mut i = input(Some(4900), Some(5100))?;
    let mut last = (None, None);
    for net in sweep(-50_000_000, 50_000_000, 100_000) {
        i.net_position_micros = net;
        let current = sides(target_quote(&i, &p, Fresh).map_err(err)?);
        for pair in [current.0.zip(last.0), current.1.zip(last.1)]
            .into_iter()
            .flatten()
        {
            equal(pair.0 <= pair.1, true)?;
        }
        last = current;
    }
    Ok(())
}
#[test]
fn post_only_never_crosses() -> Test {
    for tick in [1, 5, 100] {
        let p = params(PricingSpec {
            tick: Price::new(tick),
            ..spec()?
        })?;
        for (b, a) in [
            (Some(4900), Some(5100)),
            (None, Some(5045)),
            (Some(4955), None),
            (Some(4955), Some(5045)),
        ] {
            let mut i = input(b, a)?;
            for fv in sweep(0, SCALE, 7_654_321_001).chain([SCALE]) {
                i.fair_value_ppt = fv;
                let (bid, ask) = sides(target_quote(&i, &p, Fresh).map_err(err)?);
                for g in [bid, ask].into_iter().flatten() {
                    equal(
                        (1..=9999).contains(&g) && g.checked_rem(tick) == Some(0),
                        true,
                    )?;
                }
                let spread = 150_i128.checked_mul(PIP).ok_or("spread")?;
                if let Some(g) = bid {
                    equal(
                        a.is_none_or(|a| g < a)
                            && i128::from(g).checked_mul(PIP).ok_or("bid")?
                                <= i128::from(fv).checked_sub(spread).ok_or("floor")?,
                        true,
                    )?;
                }
                if let Some(g) = ask {
                    equal(
                        b.is_none_or(|b| g > b)
                            && i128::from(g).checked_mul(PIP).ok_or("ask")?
                                >= i128::from(fv).checked_add(spread).ok_or("ceil")?,
                        true,
                    )?;
                }
                equal(bid.zip(ask).is_none_or(|(b, a)| b < a), true)?;
            }
        }
    }
    Ok(())
}
#[test]
fn params_validation() -> Test {
    let s = spec()?;
    equal(params(s)?.spec(), s)?;
    equal(Qty::new(0).is_err(), true)?;
    for invalid in [
        PricingSpec {
            tick: Price::new(0),
            ..s
        },
        PricingSpec {
            tick: Price::new(10000),
            ..s
        },
        PricingSpec {
            quote_qty: qty(123)?,
            ..s
        },
        PricingSpec {
            base_half_spread_pips: 0,
            ..s
        },
        PricingSpec {
            base_half_spread_pips: 9900,
            ..s
        },
        PricingSpec {
            base_half_spread_pips: u32::MAX,
            ..s
        },
        PricingSpec {
            skew_unit_micros: 0,
            ..s
        },
        PricingSpec {
            skew_unit_micros: -1,
            ..s
        },
        PricingSpec {
            max_skew_pips: 10000,
            ..s
        },
        PricingSpec {
            max_position_micros: 0,
            ..s
        },
        PricingSpec {
            max_position_micros: -1,
            ..s
        },
        PricingSpec {
            pull_before_expiry_secs: 0,
            ..s
        },
        PricingSpec {
            pull_before_expiry_secs: 61,
            ..s
        },
    ] {
        equal(
            matches!(PricingParams::new(invalid), Err(LoopError::Invalid(_))),
            true,
        )?;
    }
    Ok(())
}
#[test]
fn extreme_inputs() -> Test {
    let p = params(PricingSpec {
        skew_pips_per_unit: u32::MAX,
        skew_unit_micros: 1,
        ..spec()?
    })?;
    let mut i = input(None, None)?;
    for fv in [-1, 1_000_000_000_001] {
        i.fair_value_ppt = fv;
        equal(
            target_quote(&i, &p, Invalid),
            Err(LoopError::Invalid("fair value out of range")),
        )?;
    }
    i.fair_value_ppt = FV;
    check(&i, &p, Fresh, Pulled, (None, None))?;
    for invalid in [0, 10000, u32::MAX] {
        for (b, a) in [(Some(invalid), None), (None, Some(invalid))] {
            check(&input(b, a)?, &p, Fresh, Pulled, (None, None))?;
        }
    }
    i = input(Some(4900), Some(5100))?;
    i.book.tradable = false;
    check(&i, &p, Fresh, Pulled, (None, None))?;
    i.book.tradable = true;
    for (net, skew, prices) in [
        (i64::MIN, -100, (Some(4900), None)),
        (i64::MAX, 100, (None, Some(5100))),
        (1, 100, (Some(4700), Some(5100))),
    ] {
        i.net_position_micros = net;
        equal(inventory_skew_pips(net, &p), Ok(skew))?;
        check(&i, &p, Fresh, Normal, prices)?;
    }
    Ok(())
}
fn fee(q: u128, p: u128, rate: u128) -> Result<u128, String> {
    let complement = 10_000_u128.checked_sub(p).ok_or("price")?;
    let numerator = q
        .checked_mul(rate)
        .and_then(|x| x.checked_mul(p))
        .and_then(|x| x.checked_mul(complement))
        .ok_or("fee")?;
    Ok(numerator.div_ceil(100_000_000_000_000))
}
#[test]
fn taker_edge() -> Test {
    equal(fee(10_000_000, 5000, 50_000)?, 125_000)?;
    equal(fee(1_000_000, 9900, 50_000)?, 495)?;
    for (fv, p, q, rate, edge, want) in [
        (600_000_000_000, 5000, 10_000_000, 50_000, 0, true),
        (600_000_000_000, 5000, 10_000_000, 50_000, 10_000, true),
        (512_500_000_000, 5000, 10_000_000, 50_000, 0, false),
        (512_600_000_000, 5000, 10_000_000, 50_000, 0, true),
        (517_500_000_000, 5000, 10_000_000, 50_000, 10_000, false),
        (517_600_000_000, 5000, 10_000_000, 50_000, 10_000, true),
        (900_000_000_000, 9900, 1_000_000, 50_000, 0, false),
        (600_000_000_000, 5000, 10_000_000, 0, 0, true),
        (SCALE, 1, 1, 0, 0, false),
    ] {
        equal(
            taker_edge_ok(fv, Price::new(p), qty(q)?, rate, edge),
            Ok(want),
        )?;
    }
    for (fv, p, rate, edge) in [
        (FV, 0, 0, 0),
        (FV, 10000, 0, 0),
        (FV, 1, 1_000_001, 0),
        (FV, 1, 0, -1),
        (FV, 1, 0, 1_000_001),
        (-1, 1, 0, 0),
        (1_000_000_000_001, 1, 0, 0),
    ] {
        equal(
            matches!(
                taker_edge_ok(fv, Price::new(p), qty(1)?, rate, edge),
                Err(LoopError::Invalid(_))
            ),
            true,
        )?;
    }
    Ok(())
}
// Exhaust every legal price. The reference never divides a target price by the tick.
fn reference(i: &PricingInput, s: PricingSpec, f: Freshness) -> Result<(QuoteMode, Sides), String> {
    let bid = i.book.top.bid.map(|(p, _)| p.pips());
    let ask = i.book.top.ask.map(|(p, _)| p.pips());
    if !i.book.tradable
        || (bid.is_none() && ask.is_none())
        || [bid, ask]
            .into_iter()
            .flatten()
            .any(|p| !(1..=9999).contains(&p))
        || bid.zip(ask).is_some_and(|(b, a)| b >= a)
        || matches!(f, Stale { .. } | Invalid)
        || i.seconds_remaining <= s.pull_before_expiry_secs
        || (!s.quote_in_last_phase && i.seconds_remaining <= s.last_phase_secs)
    {
        return Ok((Pulled, (None, None)));
    }
    let net = i.net_position_micros;
    let magnitude = i128::from(net.unsigned_abs())
        .checked_mul(s.skew_pips_per_unit.into())
        .and_then(|n| n.checked_div(s.skew_unit_micros.into()))
        .ok_or("skew")?
        .min(s.max_skew_pips.into());
    let skew = magnitude
        .checked_mul(net.signum().into())
        .ok_or("signed skew")?;
    let (mode, widen) = if f == Fresh {
        (Normal, 0)
    } else {
        (Widened, s.aging_widen_pips)
    };
    let half = i128::from(s.base_half_spread_pips.checked_add(widen).ok_or("half")?);
    let target = |offset: i128| {
        offset
            .checked_sub(skew)
            .and_then(|n| n.checked_mul(PIP))
            .and_then(|n| n.checked_add(i.fair_value_ppt.into()))
            .ok_or("target")
    };
    let buy = target(half.checked_neg().ok_or("negative half")?)?;
    let sell = target(half)?;
    let mut bid = None;
    let mut ask = None;
    let tick = s.tick.pips();
    let allow_sell = net > s.max_position_micros.checked_neg().ok_or("position")?;
    for g in std::iter::successors(Some(tick), |g| g.checked_add(tick)).take_while(|&g| g <= 9999) {
        let ppt = i128::from(g).checked_mul(PIP).ok_or("grid")?;
        if net < s.max_position_micros
            && ppt <= buy
            && i.book.top.ask.is_none_or(|(a, _)| g < a.pips())
        {
            bid = Some(g);
        }
        if allow_sell
            && ask.is_none()
            && ppt >= sell
            && i.book.top.bid.is_none_or(|(b, _)| g > b.pips())
        {
            ask = Some(g);
        }
    }
    Ok((
        if bid.is_none() && ask.is_none() {
            Pulled
        } else {
            mode
        },
        (bid, ask),
    ))
}
#[test]
fn differential_against_brute_force_reference() -> Test {
    let mut seed = 0xacf7_309e_79ab_7731_u64;
    let mut draw = |bound: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed.checked_rem(bound).ok_or("bound")
    };
    let mut counts = [0_u16; 7];
    for _ in 0..8000 {
        let tick = match draw(3)? {
            0 => 1,
            1 => 5,
            _ => 100,
        };
        let s = PricingSpec {
            tick: Price::new(tick),
            quote_in_last_phase: draw(2)? == 1,
            ..spec()?
        };
        let b = u32::try_from(draw(9998)?)
            .map_err(err)?
            .checked_add(1)
            .ok_or("bid")?;
        let room = 9999_u32.checked_sub(b).ok_or("range")?;
        let gap = u32::try_from(draw(room.into())?).map_err(err)?;
        let a = b
            .checked_add(1)
            .and_then(|n| n.checked_add(gap))
            .ok_or("ask")?;
        let bad = match draw(3)? {
            0 => 0,
            1 => 10000,
            _ => u32::MAX,
        };
        let book = match draw(12)? {
            0 => (Some(b), None),
            1 => (None, Some(a)),
            2 => (None, None),
            3 => (Some(a), Some(b)),
            4 => (Some(b), Some(b)),
            5 => (Some(bad), None),
            6 => (None, Some(bad)),
            _ => (Some(b), Some(a)),
        };
        let mut i = PricingInput {
            fair_value_ppt: i64::try_from(draw(1_000_000_000_001)?).map_err(err)?,
            net_position_micros: i64::try_from(draw(250_000_001)?)
                .map_err(err)?
                .checked_sub(125_000_000)
                .ok_or("net")?,
            seconds_remaining: u32::try_from(draw(301)?).map_err(err)?,
            ..input(book.0, book.1)?
        };
        i.book.tradable = draw(8)? != 0;
        let f = match draw(6)? {
            0 => Stale { age_ms: 1000 },
            1 => Invalid,
            2 | 3 => Aging { age_ms: 200 },
            _ => Fresh,
        };
        let pair = book.0.zip(book.1);
        let defects = [
            pair.is_some_and(|(b, a)| b > a),
            pair.is_some_and(|(b, a)| b == a),
            book == (None, None),
            [book.0, book.1]
                .into_iter()
                .flatten()
                .any(|p| !(1..=9999).contains(&p)),
            matches!(f, Stale { .. }),
            f == Invalid,
            !i.book.tradable,
        ];
        for (count, hit) in counts.iter_mut().zip(defects) {
            *count = count.checked_add(u16::from(hit)).ok_or("count")?;
        }
        let (mode, prices) = reference(&i, s, f)?;
        check(&i, &params(s)?, f, mode, prices)
            .map_err(|e| format!("input={i:?} spec={s:?} freshness={f:?}: {e}"))?;
    }
    for (name, count) in [
        "crossed",
        "locked",
        "empty",
        "out-of-range",
        "Stale",
        "Invalid",
        "untradable",
    ]
    .into_iter()
    .zip(counts)
    {
        if count == 0 {
            return Err(format!("no {name} cases"));
        }
    }
    Ok(())
}
