//! Verify cards against a hash-linked registry and build identity. Missing or
//! changed evidence refuses orders. Rejected: trusting a card by filename.
use crate::{cards, config::Config, invalid, journal::bounded_line, summary::atomic_write};
use pm_strategy::{strategies, Registration, Strategy};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub const RUNTIME_SHA: &str = match option_env!("PM_PAPER_PACK_SHA") {
    Some(sha) => sha,
    None => "unknown",
};

pub fn canonical(value: &Value) -> Vec<u8> {
    // serde_json uses ordered maps here. Sorting explicitly keeps hashes stable
    // if another workspace member enables insertion-order preservation.
    let mut sorted = value.clone();
    sorted.sort_all_objects();
    sorted.to_string().into_bytes()
}

pub fn hash(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

pub fn card_hash(value: &Value) -> String {
    hex(&hash(&canonical(value)))
}

pub fn wall_ms() -> io::Result<u64> {
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?;
    u64::try_from(duration.as_millis()).map_err(io::Error::other)
}

const SPEC_SHA: &str = "1d9183145d18eb35a5d8e46b5c5d7353adb469441ce7892b797b3cc18bbb6b5a";
const FIELDS: &[&str] = &[
    "id",
    "parent_id",
    "family",
    "maker_taker",
    "assets",
    "horizons",
    "market_filter",
    "spec_ref",
    "params",
    "p_model_definition",
    "feed_requirements",
    "max_feed_age_s",
    "gate",
    "sizing",
    "dd_stop_pct",
    "stop_line_usd",
    "expected_edge_pp",
    "expected_edge_pp_derivation",
    "expected_trades_per_day",
    "expected_trades_per_day_derivation",
    "consistency_floor_pp",
    "fee_expectation",
    "latency",
    "maker_model",
    "kill_triggers",
    "checkpoints",
    "runtime_sha",
    "seed",
    "registered_by",
];

const OPTIONAL_FIELDS: &[&str] = &[
    "dd_exempt",
    "dd_exempt_reason",
    "paper_stop_pct",
    "dd_sim",
    "params_note",
];
const ACCEPTANCE_SHA: &str = "775b2fc58ca9333ad0b2108eadc018fc3db1199fc23eff1a6eef5eef3e3dd778";

fn validate_identity(id: &str, card: &Value) -> io::Result<bool> {
    let strategy = strategies::by_id(id).ok_or_else(|| invalid("unknown card id"))?;
    let spec = strategy.spec();
    let style = match spec.style {
        pm_strategy::Style::Take => "take",
        pm_strategy::Style::Maker => "maker",
        pm_strategy::Style::Lock => "lock",
    };
    let assets: Vec<_> = spec
        .assets
        .iter()
        .map(|asset| match asset {
            pm_strategy::Asset::Btc => "btc",
            pm_strategy::Asset::Eth => "eth",
        })
        .collect();
    if FIELDS.iter().any(|field| card.get(field).is_none())
        || field(card, "id") != id
        || field(card, "maker_taker") != style
        || card.get("assets") != Some(&json!(assets))
        || card.get("horizons") != Some(&json!([spec.horizon_s]))
        || card
            .get("spec_ref")
            .and_then(Value::as_object)
            .is_none_or(|reference| reference.len() != 3)
        || card.pointer("/spec_ref/file") != Some(&json!("WAVES_LIVE_PAPER.md"))
        || card.pointer("/spec_ref/sha256") != Some(&json!(SPEC_SHA))
        || card
            .pointer("/spec_ref/section")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
        || card.get("gate") != Some(&json!({"shrink":"0.5","e_min":"0.05"}))
        || card.get("latency") != Some(&json!({"primary_s":"1.0","sens":["0.5","2.0"]}))
        || card.get("maker_model")
            != Some(&if style == "maker" {
                json!("M1")
            } else {
                Value::Null
            })
        || card.get("seed").and_then(Value::as_u64).is_none()
        || [
            "family",
            "market_filter",
            "p_model_definition",
            "registered_by",
            "runtime_sha",
            "expected_edge_pp_derivation",
            "expected_trades_per_day_derivation",
        ]
        .iter()
        .any(|key| field(card, key).is_empty())
        || !card.get("params").is_some_and(Value::is_object)
        || !card
            .get("feed_requirements")
            .and_then(Value::as_array)
            .is_some_and(|items| {
                !items.is_empty()
                    && items
                        .iter()
                        .all(|item| item.as_str().is_some_and(|s| !s.is_empty()))
            })
        || !card.get("parent_id").is_some_and(|v| {
            v.is_null() || v.as_str().is_some_and(|id| strategies::IDS.contains(&id))
        })
        || !["expected_edge_pp", "expected_trades_per_day"]
            .iter()
            .all(|key| {
                card.get(key).is_some_and(|value| {
                    value.as_i64().is_some()
                        || value
                            .as_str()
                            .is_some_and(|text| text == "unknown" || decimal(text))
                })
            })
        || card.as_object().is_none_or(|fields| {
            fields.keys().any(|key| {
                !FIELDS.contains(&key.as_str()) && !OPTIONAL_FIELDS.contains(&key.as_str())
            })
        })
        || card.get("max_feed_age_s")
            != Some(&json!({"spot":2,"book":3,"book_rest_verified":15,"fee":300}))
        || card.get("kill_triggers")
            != Some(
                &json!({"spot_invalid_s":5,"spot_recovery_s":60,"book_idle_s":3,
            "book_rest_max_age_s":15,"ws_disconnect":true,"fee_mismatch":true,"invalid_bug":true,
            "registry_integrity":true,"clock_skew_s":"0.25","clock_check_s":300}),
            )
        || card.get("checkpoints")
            != Some(&json!({
            "owner":"offline_leaderboard","spec_file":"LIVE_PAPER_ACCEPTANCE.md",
            "acceptance_sha256":ACCEPTANCE_SHA,"acceptance_section":"§4.4",
            "n_k":[50,100,200,400,800,1600]}))
    {
        return Err(invalid(format!("invalid or incomplete card {id}")));
    }
    Ok(spec.control)
}

pub fn validate_card(id: &str, card: &Value) -> io::Result<()> {
    let control = validate_identity(id, card)?;
    cards::validate_risk(id, card, control)?;
    validate_fees(card)
}

fn validate_fees(card: &Value) -> io::Result<()> {
    if card
        .get("fee_expectation")
        .and_then(Value::as_object)
        .is_none_or(|fees| fees.len() != 4)
    {
        return Err(invalid("unsupported card fees"));
    }
    for (asset, rate) in [("btc", "0.05"), ("eth", "0.01")] {
        for minutes in [5, 15] {
            if card.pointer(&format!("/fee_expectation/{asset}_{minutes}m"))
                != Some(&json!({"rate":rate,"exponent":1,"takerOnly":true}))
            {
                return Err(invalid("unsupported card fees"));
            }
        }
    }
    Ok(())
}

fn decimal(text: &str) -> bool {
    let text = text.strip_prefix('-').unwrap_or(text);
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    text.split_once('.').map_or_else(
        || digits(text),
        |(whole, fraction)| digits(whole) && digits(fraction),
    )
}

fn field<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Line {
    seq: u64,
    id: String,
    card_hash: String,
    runtime_sha: String,
    spec_sha: String,
    registered_at_ms: u64,
    prev_line_sha256: Option<String>,
}

#[derive(Default)]
pub struct Registry {
    seq: u64,
    tail: Option<String>,
    entries: BTreeMap<String, Line>,
}

impl Registry {
    pub fn read(path: &Path) -> io::Result<Self> {
        File::open(path)
            .and_then(|file| Self::fold(BufReader::new(file)))
            .map_err(|error| at_path(path, error))
    }

    fn fold(mut reader: impl BufRead) -> io::Result<Self> {
        let mut registry = Self::default();
        let mut bytes = Vec::new();
        while bounded_line(&mut reader, &mut bytes)? != 0 {
            if bytes.pop() != Some(b'\n') {
                return Err(invalid("torn registry entry"));
            }
            let line: Line = serde_json::from_slice(&bytes)?;
            if registry.seq.checked_add(1) != Some(line.seq)
                || line.prev_line_sha256 != registry.tail
                || !strategies::IDS.contains(&line.id.as_str())
                || !digest(&line.card_hash, &[64])
                || !digest(&line.runtime_sha, &[40, 64])
                || line.spec_sha != SPEC_SHA
            {
                return Err(invalid("broken registry chain"));
            }
            if registry.entries.contains_key(&line.id) {
                return Err(invalid(format!("duplicate registry ID {}", line.id)));
            }
            registry.seq = line.seq;
            registry.tail = Some(hex(&hash(&bytes)));
            registry.entries.insert(line.id.clone(), line);
            bytes.clear();
        }
        Ok(registry)
    }

    pub fn verify(&self, id: &str, card: &Value, runtime: &str) -> Option<Registration> {
        validate_card(id, card).ok()?;
        self.verify_validated(id, card, runtime)
    }

    pub(crate) fn verify_validated(
        &self,
        id: &str,
        card: &Value,
        runtime: &str,
    ) -> Option<Registration> {
        let line = self.entries.get(id)?;
        let card_hash = hash(&canonical(card));
        if runtime == "unknown"
            || runtime != line.runtime_sha
            || runtime != field(card, "runtime_sha")
            || hex(&card_hash) != line.card_hash
        {
            return None;
        }
        Some(Registration {
            card_hash,
            registered_at_ms: line.registered_at_ms,
            seq: line.seq,
        })
    }
}

fn digest(value: &str, lengths: &[usize]) -> bool {
    lengths.contains(&value.len()) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(crate) fn at_path(path: &Path, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{}: {error}", path.display()))
}

pub(crate) fn card_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.card.json"))
}

pub(crate) fn load_card(path: &Path) -> io::Result<Value> {
    let file = File::open(path)?;
    if file.metadata()?.len() > 1_048_576 {
        return Err(invalid("card exceeds size limit"));
    }
    Ok(serde_json::from_reader(BufReader::new(file))?)
}

pub(crate) fn validate_shape(id: &str, card: &Value) -> io::Result<bool> {
    let control = validate_identity(id, card)?;
    validate_fees(card)?;
    Ok(control)
}

pub fn read_card(dir: &Path, id: &str) -> io::Result<Value> {
    let path = card_path(dir, id);
    load_card(&path)
        .and_then(|card| {
            validate_card(id, &card)?;
            Ok(card)
        })
        .map_err(|error| at_path(&path, error))
}

pub(crate) fn build(id: &str, card: &Value) -> io::Result<Box<dyn Strategy>> {
    cards::build(
        id,
        card.get("params")
            .ok_or_else(|| invalid("missing card parameters"))?,
    )
}

pub fn register(
    config: &Config,
    dir: &Path,
    registry_path: &Path,
    runtime: &str,
    out: &Path,
    at_ms: u64,
) -> io::Result<Vec<String>> {
    if !digest(runtime, &[40, 64]) {
        return Err(invalid("runtime SHA must have 40 or 64 hexadecimal digits"));
    }
    fs::create_dir_all(out)?;
    if dir.canonicalize()? == out.canonicalize()? {
        return Err(invalid(
            "registered cards require a separate output directory",
        ));
    }
    let mut refused = Vec::new();
    let mut file = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(registry_path)?;
    file.try_lock().map_err(io::Error::other)?;
    let mut registry =
        Registry::fold(BufReader::new(&file)).map_err(|error| at_path(registry_path, error))?;
    let mut entries: Vec<_> = config.strategies.iter().collect();
    entries.sort_by_key(|entry| &entry.id);
    for entry in entries {
        let id = &entry.id;
        if !entry.enabled {
            refused.push(format!("{id}: disabled by pack config"));
            continue;
        }
        if registry.entries.contains_key(id) {
            refused.push(format!(
                "{id}: already registered; changes require a new ID"
            ));
            continue;
        }
        let mut card = match read_card(dir, id).and_then(|card| {
            build(id, &card).map_err(|error| at_path(&card_path(dir, id), error))?;
            Ok(card)
        }) {
            Ok(card) => card,
            Err(error) => {
                refused.push(format!("{id}: {error}"));
                continue;
            }
        };
        card.as_object_mut()
            .ok_or_else(|| invalid("expected card object"))?
            .insert("runtime_sha".into(), json!(runtime));
        let seq = registry
            .seq
            .checked_add(1)
            .ok_or_else(|| invalid("registry sequence overflow"))?;
        let line = Line {
            seq,
            id: id.clone(),
            card_hash: card_hash(&card),
            runtime_sha: runtime.into(),
            spec_sha: SPEC_SHA.into(),
            registered_at_ms: at_ms,
            prev_line_sha256: registry.tail,
        };
        atomic_write(&out.join(format!("{id}.card.json")), &canonical(&card))?;
        let mut bytes = serde_json::to_vec(&line)?;
        registry.tail = Some(hex(&hash(&bytes)));
        bytes.push(b'\n');
        file.write_all(&bytes)?;
        file.sync_data()?;
        registry.seq = seq;
        registry.entries.insert(id.clone(), line);
    }
    if let Some(parent) = registry_path.parent() {
        File::open(if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        })?
        .sync_all()?;
    }
    Ok(refused)
}
