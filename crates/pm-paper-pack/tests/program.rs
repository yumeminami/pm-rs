//! Exercise the public runner and registry against local recordings. Tests
//! inject resource readings and isolate state. Rejected: live test feeds.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use pm_paper_pack::{
    config::Config,
    guard::Probes,
    registry::{self, Registry},
    replay,
    runner::Exit,
};
use serde_json::{json, Value};
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
const CONFIG: &str = include_str!("fixtures/config.json");
const EVENTS: &str = include_str!("fixtures/events.jsonl");

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let path = std::env::temp_dir().join(format!(
                "pm-pack-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => panic!("{error}"),
            }
        }
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
fn cards_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/paper/cards")
}
fn config(temp: &Temp) -> Config {
    let mut c = Config::parse(CONFIG.as_bytes()).unwrap();
    c.cards_dir = temp.0.join("registered");
    c.registry_path = temp.0.join("registry.jsonl");
    c
}
fn registered(temp: &Temp) -> Config {
    let c = config(temp);
    let refused =
        registry::register(&c, &cards_dir(), &c.registry_path, SHA, &c.cards_dir, 0).unwrap();
    assert!(refused.is_empty());
    c
}
fn disk_ok(_: &Path) -> io::Result<u64> {
    Ok(u64::MAX)
}
fn disk_low(_: &Path) -> io::Result<u64> {
    Ok(0)
}
fn rss_ok() -> io::Result<u64> {
    Ok(4096)
}
fn run(
    config: &Config,
    root: &Path,
    input: &str,
    disk: fn(&Path) -> io::Result<u64>,
) -> io::Result<Exit> {
    let file = root.with_extension("jsonl");
    fs::write(&file, input)?;
    replay::run(
        config,
        "abc",
        &file,
        root,
        Probes { disk, rss: rss_ok },
        SHA,
    )
}
fn segments(root: &Path, stream: &str) -> Vec<PathBuf> {
    let mut files: Vec<_> = fs::read_dir(root.join(stream))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    files.sort();
    files
}
fn rows(path: &Path) -> Vec<Value> {
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}
fn summary(root: &Path) -> Value {
    serde_json::from_slice(&fs::read(root.join("summary.json")).unwrap()).unwrap()
}
fn strategy<'a>(report: &'a Value, id: &str) -> &'a Value {
    report["strategies"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == id)
        .unwrap()
}

#[test]
fn rotates_by_size() {
    let temp = Temp::new();
    let mut c = registered(&temp);
    c.budgets.segment_bytes = 600;
    let root = temp.0.join("state");
    let input: String = (1..8)
        .map(|s| format!("{{\"kind\":\"Tick\",\"at_ms\":{s}000}}\n"))
        .collect();
    assert_eq!(run(&c, &root, &input, disk_ok).unwrap(), Exit::Clean);
    let paths = segments(&root, "heartbeat");
    assert!(paths.len() > 1);
    for pair in paths.windows(2) {
        assert!(fs::metadata(&pair[0]).unwrap().len() <= 600);
        assert_eq!(
            rows(&pair[1])[0]["prev_file_sha256"],
            registry::hex(&registry::hash(&fs::read(&pair[0]).unwrap()))
        );
    }
}

#[test]
fn rotates_by_utc_hour_and_day() {
    let temp = Temp::new();
    let c = registered(&temp);
    let root = temp.0.join("state");
    let input = [82_799_000, 82_800_000, 86_399_000, 86_400_000]
        .into_iter()
        .map(|ms| format!("{{\"kind\":\"Tick\",\"at_ms\":{ms}}}\n"))
        .collect::<String>();
    assert_eq!(run(&c, &root, &input, disk_ok).unwrap(), Exit::Clean);
    let paths = segments(&root, "heartbeat");
    assert_eq!(paths.len(), 3);
    assert_eq!(rows(&paths[0])[0]["utc_hour"], 22);
    assert_eq!(rows(&paths[1])[0]["utc_hour"], 23);
    assert_eq!(rows(&paths[2])[0]["utc_hour"], 24);
    assert_eq!(
        summary(&root)["process"]["at"],
        "1970-01-02T08:00:00.000+08:00"
    );
}

