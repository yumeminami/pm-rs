//! Job: Exercise latest-only delivery and freshness for independent streams.
//! Why: A delayed frame must never resurrect an older book or reference.
//! Guarantees: Fixed timestamps cover malformed books and a seeded model covers full-width fences.
//! Failure: Report the observed and expected results on disagreement.
//! Rejected: Wall-clock sleeps and timing-dependent feed races.
//! Design: DESIGN.md section 14.2

use pm_loop::{error::LoopError, latest::*};
use pm_types::{InstrumentId, Price, Qty};
use std::fmt::Debug;
use Freshness::{Aging, Fresh, Invalid, Stale};

type Test = Result<(), String>;
fn equal<T: PartialEq + Debug>(actual: T, expected: T) -> Test {
    if actual == expected {
        Ok(())
    } else {
        Err(format!("got {actual:?}, expected {expected:?}"))
    }
}
fn book(
    g: u64,
    version: u64,
    received_ns: u64,
    tradable: bool,
    bid: Option<u32>,
    ask: Option<u32>,
) -> Result<BookSnapshot, String> {
    let qty = Qty::new(1).map_err(|e| format!("{e:?}"))?;
    let level = |p| (Price::new(p), qty);
    Ok(BookSnapshot {
        instrument: InstrumentId::new([1; 32]).map_err(|e| format!("{e:?}"))?,
        generation: Generation(g),
        version,
        received: MonoNs(received_ns),
        tradable,
        venue_ms: None,
        top: BookTop {
            bid: bid.map(level),
            ask: ask.map(level),
        },
    })
}
fn reference(g: u64, version: u64, received: u64, price_micros: i64) -> ReferenceSnapshot {
    ReferenceSnapshot {
        generation: Generation(g),
        version,
        received: MonoNs(received),
        price_micros,
    }
}
fn policy() -> Result<FreshnessPolicy, String> {
    FreshnessPolicy::new(100, 1000).map_err(|e| format!("{e:?}"))
}
fn inc(value: u64) -> Result<u64, String> {
    value
        .checked_add(1)
        .ok_or_else(|| "counter overflow".into())
}

#[test]
fn consumer_pause_sees_only_latest() -> Test {
    let mut slot = Latest::<BookSnapshot>::new();
    let mut frame = book(1, 1, 0, true, Some(10), Some(11))?;
    equal(slot.publish(frame), Ok(1))?;
    equal(slot.read(), Ok(Some((1, frame))))?;
    for version in 2..=10_001 {
        frame.version = version;
        frame.received = MonoNs(
            frame
                .received
                .0
                .checked_add(200_000)
                .ok_or("timestamp overflow")?,
        );
        equal(slot.publish(frame), Ok(version))?;
    }
    let before = slot;
    equal(slot.read(), Ok(Some((10_001, frame))))?;
    equal(slot.read(), Ok(Some((10_001, frame))))?;
    equal(slot, before)?;
    equal(slot.hidden_since(1), 9999)?;
    equal(
        slot.stats(),
        LatestStats {
            overwritten: 10_000,
            rejected_old_generation: 0,
            rejected_old_version: 0,
        },
    )
}

#[test]
fn epoch_fencing_blocks_resurrection() -> Test {
    let mut books = Latest::<BookSnapshot>::new();
    let mut refs = Latest::<ReferenceSnapshot>::new();
    let mut revision = 0;
    let mut rejected = 0;
    for (g, v) in [(1, 1), (1, 2), (1, 3), (1, 4), (1, 5), (2, 1), (3, 1)] {
        revision = inc(revision)?;
        let good = book(g, v, 0, true, None, None)?;
        let spot = reference(g, v, 0, 1);
        equal(books.publish(good), Ok(revision))?;
        equal(refs.publish(spot), Ok(revision))?;
        if g == 1 {
            continue;
        }
        for version in [6, 1000] {
            let old = Generation(g.checked_sub(1).ok_or("generation underflow")?);
            equal(
                books.publish(BookSnapshot {
                    generation: old,
                    version,
                    ..good
                }),
                Err(LoopError::Stale),
            )?;
            equal(
                refs.publish(ReferenceSnapshot {
                    generation: old,
                    version,
                    ..spot
                }),
                Err(LoopError::Stale),
            )?;
            equal(books.read(), Ok(Some((revision, good))))?;
            equal(refs.read(), Ok(Some((revision, spot))))?;
            rejected = inc(rejected)?;
            equal(books.stats().rejected_old_generation, rejected)?;
            equal(refs.stats(), books.stats())?;
        }
    }
    Ok(())
}

