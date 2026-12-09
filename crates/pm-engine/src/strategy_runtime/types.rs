//! Concrete strategy operations; these records neither own funds nor grant sends.
use super::config::Leg;
use serde::{Deserialize, Serialize};
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Maker,
    WaitingTake,
    Fok,
    ShareHedge,
    ShareTake,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    pub id: u64,
    pub market: u64,
    pub leg: Leg,
    pub kind: Kind,
    pub price_pips: u32,
    pub qty_micros: i64,
    pub ready_ms: u64,
    pub expires_ms: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Valuation {
    pub market: u64,
    pub fair_value_ppt: Option<i64>,
    pub reason: String,
    pub probability_ppt: Option<i64>,
    pub reference_micros: Option<i64>,
    pub spot_micros: Option<i64>,
    pub sigma_ppt: Option<i64>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Op {
    Cancel { id: u64, ready_ms: u64 },
    Consume { id: u64 },
    Keep { id: u64 },
    Place { spec: Spec },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub market: u64,
    pub leg: Leg,
    pub taker: bool,
    pub reason: String,
    pub operations: Vec<Op>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decisions {
    pub valuations: Vec<Valuation>,
    pub steps: Vec<Step>,
}