fn stream_bytes(root: &Path, stream: &str) -> u64 {
    segments(root, stream)
        .iter()
        .map(|path| fs::metadata(path).unwrap().len())
        .sum()
}

#[test]
fn account_cap_quarantines_only_the_exhausted_strategy() {
    let temp = Temp::new();
    let mut c = registered(&temp);
    c.budgets.account_journal_cap_bytes = 3000;
    let root = temp.0.join("state");
    assert_eq!(run(&c, &root, EVENTS, disk_ok).unwrap(), Exit::Clean);
    for id in ["S002", "S019", "S035"] {
        assert!(
            stream_bytes(&root, &format!("accounts/{id}")) <= c.budgets.account_journal_cap_bytes
        );
    }
    for input in [None, Some("")] {
        if let Some(input) = input {
            assert_eq!(run(&c, &root, input, disk_ok).unwrap(), Exit::Clean);
        }
        let report = summary(&root);
        assert_eq!(report["process"]["stop_reason"], "eof");
        assert_eq!(report["quarantined"].as_array().unwrap().len(), 1);
        assert_eq!(report["quarantined"][0]["id"], "S002");
        assert_eq!(report["quarantined"][0]["reason"], "journal_cap");
        assert_eq!(strategy(&report, "S035")["gate_rejects"], 1);
    }
}