#[test]
fn same_generation_version_rules() -> Test {
    let mut slot = Latest::<ReferenceSnapshot>::new();
    equal(slot.read(), Ok(None))?;
    let first = reference(0, 3, 0, 1);
    equal(slot.publish(first), Ok(1))?;
    for version in [3, 2] {
        equal(
            slot.publish(ReferenceSnapshot { version, ..first }),
            Err(LoopError::Stale),
        )?;
        equal(slot.read(), Ok(Some((1, first))))?;
    }
    equal(
        slot.publish(ReferenceSnapshot {
            version: 9,
            ..first
        }),
        Ok(2),
    )?;
    equal(slot.hidden_since(2), 0)?;
    equal(slot.hidden_since(u64::MAX), 0)?;
    equal(
        slot.stats(),
        LatestStats {
            overwritten: 1,
            rejected_old_version: 2,
            rejected_old_generation: 0,
        },
    )
}

#[test]
fn freshness_policy_validation() -> Test {
    for (f, s, reason) in [
        (0, 10, "fresh_ms must be positive"),
        (10, 10, "fresh_ms must be below stale_ms"),
        (11, 10, "fresh_ms must be below stale_ms"),
        (1, u64::MAX, "stale_ms too large"),
    ] {
        equal(FreshnessPolicy::new(f, s), Err(LoopError::Invalid(reason)))?;
    }
    for (f, s) in [(1, 2), (100, 1000)] {
        equal(
            FreshnessPolicy::new(f, s).map(|p| (p.fresh_ms(), p.stale_ms())),
            Ok((f, s)),
        )?;
    }
    Ok(())
}

// Each row contains receive time, sampled time, and the expected classification.
fn boundaries() -> [(u64, u64, Freshness); 8] {
    [
        (5000, 5000, Fresh),
        (5000, 100_004_999, Fresh),
        (5000, 100_005_000, Aging { age_ms: 100 }),
        (5000, 1_000_004_999, Aging { age_ms: 999 }),
        (5000, 1_000_005_000, Stale { age_ms: 1000 }),
        (5000, 9_000_005_000, Stale { age_ms: 9000 }),
        (5000, 4999, Invalid),
        (u64::MAX, 0, Invalid),
    ]
}
#[test]
fn book_freshness_boundaries() -> Test {
    for (received, now, expected) in boundaries() {
        let b = book(1, 1, received, true, Some(10), Some(11))?;
        equal(classify_book(&b, MonoNs(now), policy()?), Ok(expected))?;
    }
    Ok(())
}

#[test]
fn book_validity() -> Test {
    let p = policy()?;
    for (bid, ask, expected) in [
        (Some(2), Some(1), Invalid),
        (Some(2), Some(2), Invalid),
        (Some(2), None, Aging { age_ms: 100 }),
        (None, Some(2), Aging { age_ms: 100 }),
        (None, None, Invalid),
    ] {
        equal(
            classify_book(&book(1, 1, 0, true, bid, ask)?, MonoNs(100_000_000), p),
            Ok(expected),
        )?;
    }
    let mut slot = Latest::<BookSnapshot>::new();
    for g in [1, 2] {
        for (version, tradable, expected) in [(1, false, Invalid), (2, true, Fresh)] {
            let frame = book(g, version, 0, tradable, Some(1), Some(2))?;
            slot.publish(frame).map_err(|e| format!("{e:?}"))?;
            let (_, current) = slot
                .read()
                .map_err(|e| format!("{e:?}"))?
                .ok_or("empty slot")?;
            equal(classify_book(&current, MonoNs(1), p), Ok(expected))?;
        }
    }
    Ok(())
}

#[test]
fn reference_freshness() -> Test {
    for price in [0, -1] {
        equal(
            classify_reference(&reference(1, 1, 0, price), MonoNs(0), policy()?),
            Ok(Invalid),
        )?;
    }
    for (received, now, expected) in boundaries() {
        equal(
            classify_reference(&reference(1, 1, received, 1), MonoNs(now), policy()?),
            Ok(expected),
        )?;
    }
    Ok(())
}

#[test]
fn one_stale_token_does_not_hold_the_other() -> Test {
    let mut slow = Latest::<BookSnapshot>::new();
    let mut fast = Latest::<BookSnapshot>::new();
    let old = book(1, 1, 0, true, Some(1), None)?;
    let now = MonoNs(2_000_000_000);
    let new = BookSnapshot {
        instrument: InstrumentId::new([2; 32]).map_err(|e| format!("{e:?}"))?,
        received: now,
        ..old
    };
    equal(slow.publish(old), Ok(1))?;
    let before = slow;
    equal(fast.publish(new), Ok(1))?;
    equal(slow, before)?;
    let p = policy()?;
    for (slot, expected) in [(slow, Stale { age_ms: 2000 }), (fast, Fresh)] {
        let (_, frame) = slot
            .read()
            .map_err(|e| format!("{e:?}"))?
            .ok_or("empty slot")?;
        equal(classify_book(&frame, now, p), Ok(expected))?;
    }
    let before = fast;
    equal(slow.publish(BookSnapshot { version: 2, ..old }), Ok(2))?;
    equal(fast, before)
}

