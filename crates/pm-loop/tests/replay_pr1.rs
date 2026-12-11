//! Job: Replay derived Ireland journal stages against integer reference ranks.
//! Why: Recorded durations can expose errors in stage aggregation.
//! Guarantees: Replay reads only the embedded redacted fixture.
//! Failure: Identify the mismatching series or malformed record.
//! Rejected: Inferring a missing reply duration.
//! Design: DESIGN.md section 14.7 and 14.12 PR-1

use pm_loop::{latency::*, latest::MonoNs};

const CSV: &str = include_str!("fixtures/wvm_live_1210_stages.csv");
const GOLDEN: &str = include_str!("fixtures/wvm_live_1210_stages.golden");

fn number(s: &str) -> Result<u64, String> {
    s.parse::<u64>().map_err(|e| format!("{s}: {e}"))
}
fn samples(csv: &str) -> Result<Vec<StageStamps>, String> {
    let mut lines = csv.lines();
    if lines.next() != Some("unit,order,t1_ns,t2_ns,t3_ns,t3c_ns,t4_ns,behind_backlog") {
        return Err("invalid CSV header".into());
    }
    lines
        .map(|line| {
            let fields: Vec<_> = line.split(',').collect();
            let [_, _, a, b, c, d, e, flag] = fields.as_slice() else {
                return Err("invalid CSV row".into());
            };
            Ok(StageStamps {
                t1_received: MonoNs(number(a)?),
                t2_computed: Some(MonoNs(number(b)?)),
                t3_signed: Some(MonoNs(number(c)?)),
                t3c_committed: Some(MonoNs(number(d)?)),
                t4_replied: Some(MonoNs(number(e)?)),
                behind_backlog: match *flag {
                    "1" => true,
                    "0" => false,
                    _ => return Err("invalid backlog flag".into()),
                },
            })
        })
        .collect()
}

#[test]
fn recorded_stage_table() -> Result<(), String> {
    let rows = samples(CSV)?;
    let mut lines = GOLDEN.lines();
    let header: Vec<_> = lines
        .next()
        .ok_or("missing counts")?
        .split_whitespace()
        .collect();
    let ["rows", n, "behind_backlog", b, "skipped", k, "duplicate_replies", d] = header.as_slice()
    else {
        return Err("invalid counts".into());
    };
    let skipped = number(k)?;
    let duplicate_replies = number(d)?;
    let r = stage_report(&rows).map_err(|e| format!("stage report: {e:?}"))?;
    if (
        r.samples,
        r.behind_backlog,
        r.rejected_missing,
        r.rejected_out_of_order,
        r.label,
    ) != (number(n)?, number(b)?, 0, 0, BOX_TO_VENUE_LABEL)
    {
        return Err(format!("stage report counts or label: {r:?}"));
    }
    println!(
        "rows {} behind_backlog {} skipped {skipped} duplicate_replies {duplicate_replies}",
        r.samples, r.behind_backlog
    );
    for (name, q) in [
        ("compute", r.compute),
        ("sign", r.sign),
        ("commit", r.commit),
        ("send", r.send),
        ("tick_to_ack", r.tick_to_ack),
        ("t3_minus_t1", r.t3_minus_t1),
        ("t4_minus_t3", r.t4_minus_t3),
    ] {
        let mut fields = lines
            .next()
            .ok_or_else(|| format!("missing {name}"))?
            .split_whitespace();
        let q = q.ok_or_else(|| format!("missing {name} quantiles"))?;
        let actual = [q.count, q.p50_ns, q.p95_ns, q.p99_ns, q.max_ns];
        if fields.next() != Some(name) {
            return Err(format!("expected {name}"));
        }
        let expected = fields
            .map(number)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("{name}: {e}"))?;
        println!(
            "{name} {} {} {} {} {}",
            q.count, q.p50_ns, q.p95_ns, q.p99_ns, q.max_ns
        );
        if actual.as_slice() != expected {
            return Err(format!("{name}: got {actual:?}, expected {expected:?}"));
        }
    }
    if lines.next().is_some() {
        return Err("unexpected golden series".into());
    }
    Ok(())
}

#[test]
fn recorded_replay_is_deterministic() -> Result<(), String> {
    let mut rows = samples(CSV)?;
    let first = stage_report(&rows);
    if first != stage_report(&rows) {
        return Err("repeated replay differs".into());
    }
    rows.reverse();
    if first != stage_report(&rows) {
        return Err("reversed replay differs".into());
    }
    Ok(())
}

#[test]
fn empty_csv_body() -> Result<(), String> {
    let rows = samples("unit,order,t1_ns,t2_ns,t3_ns,t3c_ns,t4_ns,behind_backlog\n")?;
    let r = stage_report(&rows).map_err(|e| format!("{e:?}"))?;
    if r.samples != 0
        || [
            r.compute,
            r.sign,
            r.commit,
            r.send,
            r.tick_to_ack,
            r.t3_minus_t1,
            r.t4_minus_t3,
        ] != [None; 7]
    {
        return Err(format!("unexpected empty report: {r:?}"));
    }
    Ok(())
}

#[test]
fn recorded_guard_verdict() -> Result<(), String> {
    let r = stage_report(&samples(CSV)?).map_err(|e| format!("{e:?}"))?;
    let policy = GuardPolicy::strict(52).map_err(|e| format!("{e:?}"))?;
    let verdict = guard_verdict(&r, &policy);
    let expected = GuardVerdict {
        tick_to_ack: GuardStatus::Fail,
        internal: GuardStatus::Fail,
        overall: GuardStatus::Fail,
        backlog_flagged: true,
    };
    if verdict != expected || r.behind_backlog != 9 {
        return Err(format!(
            "recorded verdict {verdict:?}, backlog {}",
            r.behind_backlog
        ));
    }
    Ok(())
}
