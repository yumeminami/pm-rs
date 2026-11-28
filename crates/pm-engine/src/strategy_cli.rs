//! Bounded offline source-comparison adapter. No account, network, clock or signer.
use crate::{require, Result};
use pm_oms::strategy::{fair_value, shrink, Point};
use serde::Deserialize;
use std::{io::Read, path::Path};
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Batch<T> {
    version: u8,
    pub cases: Vec<T>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    id: String,
    now_ms: u64,
    start_s: u64,
    duration_s: u64,
    spot: Vec<(u64, i64)>,
    twap: Vec<(u64, i64)>,
    shrink_ppt: i64,
    bid_pips: u32,
    ask_pips: u32,
}
pub(super) fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Batch<T>> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(16_777_217)
        .read_to_end(&mut bytes)?;
    require(bytes.len() <= 16_777_216, "strategy input file bound")?;
    let batch: Batch<T> = serde_json::from_slice(&bytes)?;
    require(
        batch.version == 1 && !batch.cases.is_empty() && batch.cases.len() <= 4096,
        "strategy batch schema/bound",
    )?;
    Ok(batch)
}
pub fn run(path: &Path, args: &[&str]) -> Result<String> {
    require(args.is_empty(), "strategy-model INPUT.json")?;
    let batch: Batch<Case> = read(path)?;
    let mut results = Vec::new();
    for c in batch.cases {
        require(!c.id.is_empty() && c.id.len() <= 64, "strategy case id")?;
        let points = |values: Vec<(u64, i64)>| {
            values
                .into_iter()
                .map(|(at_ms, price_micros)| Point {
                    at_ms,
                    price_micros,
                })
                .collect::<Vec<_>>()
        };
        let spot = points(c.spot);
        let twap = points(c.twap);
        let result = fair_value(&spot, &twap, c.start_s, c.duration_s, c.now_ms).and_then(|m| {
            shrink(m.probability_ppt, c.bid_pips, c.ask_pips, c.shrink_ppt).map(|fv| (m, fv))
        });
        results.push(match result {
            Ok((m,fv))=>serde_json::json!({"id":c.id,"status":"ready","probability_ppt":m.probability_ppt,
                "fair_value_ppt":fv,"sigma_ppt":m.sigma_ppt,"reference_micros":m.reference_micros,
                "spot_micros":m.spot_micros,"expected_micros":m.expected_micros,"sd_micros":m.sd_micros,"remaining_s":m.remaining_s}),
            Err(e)=>serde_json::json!({"id":c.id,"status":"unavailable","reason":format!("{e:?}")}),
        });
    }
    Ok(serde_json::to_string(
        &serde_json::json!({"version":1,"model":"r4-local-fixed-v1","scope":"fair-value-component","strategy_runtime":false,"cases":results}),
    )?)
}
