//! Independent record-contract, corruption, bounds and batching checks.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
use super::*;
use format::*;
use pm_journal::{LiveBound, SegmentedWriter};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
struct Dir(PathBuf);
impl Dir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "pm-recorder-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn config() -> Config {
    Config {
        version: 1,
        mode: Mode::BooksOnly,
        symbols: vec![pm_feeds::ReferenceSymbol::Btc],
        gamma_origin: "https://gamma-api.polymarket.com".into(),
        market_endpoint: "wss://ws-subscriptions-clob.polymarket.com/ws/market".into(),
        reference_endpoint: None,
        market_proxy: None,
        lifecycle_proxy: None,
        reference_proxy: None,
        duration_seconds: 30,
        max_bytes: 16 * 1024 * 1024,
    }
}
fn entries() -> Vec<Entry> {
    vec![
        Entry {
            ordinal: 1,
            observed_ns: 1_000_000,
            observed_mono_ns: 10,
            record: Record::Start {
                version: 1,
                sources: config().public(config().bindings().unwrap().0, None),
            },
        },
        Entry {
            ordinal: 2,
            observed_ns: 2_000_000,
            observed_mono_ns: 20,
            record: Record::End {
                reason: EndReason::TimeLimit,
                discarded_deliveries: 0,
            },
        },
    ]
}
fn write(path: &Path, rows: &[Entry]) {
    let (mut log, _) = SegmentedWriter::open(path, RUN_ID, LiveBound::Fresh).unwrap();
    let last = rows.last().unwrap();
    log.commit(
        KIND,
        last.observed_ns,
        last.observed_mono_ns,
        &serde_json::to_vec(&serde_json::json!({"recorder_version":1,"records":rows})).unwrap(),
    )
    .unwrap();
}
#[test]
fn mode_limits_and_rollover_boundaries_are_explicit() {
    let mut c = config();
    c.validate().unwrap();
    assert_eq!(windows(600).unwrap(), [600]);
    assert_eq!(windows(839).unwrap(), [600]);
    assert_eq!(windows(840).unwrap(), [600, 900]);
    assert!(keep_window(600, 904));
    assert!(!keep_window(600, 905));
    assert!(!keep_window(900, 599));
    assert!(windows(u64::MAX).is_err());
    c.mode = Mode::Chainlink;
    assert!(c.validate().is_err());
    c.reference_endpoint = Some("wss://ws-live-v2.polymarket.com/ws".into());
    c.validate().unwrap();
    c.duration_seconds = 86_401;
    assert!(c.validate().is_err());
    c.duration_seconds = 10;
    c.max_bytes = 1;
    assert!(c.validate().is_err());
}
#[test]
fn completion_does_not_claim_coverage_and_export_is_deterministic() {
    let dir = Dir::new();
    write(&dir.0, &entries());
    let mut exported = Vec::new();
    let report = verify::inspect(&dir.0, Some(&mut exported)).unwrap();
    assert!(report.complete);
    assert!(!report.strategy_qualified && !report.fill_calibrated);
    assert_eq!(report.markets, 0);
    assert_eq!(report.records, 2);
    assert_eq!(report, verify::inspect(&dir.0, None).unwrap());
    assert_eq!(
        exported
            .split(|b| *b == b'\n')
            .filter(|line| !line.is_empty())
            .count(),
        2
    );
}
#[test]
fn semantic_damage_is_not_hidden_by_valid_frame_checksums() {
    for mode in [
        "ordinal",
        "mono",
        "duplicate-start",
        "after-end",
        "unbound-book",
        "unknown-reference",
        "version",
    ] {
        let dir = Dir::new();
        let mut rows = entries();
        match mode {
            "ordinal" => rows[1].ordinal = 3,
            "mono" => rows[1].observed_mono_ns = 9,
            "duplicate-start" => rows[1].record = rows[0].record.clone(),
            "after-end" => {
                let mut extra = rows[1].clone();
                extra.ordinal = 3;
                rows.push(extra);
            }
            "unbound-book" => {
                rows[1].record = Record::Book {
                    slug: "btc-updown-5m-600".into(),
                    outcome: 0,
                    received_mono_ns: 1,
                    event: pm_feeds::StreamEvent::Connected { generation: 1 },
                }
            }
            "unknown-reference" => {
                rows[1].record = Record::Reference {
                    generation: 1,
                    sequence: 1,
                    received_ns: 1,
                    received_mono_ns: 1,
                    fact: pm_feeds::ReferenceFact::Authenticated,
                }
            }
            _ => {
                if let Record::Start { version, .. } = &mut rows[0].record {
                    *version = 2;
                }
            }
        }
        write(&dir.0, &rows);
        assert!(verify::inspect(&dir.0, None).is_err(), "{mode}");
    }
}
#[test]
fn missing_footer_remains_incomplete_and_torn_files_are_never_repaired() {
    let dir = Dir::new();
    write(&dir.0, &entries()[..1]);
    assert!(!verify::inspect(&dir.0, None).unwrap().complete);
    let segment = dir.0.join("seg-00000000000000000001.pmj");
    let mut bytes = fs::read(&segment).unwrap();
    bytes.push(b'X');
    fs::write(&segment, &bytes).unwrap();
    assert!(verify::inspect(&dir.0, None).is_err());
    assert_eq!(fs::read(segment).unwrap(), bytes);
    assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 2);
}
#[cfg(feature = "capture")]
#[test]
fn batching_keeps_order_across_count_flushes_and_explicit_close() {
    let dir = Dir::new();
    let mut log = log::Log::open(&dir.0, config().max_bytes, std::time::Instant::now()).unwrap();
    log.push(entries()[0].record.clone()).unwrap();
    for _ in 0..260 {
        log.push(Record::Discovery {
            received_ns: 1,
            received_mono_ns: 0,
            reply: pm_feeds::LifecycleReply {
                request: pm_feeds::LifecycleRequest::Discover {
                    slug: "btc-updown-5m-600".into(),
                },
                status: 404,
                body: String::new(),
                fault: None,
            },
        })
        .unwrap();
    }
    log.push(entries()[1].record.clone()).unwrap();
    log.flush().unwrap();
    drop(log);
    let report = verify::inspect(&dir.0, None).unwrap();
    assert_eq!(report.records, 262);
    assert_eq!(report.discovery_failures, 260);
    assert!(report.complete);
}
