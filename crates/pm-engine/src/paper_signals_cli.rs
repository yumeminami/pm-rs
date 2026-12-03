//! Offline source-comparison adapter for the BTC5 paper signals.
use crate::{require, strategy_cli, Error, Result};
use pm_oms::strategy::{
    ask_v3, bosona_g2, hydrogen_v2, AskProfile, Outcome, PaperLeg, PaperRole, PaperSignal,
};
use pm_types::Side;
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::Path;

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
enum Profile {
    BosonaG2,
    DspHydrogen,
    AskForApproval {
        duration_ms: u64,
        action_age_ms: Option<u64>,
        interval_ms: u64,
        halted: bool,
        minimum_micros: i64,
        clip_micros: i64,
        hedge_ratio_ppm: u32,
        direction_ppm: u32,
        pair_target_pips: u32,
        take_profit_pips: u32,
        stop_loss_pips: u32,
        flatten_before_ms: u64,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    id: String,
    elapsed_ms: u64,
    tick_pips: u32,
    fee_rate_ppm: u32,
    up: Leg,
    down: Leg,
    profile: Profile,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Leg {
    bid_pips: u32,
    ask_pips: u32,
    shares_micros: i64,
    cost_picos: i64,
}

impl From<Leg> for PaperLeg {
    fn from(value: Leg) -> Self {
        Self {
            bid_pips: value.bid_pips,
            ask_pips: value.ask_pips,
            shares_micros: value.shares_micros,
            cost_picos: value.cost_picos,
        }
    }
}

fn evaluate(case: Case) -> Result<Value> {
    require(
        !case.id.is_empty() && case.id.len() <= 64,
        "paper signal case ID",
    )?;
    let signal = PaperSignal {
        up: case.up.into(),
        down: case.down.into(),
        elapsed_ms: case.elapsed_ms,
        tick_pips: case.tick_pips,
        fee_rate_ppm: case.fee_rate_ppm,
    };
    let actions = match case.profile {
        Profile::BosonaG2 => bosona_g2(signal),
        Profile::DspHydrogen => hydrogen_v2(signal),
        Profile::AskForApproval {
            duration_ms,
            action_age_ms,
            interval_ms,
            halted,
            minimum_micros,
            clip_micros,
            hedge_ratio_ppm,
            direction_ppm,
            pair_target_pips,
            take_profit_pips,
            stop_loss_pips,
            flatten_before_ms,
        } => ask_v3(
            signal,
            AskProfile {
                duration_ms,
                action_age_ms,
                interval_ms,
                halted,
                minimum_micros,
                clip_micros,
                hedge_ratio_ppm,
                direction_ppm,
                pair_target_pips,
                take_profit_pips,
                stop_loss_pips,
                flatten_before_ms,
            },
        ),
    }
    .map_err(|_| Error::Invalid("paper signal inputs"))?;
    let actions: Vec<_> = actions
        .into_iter()
        .map(|action| {
            json!({"outcome": match action.outcome {Outcome::Up => "Up", Outcome::Down => "Down"},
            "side": match action.side {Side::Buy => "BUY", Side::Sell => "SELL"},
            "role": match action.role {PaperRole::Maker => "maker", PaperRole::Taker => "taker"},
            "price_pips": action.price_pips, "size_micros": action.size_micros,
            "reason": action.reason})
        })
        .collect();
    Ok(json!({"id": case.id, "actions": actions}))
}

pub(super) fn run(path: &Path, args: &[&str]) -> Result<String> {
    require(args.is_empty(), "paper-signals INPUT.json")?;
    let input = strategy_cli::read::<Case>(path)?;
    let cases: Vec<_> = input
        .cases
        .into_iter()
        .map(evaluate)
        .collect::<Result<_>>()?;
    Ok(serde_json::to_string(
        &json!({"version": 1, "cases": cases}),
    )?)
}