fn xorshift(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}
#[test]
fn differential_against_lexicographic_model() -> Test {
    let mut seed = 0xacf7_309e_79ab_7731;
    let mut slot = Latest::<BookSnapshot>::new();
    let mut fence = None;
    let mut accepted = 0;
    let mut old_generation = 0;
    let mut old_version = 0;
    for received in 0..20_000 {
        let mut draw = || match xorshift(&mut seed) & 15 {
            14 => u64::MAX.wrapping_sub(1),
            15 => u64::MAX,
            small => small,
        };
        let (g, v) = (draw(), draw());
        let frame = book(g, v, received, true, None, None)?;
        let result = slot.publish(frame);
        if Some((g, v)) > fence {
            accepted = inc(accepted)?;
            equal(result, Ok(accepted))?;
            fence = Some((g, v));
        } else {
            equal(result, Err(LoopError::Stale))?;
            if fence.is_some_and(|(previous, _)| g < previous) {
                old_generation = inc(old_generation)?;
            } else {
                old_version = inc(old_version)?;
            }
        }
        let (revision, stored) = slot
            .read()
            .map_err(|e| format!("{e:?}"))?
            .ok_or("empty slot")?;
        equal(revision, accepted)?;
        equal(Some((stored.generation.0, stored.version)), fence)?;
    }
    let stats = slot.stats();
    equal(
        stats.overwritten,
        accepted.checked_sub(1).ok_or("empty model")?,
    )?;
    equal(
        (stats.rejected_old_generation, stats.rejected_old_version),
        (old_generation, old_version),
    )?;
    equal(
        stats
            .rejected_old_generation
            .checked_add(stats.rejected_old_version),
        20_000_u64.checked_sub(accepted),
    )
}

#[test]
fn maximum_version_fences_same_generation() -> Test {
    let mut slot = Latest::<ReferenceSnapshot>::new();
    let last = reference(3, u64::MAX, 0, 1);
    equal(slot.publish(last), Ok(1))?;
    for version in [0, 1, u64::MAX.checked_sub(1).ok_or("underflow")?, u64::MAX] {
        equal(
            slot.publish(ReferenceSnapshot { version, ..last }),
            Err(LoopError::Stale),
        )?;
        equal(slot.read(), Ok(Some((1, last))))?;
    }
    Ok(())
}
#[test]
fn older_valid_frame_cannot_revive_over_newer_invalid() -> Test {
    let mut slot = Latest::<BookSnapshot>::new();
    let valid = book(1, 1, 0, true, Some(1), Some(2))?;
    let invalid = BookSnapshot {
        version: 3,
        tradable: false,
        ..valid
    };
    equal(slot.publish(valid), Ok(1))?;
    equal(slot.publish(invalid), Ok(2))?;
    equal(
        slot.publish(BookSnapshot {
            version: 2,
            ..valid
        }),
        Err(LoopError::Stale),
    )?;
    equal(slot.read(), Ok(Some((2, invalid))))?;
    equal(classify_book(&invalid, MonoNs(0), policy()?), Ok(Invalid))
}
#[test]
fn untradable_beats_stale_and_future() -> Test {
    for (tradable, b, a, now) in [
        (false, 1, 2, u64::MAX),
        (false, 1, 2, 0),
        (true, 3, 2, u64::MAX),
    ] {
        equal(
            classify_book(
                &book(1, 1, 1, tradable, Some(b), Some(a))?,
                MonoNs(now),
                policy()?,
            ),
            Ok(Invalid),
        )?;
    }
    Ok(())
}
#[test]
fn empty_book_is_invalid() -> Test {
    for (bid, ask, expected) in [
        (None, None, Invalid),
        (Some(1), None, Fresh),
        (None, Some(1), Fresh),
    ] {
        equal(
            classify_book(&book(1, 1, 0, true, bid, ask)?, MonoNs(0), policy()?),
            Ok(expected),
        )?;
    }
    Ok(())
}
#[test]
fn out_of_range_prices_are_invalid() -> Test {
    for p in [0, 10000, u32::MAX] {
        for (b, a) in [(Some(p), None), (None, Some(p))] {
            equal(
                classify_book(&book(1, 1, 0, true, b, a)?, MonoNs(0), policy()?),
                Ok(Invalid),
            )?;
        }
    }
    Ok(())
}
