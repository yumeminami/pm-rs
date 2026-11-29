//! Re-execute writer and checker in isolated processes. Kill writers and recovering openers at controlled boundaries.
#![allow(
    clippy::unwrap_used,
    clippy::disallowed_macros,
    clippy::disallowed_methods
)]
use pm_journal::{self, LiveBound, Writer};
use std::{
    env, fs,
    io::{self, BufRead, BufReader, Write},
    os::unix::process::ExitStatusExt,
    path::PathBuf,
    process::Stdio,
    sync::Mutex,
    thread,
    time::Duration,
};
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/reopen.rs"]
mod reopen_helpers;
use reopen_helpers::SEG;
static SERIAL: Mutex<()> = Mutex::new(());
const DIR: &str = "PM_JOURNAL_KILL_DIR";
fn run_id() -> u32 {
    env::var("PM_JOURNAL_KILL_RUN").unwrap().parse().unwrap()
}

#[test]
fn child_writer() {
    let _guard = SERIAL.lock().unwrap();
    let Some(path) = env::var_os(DIR).map(PathBuf::from) else {
        return;
    };
    let size = env::var("PM_JOURNAL_KILL_SIZE").unwrap().parse().unwrap();
    let per: usize = env::var("PM_JOURNAL_KILL_PER").unwrap().parse().unwrap();
    let bound = if path.join(SEG).exists() {
        LiveBound::KnownOnDisk
    } else {
        LiveBound::Fresh
    };
    let (mut writer, _) = Writer::open_live(&path, run_id(), bound).unwrap();
    let payload = vec![7; size];
    loop {
        for _ in 0..per {
            writer.append(6, 0, 0, &payload).unwrap();
        }
        let committed = writer.commit().unwrap().unwrap();
        println!("ACK {}", committed.last_seq());
        io::stdout().flush().unwrap();
    }
}

#[test]
fn child_check() {
    let _guard = SERIAL.lock().unwrap();
    let Some(path) = env::var_os(DIR).map(PathBuf::from) else {
        return;
    };
    let (writer, report) = match Writer::open_live(&path, run_id(), LiveBound::KnownOnDisk) {
        Ok(open) => open,
        Err(err) => {
            println!("CHECK err {err:?}");
            return;
        }
    };
    let bytes = fs::read(path.join(SEG)).unwrap();
    let (mut end, mut walked) = (0, 0u64);
    let mut bad = Vec::new();
    while end < bytes.len() {
        match pm_codec::decode_at(&bytes, end) {
            Ok(frame) if Some(frame.header.seq) == walked.checked_add(1) => {
                walked = frame.header.seq;
                end = end.checked_add(frame.total_len()).unwrap();
            }
            _ => {
                bad.push(end);
                break;
            }
        }
    }
    // RecordedSync deliberately has no public offset accessor.
    let point = format!("{:?}", writer.synced_point().unwrap());
    let offset: u64 = point
        .strip_prefix("RecordedSync { segment: 0, offset: ")
        .unwrap()
        .strip_suffix(" }")
        .unwrap()
        .parse()
        .unwrap();
    println!(
        "CHECK ok {} {walked} {} {offset} {end} {bad:?} dropped_torn={}",
        report.last_seq.unwrap(),
        bytes.len(),
        report.dropped_torn.is_some()
    );
}

#[allow(
    clippy::disallowed_types,
    reason = "Re-execute this integration test in a separate process"
)]
fn child(name: &str, dir: &common::Dir) -> std::process::Command {
    let mut cmd = std::process::Command::new(env::current_exe().unwrap());
    // The serial pretty harness prefixes the first protocol line with the test
    // name. Terse output preserves whole ACK/CHECK lines even under one CPU.
    cmd.args([
        "--exact",
        name,
        "--nocapture",
        "--test-threads=1",
        "--format=terse",
    ])
    .env(DIR, &dir.0)
    .env("PM_JOURNAL_KILL_RUN", "7");
    cmd
}