#[test]
fn heartbeat_retention_leaves_account_journals_intact() {
    let temp = Temp::new();
    let mut c = registered(&temp);
    c.budgets.segment_bytes = 600;
    c.budgets.heartbeat_cap_bytes = 1000;
    let root = temp.0.join("state");
    let baseline = temp.0.join("baseline");
    let input: String = (1..8)
        .map(|s| format!("{{\"kind\":\"Tick\",\"at_ms\":{s}000}}\n"))
        .collect();
    assert_eq!(run(&c, &root, &input, disk_ok).unwrap(), Exit::Clean);
    let retained = segments(&root, "heartbeat");
    assert!(!root.join("heartbeat/seg-00000001.jsonl").exists());
    assert_eq!(
        rows(retained.last().unwrap()).last().unwrap()["at_ms"],
        7000
    );
    assert!(stream_bytes(&root, "heartbeat") <= c.budgets.heartbeat_cap_bytes);
    c.budgets.heartbeat_cap_bytes = u64::MAX;
    assert_eq!(run(&c, &baseline, &input, disk_ok).unwrap(), Exit::Clean);
    for id in ["S002", "S019", "S035"] {
        let key = format!("accounts/{id}");
        let contents = |dir| {
            segments(dir, &key)
                .iter()
                .map(|p| fs::read(p).unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(contents(&root), contents(&baseline));
    }
    assert_eq!(
        run(&c, &root, "{\"kind\":\"Tick\",\"at_ms\":8000}\n", disk_ok).unwrap(),
        Exit::Clean
    );
}

#[test]
fn recovery_matches_account_after_replay() {
    let temp = Temp::new();
    let c = registered(&temp);
    let root = temp.0.join("state");
    assert_eq!(run(&c, &root, EVENTS, disk_ok).unwrap(), Exit::Clean);
    let before = summary(&root);
    assert_eq!(before["harness_valid"], true);
    assert_eq!(strategy(&before, "S002")["trades"], 1);
    assert!(
        strategy(&before, "S002")["net_pnl_micros"]
            .as_i64()
            .unwrap()
            > 0
    );
    assert_eq!(strategy(&before, "S035")["gate_rejects"], 1);
    assert_eq!(run(&c, &root, "", disk_ok).unwrap(), Exit::Clean);
    let after = summary(&root);
    assert_eq!(after["harness_valid"], true);
    for id in ["S002", "S019", "S035"] {
        for key in [
            "cash_micros",
            "net_pnl_micros",
            "open_positions",
            "wins",
            "gate_rejects",
            "fees_micros",
            "max_drawdown_ppm",
            "trades",
            "risk_status",
            "failure_samples",
        ] {
            assert_eq!(
                strategy(&before, id)[key],
                strategy(&after, id)[key],
                "{id} {key}"
            );
        }
    }
}

#[test]
fn torn_tail_is_ignored_and_next_segment_links_original_bytes() {
    let temp = Temp::new();
    let c = registered(&temp);
    let root = temp.0.join("state");
    assert_eq!(
        run(&c, &root, "{\"kind\":\"Tick\",\"at_ms\":1000}\n", disk_ok).unwrap(),
        Exit::Clean
    );
    let initial = segments(&root, "accounts/S002");
    OpenOptions::new()
        .append(true)
        .open(&initial[0])
        .unwrap()
        .write_all(b"{\"seq\":")
        .unwrap();
    let torn = fs::read(&initial[0]).unwrap();
    assert_eq!(
        run(&c, &root, "{\"kind\":\"Tick\",\"at_ms\":2000}\n", disk_ok).unwrap(),
        Exit::Clean
    );
    let paths = segments(&root, "accounts/S002");
    assert_eq!(paths.len(), 2);
    assert_eq!(fs::read(&paths[0]).unwrap(), torn);
    assert_eq!(
        rows(&paths[1])[0]["prev_file_sha256"],
        registry::hex(&registry::hash(&torn))
    );
    assert_eq!(rows(&paths[1])[0]["prev_torn_tail"], true);
    assert_eq!(
        run(&c, &root, "{\"kind\":\"Tick\",\"at_ms\":3000}\n", disk_ok).unwrap(),
        Exit::Clean
    );
    assert!(summary(&root)["closed_segments"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v["torn_tail"] == true));
}

#[test]
fn complete_invalid_heartbeat_line_refuses_recovery() {
    let temp = Temp::new();
    let c = registered(&temp);
    let root = temp.0.join("state");
    let input = "{\"kind\":\"Tick\",\"at_ms\":1000}\n";
    assert_eq!(run(&c, &root, input, disk_ok).unwrap(), Exit::Clean);
    let paths = segments(&root, "heartbeat");
    OpenOptions::new()
        .append(true)
        .open(&paths[0])
        .unwrap()
        .write_all(b"{}\n")
        .unwrap();
    let error = run(&c, &root, "", disk_ok).unwrap_err();
    assert!(error
        .to_string()
        .contains(&format!("{}:3:", paths[0].display())));
}

#[test]
fn disk_floor_is_a_prewrite_stop_with_final_summary() {
    let temp = Temp::new();
    let c = registered(&temp);
    let root = temp.0.join("state");
    assert_eq!(run(&c, &root, EVENTS, disk_low).unwrap(), Exit::Stopped);
    assert_eq!(summary(&root)["process"]["stop_reason"], "disk_floor");
    assert!(fs::read_to_string(root.join("summary.md"))
        .unwrap()
        .contains("disk_floor"));
    assert!(!root.join("accounts").exists());
}

#[test]
fn three_failed_disk_probes_stop_with_disk_unknown() {
    fn unavailable(_: &Path) -> io::Result<u64> {
        Err(io::Error::other("injected disk probe failure"))
    }

    let temp = Temp::new();
    let mut c = registered(&temp);
    c.budgets.disk_check_ms = 1000;
    let input: String = (1..=4)
        .map(|s| format!("{{\"kind\":\"Tick\",\"at_ms\":{s}000}}\n"))
        .collect();
    let root = temp.0.join("state");
    assert_eq!(run(&c, &root, &input, unavailable).unwrap().code(), 3);
    assert_eq!(summary(&root)["process"]["stop_reason"], "disk_unknown");
    let last = rows(segments(&root, "heartbeat").last().unwrap());
    assert_eq!(last.last().unwrap()["at_ms"], 2000);
}

#[test]
fn zero_disk_floor_requires_replay_only_config() {
    let mut config: Value = serde_json::from_str(CONFIG).unwrap();
    config["budgets"]["min_free_bytes"] = json!(0);
    let parse = |config: &Value| Config::parse(&serde_json::to_vec(config).unwrap());
    assert!(parse(&config).is_err());
    config["replay_only"] = json!(true);
    let c = parse(&config).unwrap();
    #[cfg(feature = "live")]
    {
        let temp = Temp::new();
        let state = temp.0.join("state");
        assert!(pm_paper_pack::live::serve(&c, "abc", &state).is_err());
        assert!(!state.exists());
    }
    assert!(c.replay_only);
}

#[test]
fn replay_is_byte_deterministic_and_exercises_fill_and_rejection() {
    let temp = Temp::new();
    let c = registered(&temp);
    let a = temp.0.join("a");
    let b = temp.0.join("b");
    for root in [&a, &b] {
        assert_eq!(run(&c, root, EVENTS, disk_ok).unwrap(), Exit::Clean);
    }
    for key in [
        "accounts/S002",
        "accounts/S019",
        "accounts/S035",
        "heartbeat",
    ] {
        let left = segments(&a, key);
        let right = segments(&b, key);
        assert_eq!(left.len(), right.len());
        for (left, right) in left.iter().zip(right) {
            assert_eq!(fs::read(left).unwrap(), fs::read(right).unwrap());
        }
    }
    let contains = |key: &str, kind: &str| {
        segments(&a, key)
            .iter()
            .flat_map(|path| rows(path))
            .any(|v| v["kind"] == kind)
    };
    assert!(contains("accounts/S002", "Fill"));
    assert!(contains("accounts/S035", "GateReject"));
    assert!(strategy(&summary(&a), "S035")["ws_gaps"]
        .as_array()
        .unwrap()
        .iter()
        .any(|gap| gap["kind"] == "book_mismatch"));
    assert_eq!(
        fs::read(a.join("summary.json")).unwrap(),
        fs::read(b.join("summary.json")).unwrap()
    );
}

#[test]
fn rejects_unknown_field_and_unknown_strategy() {
    let mut config: Value = serde_json::from_str(CONFIG).unwrap();
    let field = concat!("private_", "key");
    config[field] = json!("fixture-field");
    assert!(Config::parse(&serde_json::to_vec(&config).unwrap())
        .err()
        .unwrap()
        .to_string()
        .contains(field));
    config.as_object_mut().unwrap().remove(field);
    config["strategies"][0]["id"] = json!("not-a-strategy");
    assert!(Config::parse(&serde_json::to_vec(&config).unwrap())
        .err()
        .unwrap()
        .to_string()
        .contains("unknown or duplicate strategy"));
}

#[test]
fn all_cards_validate_and_hash_canonically() {
    use std::{collections::BTreeMap, process::Command};
    let output =
        Command::new(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/card_hashes.sh"))
            .output()
            .unwrap();
    assert!(output.status.success());
    let hashes = String::from_utf8(output.stdout).unwrap();
    let hashes: BTreeMap<_, _> = hashes
        .lines()
        .map(|line| {
            let (digest, id) = line.split_once(' ').unwrap();
            (id, digest)
        })
        .collect();
    let paths = fs::read_dir(cards_dir()).unwrap();
    let mut ids = Vec::new();
    for path in paths {
        let bytes = fs::read(path.unwrap().path()).unwrap();
        let card: Value = serde_json::from_slice(&bytes).unwrap();
        let id = card["id"].as_str().unwrap();
        registry::validate_card(id, &card).unwrap();
        let mut incomplete = card.clone();
        incomplete.as_object_mut().unwrap().remove("max_feed_age_s");
        assert!(registry::validate_card(id, &incomplete).is_err());
        let mut unknown = card.clone();
        unknown["unexpected"] = json!(true);
        assert!(registry::validate_card(id, &unknown).is_err());
        assert_eq!(registry::card_hash(&card), hashes[id], "{id}");
        ids.push(id.to_owned());
    }
    ids.sort();
    assert_eq!(ids, pm_strategy::strategies::IDS);
}

#[test]
fn registry_refuses_mutated_card_unknown_build_and_pre_registration_orders() {
    let temp = Temp::new();
    let c = config(&temp);
    let late = 4_102_445_100_000;
    registry::register(&c, &cards_dir(), &c.registry_path, SHA, &c.cards_dir, late).unwrap();
    let registry = Registry::read(&c.registry_path).unwrap();
    let mut card = registry::read_card(&c.cards_dir, "S002").unwrap();
    assert!(registry.verify("S002", &card, SHA).is_some());
    assert!(registry.verify("S002", &card, "unknown").is_none());
    card["registered_by"] = json!("changed");
    assert!(registry.verify("S002", &card, SHA).is_none());
    let root = temp.0.join("state");
    assert_eq!(run(&c, &root, EVENTS, disk_ok).unwrap(), Exit::Clean);
    assert_eq!(strategy(&summary(&root), "S002")["trades"], 0);
    assert!(segments(&root, "accounts/S002")
        .iter()
        .flat_map(|path| rows(path))
        .any(|v| v["kind"] == "RegistryRefuse"));
    let content =
        fs::read_to_string(&c.registry_path)
            .unwrap()
            .replacen("\"seq\":1", "\"seq\":0", 1);
    fs::write(&c.registry_path, content).unwrap();
    assert!(Registry::read(&c.registry_path).is_err());
    let error = run(&c, &temp.0.join("corrupt-registry"), EVENTS, disk_ok).unwrap_err();
    assert!(error
        .to_string()
        .contains(c.registry_path.to_str().unwrap()));
}

#[test]
fn hourly_card_reverification_quarantines_only_the_changed_strategy() {
    use pm_paper_pack::runner::{self, Options};
    let temp = Temp::new();
    let mut c = registered(&temp);
    c.shadows.l500 = true;
    let root = temp.0.join("state");
    let changed = c.cards_dir.join("S002.card.json");
    let mut modified = false;
    let events = replay::Events::new(io::Cursor::new(EVENTS)).inspect(|event| {
        if !modified
            && event
                .as_ref()
                .is_ok_and(|event| event.at_ms() >= 4_102_444_800_000)
        {
            let mut card = registry::read_card(&c.cards_dir, "S002").unwrap();
            card["registered_by"] = json!("changed");
            fs::write(&changed, registry::canonical(&card)).unwrap();
            modified = true;
        }
    });
    assert_eq!(
        runner::run(
            &c,
            "abc",
            &root,
            events,
            Options {
                probes: Probes {
                    disk: disk_ok,
                    rss: rss_ok
                },
                runtime: SHA,
                mode: "replay",
            }
        )
        .unwrap(),
        Exit::Clean
    );
    let report = summary(&root);
    assert_quarantine(&root, "S002", "registry_mismatch", &changed, None);
    assert!(report["strategies"]
        .as_array()
        .unwrap()
        .iter()
        .all(|row| row["id"] != "S002"));
    assert_eq!(strategy(&report, "S035")["gate_rejects"], 1);
    assert_eq!(strategy(&report, "S035")["label"], "CONTROL");
}

#[test]
fn duplicate_registration_preserves_the_registry_and_bound_card() {
    let temp = Temp::new();
    let c = registered(&temp);
    let registry = fs::read(&c.registry_path).unwrap();
    let card_path = c.cards_dir.join("S002.card.json");
    let card = fs::read(&card_path).unwrap();
    let refused = registry::register(
        &c,
        &cards_dir(),
        &c.registry_path,
        "1".repeat(40).as_str(),
        &c.cards_dir,
        1,
    )
    .unwrap();
    assert_eq!(refused.len(), 3);
    assert!(refused
        .iter()
        .any(|message| message.starts_with("S002: already registered")));
    assert_eq!(fs::read(&c.registry_path).unwrap(), registry);
    assert_eq!(fs::read(card_path).unwrap(), card);
}

#[test]
fn registry_rejects_a_hash_linked_duplicate_id() {
    let temp = Temp::new();
    let mut c = config(&temp);
    c.strategies.truncate(1);
    registry::register(&c, &cards_dir(), &c.registry_path, SHA, &c.cards_dir, 0).unwrap();
    let registry = fs::read_to_string(&c.registry_path).unwrap();
    let first = registry.strip_suffix('\n').unwrap();
    let mut duplicate: Value = serde_json::from_str(first).unwrap();
    duplicate["seq"] = json!(2);
    duplicate["prev_line_sha256"] = json!(registry::hex(&registry::hash(first.as_bytes())));
    fs::write(&c.registry_path, format!("{first}\n{duplicate}\n")).unwrap();
    let Err(error) = Registry::read(&c.registry_path) else {
        panic!("duplicate ID was accepted");
    };
    assert!(error.to_string().contains("duplicate registry ID S002"));
}

#[test]
fn register_skips_disabled_ids() {
    let temp = Temp::new();
    let mut c = config(&temp);
    c.strategies[0].enabled = false;
    let refused =
        registry::register(&c, &cards_dir(), &c.registry_path, SHA, &c.cards_dir, 0).unwrap();
    assert_eq!(refused, ["S002: disabled by pack config"]);
    assert!(!c.cards_dir.join("S002.card.json").exists());
    let registry = fs::read_to_string(&c.registry_path).unwrap();
    assert!(!registry.contains("S002"));
    assert!(registry.contains("S019"));
    assert!(Registry::read(&c.registry_path).is_ok());
}

#[test]
fn replay_refuses_missing_card_params() {
    let temp = Temp::new();
    let c = registered(&temp);
    let mut card = registry::read_card(&c.cards_dir, "S019").unwrap();
    card.as_object_mut().unwrap().remove("params");
    fs::write(
        c.cards_dir.join("S019.card.json"),
        registry::canonical(&card),
    )
    .unwrap();
    let root = temp.0.join("state");
    assert_eq!(run(&c, &root, EVENTS, disk_ok).unwrap().code(), 0);
    assert_quarantine(
        &root,
        "S019",
        "card_invalid",
        &c.cards_dir.join("S019.card.json"),
        None,
    );
}

fn assert_quarantine(root: &Path, id: &str, reason: &str, path: &Path, line: Option<usize>) {
    let report = summary(root);
    let quarantined = report["quarantined"].as_array().unwrap();
    assert_eq!(quarantined.len(), 1);
    let row = &quarantined[0];
    assert_eq!(row["id"], id);
    assert_eq!(row["reason"], reason);
    assert_eq!(row["path"], json!(path));
    assert_eq!(row.get("line"), line.map(|line| json!(line)).as_ref());
    assert!(!row["detail"].as_str().unwrap().is_empty());
    assert!(report["strategies"]
        .as_array()
        .unwrap()
        .iter()
        .all(|row| row["id"] != id));
    let md = fs::read_to_string(root.join("summary.md")).unwrap();
    assert!(md.contains("## Quarantined strategies"));
    assert!(md.contains(&format!("**{id}**")));
    let location = line.map_or_else(
        || path.display().to_string(),
        |line| format!("{}:{line}", path.display()),
    );
    assert!(md.contains(&location));
    if id == "S035" {
        assert_eq!(report["harness_valid"], false);
        assert_eq!(report["harness_reasons"][id], json!(["quarantined"]));
    }
}

type AccountFiles = Vec<(String, Vec<u8>)>;

fn unaffected_accounts(root: &Path) -> Vec<(PathBuf, AccountFiles)> {
    segments(root, "accounts")
        .into_iter()
        .filter(|dir| {
            !dir.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("S035")
        })
        .map(|dir| {
            let relative = dir.strip_prefix(root).unwrap().to_owned();
            let files = segments(root, relative.to_str().unwrap())
                .into_iter()
                .map(|file| {
                    (
                        file.file_name().unwrap().to_str().unwrap().into(),
                        fs::read(&file).unwrap(),
                    )
                })
                .collect();
            (relative, files)
        })
        .collect()
}

fn compare_unaffected(clean: &Path, affected: &Path) {
    assert_eq!(unaffected_accounts(clean), unaffected_accounts(affected));
    assert_eq!(unaffected_summary(clean), unaffected_summary(affected));
    let normalized_heartbeats = |root: &Path| {
        segments(root, "heartbeat")
            .iter()
            .map(|path| {
                rows(path)
                    .into_iter()
                    .map(|mut row| {
                        row.as_object_mut().unwrap().remove("prev_file_sha256");
                        if let Some(coverage) = row["evidence"]["coverage"].as_object_mut() {
                            coverage.remove("S035");
                        }
                        row
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        normalized_heartbeats(clean),
        normalized_heartbeats(affected)
    );
}

fn unaffected_summary(root: &Path) -> Value {
    let mut report = summary(root);
    let fields = report.as_object_mut().unwrap();
    for key in ["quarantined", "harness_valid", "harness_reasons"] {
        fields.remove(key);
    }
    report["strategies"]
        .as_array_mut()
        .unwrap()
        .retain(|row| row["id"] != "S035");
    let segments = report["closed_segments"].as_array_mut().unwrap();
    segments.retain(|row| !row["file"].as_str().unwrap().starts_with("accounts/S035"));
    for row in segments {
        if row["file"].as_str().unwrap().starts_with("heartbeat/") {
            // The hash includes the quarantined control's coverage.
            row.as_object_mut().unwrap().remove("sha256");
        }
    }
    report
}

#[test]
fn missing_control_card_quarantines_only_s035() {
    let temp = Temp::new();
    let c = registered(&temp);
    let clean = temp.0.join("clean");
    let affected = temp.0.join("affected");
    assert_eq!(run(&c, &clean, EVENTS, disk_ok).unwrap().code(), 0);
    let path = c.cards_dir.join("S035.card.json");
    fs::remove_file(&path).unwrap();
    assert_eq!(run(&c, &affected, EVENTS, disk_ok).unwrap().code(), 0);
    assert_quarantine(&affected, "S035", "card_missing", &path, None);
    assert!(!affected.join("accounts/S035").exists());
    compare_unaffected(&clean, &affected);
}

#[test]
fn unsupported_control_risk_quarantines_only_s035() {
    let temp = Temp::new();
    let c = registered(&temp);
    let clean = temp.0.join("clean");
    let affected = temp.0.join("affected");
    assert_eq!(run(&c, &clean, EVENTS, disk_ok).unwrap().code(), 0);
    let path = c.cards_dir.join("S035.card.json");
    let mut card = registry::read_card(&c.cards_dir, "S035").unwrap();
    card["dd_stop_pct"] = json!("99");
    fs::write(&path, registry::canonical(&card)).unwrap();
    assert_eq!(run(&c, &affected, EVENTS, disk_ok).unwrap().code(), 0);
    assert_quarantine(&affected, "S035", "risk_invalid", &path, None);
    assert!(!affected.join("accounts/S035").exists());
    compare_unaffected(&clean, &affected);
}

#[test]
fn mid_segment_corruption_quarantines_only_s035_on_resume() {
    assert_corrupt_s035_resume("accounts/S035");
}

#[test]
fn shadow_corruption_quarantines_all_s035_variants() {
    assert_corrupt_s035_resume("accounts/S035@L500");
}

fn assert_corrupt_s035_resume(stream: &str) {
    let temp = Temp::new();
    let mut c = registered(&temp);
    c.shadows.l500 = true;
    let clean = temp.0.join("clean");
    let affected = temp.0.join("affected");
    for root in [&clean, &affected] {
        assert_eq!(run(&c, root, EVENTS, disk_ok).unwrap().code(), 0);
    }
    let paths = segments(&affected, stream);
    let path = paths.last().unwrap();
    let mut bytes = fs::read(path).unwrap();
    let header_len = bytes
        .iter()
        .position(|b| *b == b'\n')
        .unwrap()
        .saturating_add(1);
    let offset = header_len.midpoint(bytes.len());
    assert_ne!(bytes[offset], b'\n');
    let line = bytes[..offset]
        .iter()
        .filter(|b| **b == b'\n')
        .count()
        .saturating_add(1);
    bytes[offset] = 0xff;
    fs::write(path, &bytes).unwrap();
    let primary = segments(&affected, "accounts/S035");
    let shadow = segments(&affected, "accounts/S035@L500");
    let next_tick = "{\"kind\":\"Tick\",\"at_ms\":4102450000000}\n";
    for root in [&clean, &affected] {
        assert_eq!(run(&c, root, next_tick, disk_ok).unwrap().code(), 0);
    }
    assert_quarantine(&affected, "S035", "journal_corrupt", path, Some(line));
    assert_eq!(segments(&affected, "accounts/S035"), primary);
    assert_eq!(segments(&affected, "accounts/S035@L500"), shadow);
    assert_eq!(fs::read(path).unwrap(), bytes);
    compare_unaffected(&clean, &affected);
}

#[test]
fn invalid_account_header_refuses_recovery() {
    let temp = Temp::new();
    let c = registered(&temp);
    let root = temp.0.join("state");
    assert_eq!(run(&c, &root, "", disk_ok).unwrap(), Exit::Clean);
    let path = &segments(&root, "accounts/S035")[0];
    fs::write(path, b"{}\n").unwrap();
    let error = run(&c, &root, "", disk_ok).unwrap_err();
    assert!(error
        .to_string()
        .contains(&format!("{}:1:", path.display())));
}