#[expect(
    clippy::arithmetic_side_effects,
    reason = "Counters are bounded by 500 rounds and delay windows are 30–80 ms"
)]
fn matrix(rounds: [usize; 3]) {
    let _guard = SERIAL.lock().unwrap();
    let mut seed = u64::from(std::process::id());
    for ((size, per, window), count) in [(64, 10, 30), (4000, 50, 40), (300000, 10, 80)]
        .into_iter()
        .zip(rounds)
    {
        let (mut ok, mut refused, mut violations, mut skipped) = (0, 0, 0, 0);
        let mut dropped = 0;
        for round in 0..count {
            let d = common::dir(&format!("kill-{size}-{round}"));
            let mut writer = child("child_writer", &d)
                .env("PM_JOURNAL_KILL_SIZE", size.to_string())
                .env("PM_JOURNAL_KILL_PER", per.to_string())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut lines = BufReader::new(writer.stdout.take().unwrap()).lines();
            let ack = |line: String| {
                line.strip_prefix("ACK ")
                    .map(|seq| seq.parse::<u64>().unwrap())
            };
            // Exercise at least one observed durable ACK per size even on slow debug builds.
            let first = if round == 0 {
                Some(lines.by_ref().find_map(|line| ack(line.unwrap())).unwrap())
            } else {
                None
            };
            let reader = thread::spawn(move || {
                lines
                    .filter_map(|line| ack(line.unwrap()))
                    .chain(first)
                    .max()
            });
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            thread::sleep(Duration::from_micros((seed >> 16) % (window * 1000)));
            writer.kill().unwrap();
            assert_eq!(writer.wait().unwrap().signal(), Some(9));
            let max_ack = reader.join().unwrap().unwrap_or(0);
            if !d.0.join(SEG).exists() {
                assert_eq!(max_ack, 0);
                skipped += 1;
                continue;
            }
            let check = child("child_check", &d).output().unwrap();
            assert!(check.status.success(), "{check:?}");
            let stdout = String::from_utf8(check.stdout).unwrap();
            let result = stdout.lines().find_map(|s| s.strip_prefix("CHECK "));
            assert!(
                result.is_some(),
                "child checker omitted CHECK line: {stdout:?}"
            );
            let result = result.unwrap();
            let fields: Vec<_> = result.split_whitespace().collect();
            match fields.as_slice() {
                ["ok", last, walked, len, offset, end, "[]", drop_flag @ ("dropped_torn=true" | "dropped_torn=false")]
                    if last == walked
                        && len == offset
                        && len == end
                        && last.parse::<u64>().unwrap() >= max_ack =>
                {
                    dropped += usize::from(*drop_flag == "dropped_torn=true");
                    ok += 1
                }
                ["err", ..] => {
                    refused += 1;
                    eprintln!("{result}");
                }
                _ => {
                    violations += 1;
                    eprintln!("{result}, max_ack={max_ack}");
                }
            }
        }
        println!("RESULT size={size} per={per} kills={count} ok={ok} refused={refused} violations={violations} skipped={skipped} dropped={dropped}");
        assert!(ok > 0);
        assert_eq!((refused, violations), (0, 0));
    }
}

#[test]
fn kill_smoke() {
    matrix([5, 5, 5]);
}
/// Full evidence run: 500 small, 300 medium, and 300 large commits interrupted.
#[test]
#[ignore]
fn kill_full_matrix() {
    matrix([500, 300, 300]);
}

// SIGKILL exercises durable step boundaries. It cannot simulate a power loss
// or detect an omitted file or directory fsync (a04/a05).
fn crash_and_recover(step: &str) {
    let (d, w) = common::fresh(&format!("crash-auto-{step}"));
    drop(w);
    let path = d.0.join(SEG);
    let kept = fs::read(&path).unwrap();
    reopen_helpers::tail(&d, b"PMJ");
    let before = fs::read(&path).unwrap();
    let killed = child("child_check", &d)
        .env("PM_JOURNAL_TEST_CRASH_AFTER", step)
        .output()
        .unwrap();
    assert_eq!(killed.status.signal(), Some(9));
    let backup =
        d.0.join("backup")
            .join(format!("{SEG}.cut-{}.1", kept.len()));
    assert_eq!(fs::read(&backup).unwrap(), before);
    assert_eq!(
        backup.with_added_extension("note").exists(),
        step != "backup"
    );
    assert_eq!(
        fs::read(&path).unwrap(),
        if step == "truncate" { &kept } else { &before }.as_slice()
    );
    assert_eq!(
        pm_journal::query_placement_hold(&d.0).unwrap().is_some(),
        step != "backup"
    );
    let recovered = child("child_check", &d)
        .env_remove("PM_JOURNAL_TEST_CRASH_AFTER")
        .output()
        .unwrap();
    assert!(recovered.status.success());
    assert!(String::from_utf8(recovered.stderr)
        .unwrap()
        .contains(&format!(
            "pm-journal: P1 auto-cut offset={} len=3 kind=Torn last_seq=1",
            kept.len()
        )));
    let (_, report) = Writer::open_live(&d.0, 7, LiveBound::KnownOnDisk).unwrap();
    assert_eq!(report.last_seq, Some(1));
    assert_eq!(
        report.placement_hold,
        pm_journal::query_placement_hold(&d.0).unwrap()
    );
    assert_eq!(report.cut.unwrap(), report.placement_hold.unwrap().cut);
    assert_eq!(fs::read(path).unwrap(), kept);
    assert_eq!(fs::read(&backup).unwrap(), before);
    assert!(backup.with_added_extension("note").is_file());
}

#[test]
fn crash_between_auto_cut_steps() {
    let _guard = SERIAL.lock().unwrap();
    for step in ["backup", "note"] {
        crash_and_recover(step);
    }
}

#[test]
fn placement_hold_survives_sigkill_after_truncate() {
    let _guard = SERIAL.lock().unwrap();
    crash_and_recover("truncate");
}

#[test]
fn second_tear_crash_keeps_original_hold() {
    let _guard = SERIAL.lock().unwrap();
    for step in ["backup", "note", "truncate"] {
        let (d, w) = common::fresh(&format!("second-tear-kill-{step}"));
        drop(w);
        let path = d.0.join(SEG);
        let prefix = fs::read(&path).unwrap();
        reopen_helpers::tail(&d, b"P");
        let first = fs::read(&path).unwrap();
        let hold = Writer::open_live(&d.0, 7, LiveBound::KnownOnDisk)
            .unwrap()
            .1
            .placement_hold
            .unwrap();
        reopen_helpers::tail(&d, b"PMJ");
        let second = fs::read(&path).unwrap();
        let killed = child("child_check", &d)
            .env("PM_JOURNAL_TEST_CRASH_AFTER", step)
            .output()
            .unwrap();
        assert_eq!(killed.status.signal(), Some(9));
        let extra = hold.cut.backup.with_added_extension("again-1");
        assert_eq!(fs::read(&extra).unwrap(), second);
        assert_eq!(
            extra.with_added_extension("extra").exists(),
            step != "backup"
        );
        assert_eq!(
            fs::read(&path).unwrap(),
            if step == "truncate" { &prefix } else { &second }.as_slice()
        );
        assert_eq!(
            pm_journal::query_placement_hold(&d.0).unwrap().as_ref(),
            Some(&hold)
        );
        let (_, report) = Writer::open_live(&d.0, 7, LiveBound::KnownOnDisk).unwrap();
        assert_eq!(report.placement_hold.as_ref(), Some(&hold));
        assert_eq!(fs::read(path).unwrap(), prefix);
        assert_eq!(fs::read(&hold.cut.backup).unwrap(), first);
        assert_eq!(fs::read(&extra).unwrap(), second);
        assert!(extra.with_added_extension("extra").is_file());
        assert!(!hold.cut.backup.with_added_extension("again-2").exists());
    }
}
