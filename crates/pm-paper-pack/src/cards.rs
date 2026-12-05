//! Decode card parameters into fresh core strategy instances. Unknown or
//! missing parameters refuse registration. Rejected: falling back to defaults
//! for an otherwise registered card.
use crate::invalid;
use pm_strategy::{
    strategies::{self, *},
    Strategy,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::io;

macro_rules! typed {
    ($wire:ident, $module:ident, $($field:ident: $ty:ty),+) => {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct $wire { $($field: $ty),+ }
        impl From<$wire> for $module::Params {
            fn from(value: $wire) -> Self {
                Self { $($field: value.$field),+ }
            }
        }
    };
}

typed!(S066Params, s066, start_s: u64, end_s: u64, lag_s: u64, jump_floor_ppb: u64, sigma_multiple_ppm: u32, max_dispersion_bp_ppm: u64, min_fv_move_ppm: i64, max_catchup_fraction_ppm: i64, twap_start_s: u64);
typed!(S029Params, s029, start_s: u64, end_s: u64, max_dispersion_bp_ppm: u64, min_edge_ppm: i64);
typed!(S099Params, s099, start_s: u64, end_s: u64, twap_start_s: u64, min_edge_ppm: i64);
typed!(S083Params, s083, start_s: u64, end_s: u64, lag_s: u64, jump_floor_ppb: u64, sigma_multiple_ppm: u32, max_eth_fraction_ppm: i64, beta_ppm: i64, adjustment_ppm: i64, twap_start_s: u64);
typed!(S077Params, s077, checkpoints_s: [u64; 2], grace_s: u64, min_edge_ppm: i64);
typed!(S068Params, s068, start_s: u64, end_s: u64, min_edge_ppm: i64, btc_q90_usd_micros: Option<u64>, eth_q90_usd_micros: Option<u64>);
typed!(S101Params, s101, lead_s: u64, book_lead_s: u64, model_horizon_s: u64, min_edge_ppm: i64);
typed!(S021Params, s021, start_s: u64, end_s: u64, min_margin_ppm: i64, cancel_fv_drop_ppm: u32, adverse_jump_ppb: u64, cancel_margin_ppm: i64, max_age_ms: u64, max_posts: u32);
typed!(S024Params, s024, start_s: u64, end_s: u64, cancel_s: u64, single_leg_cutoff_s: u64, lock_margin_pips: u32, min_follower_pips: u32, adverse_jump_ppb: u64);
typed!(S022Params, s022, start_s: u64, interval_s: u64, cancel_s: u64, min_fv_move_ppm: u32, discount_ppm: u32, lock_margin_pips: u32, adverse_jump_ppb: u64);

pub fn build(id: &str, params: &Value) -> io::Result<Box<dyn Strategy>> {
    let strategy: Box<dyn Strategy> = match id {
        "S066" => {
            let params: S066Params = serde_json::from_value(params.clone())?;
            Box::new(s066::S066(params.into()))
        }
        "S029" => {
            let params: S029Params = serde_json::from_value(params.clone())?;
            Box::new(s029::S029(params.into()))
        }
        "S099" => {
            let params: S099Params = serde_json::from_value(params.clone())?;
            Box::new(s099::S099(params.into()))
        }
        "S083" => {
            let params: S083Params = serde_json::from_value(params.clone())?;
            Box::new(s083::S083(params.into()))
        }
        "S077" => {
            let params: S077Params = serde_json::from_value(params.clone())?;
            Box::new(s077::S077::new(params.into()))
        }
        "S068" => {
            let params: S068Params = serde_json::from_value(params.clone())?;
            if params.btc_q90_usd_micros.is_none_or(|v| v == 0)
                || params.eth_q90_usd_micros.is_none_or(|v| v == 0)
            {
                return Err(invalid(
                    "S068 q90 must be fitted on TRAIN D1 before registration",
                ));
            }
            Box::new(s068::S068(params.into()))
        }
        "S101" => {
            let params: S101Params = serde_json::from_value(params.clone())?;
            Box::new(s101::S101(params.into()))
        }
        "S021" => {
            let params: S021Params = serde_json::from_value(params.clone())?;
            Box::new(s021::S021(params.into()))
        }
        "S024" => {
            let params: S024Params = serde_json::from_value(params.clone())?;
            Box::new(s024::S024::new(params.into()))
        }
        "S022" => {
            let params: S022Params = serde_json::from_value(params.clone())?;
            Box::new(s022::S022(params.into()))
        }
        _ => {
            let fixed = match id {
                "S002" => json!({"start_s":15,"end_s_inclusive":270,"min_lock_edge_ppm":50000}),
                "S018" => json!({"trigger_side":"buy","wallet_tags":["fvm","dsp"],"delay_ms":1000}),
                "S019" => json!({"start_s":10,"end_s_exclusive":270,"min_price_pips":1000,
                    "max_price_pips":9000,"join_improve_spread_ticks":2}),
                "S034" => json!({"start_s":300,"max_price_pips":300}),
                "S035" => {
                    json!({"start_s":270,"min_price_pips":9000,"max_price_pips":9900,"trigger_side":"buy"})
                }
                _ => return Err(invalid("unknown strategy")),
            };
            if *params != fixed {
                return Err(invalid("card differs from fixed control parameters"));
            }
            strategies::by_id(id).ok_or_else(|| invalid("unknown strategy"))?
        }
    };
    Ok(strategy)
}

pub(crate) fn risk(card: &Value) -> io::Result<pm_strategy::RiskCard> {
    let exempt = card["dd_exempt"] == true;
    let percent = |value: Option<&Value>| {
        value
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|&n| (1..=100).contains(&n))
            .and_then(|n| n.checked_mul(10_000))
            .ok_or_else(|| invalid("expected a whole percentage string"))
    };
    Ok(pm_strategy::RiskCard {
        dd_exempt: exempt,
        paper_stop_ppm: card
            .get("paper_stop_pct")
            .map(|value| percent(Some(value)))
            .transpose()?,
        dd_stop_ppm: if exempt {
            0
        } else {
            percent(card.get("dd_stop_pct"))?
        },
        dd_throttle_ppm: if exempt {
            0
        } else {
            percent(card.pointer("/sizing/dd_throttle_pct"))?
        },
        throttle_size_multiplier_ppm: 500_000,
    })
}

pub(crate) fn validate_risk(id: &str, card: &Value, control: bool) -> io::Result<()> {
    let risk = risk(card)?;
    let optional = |value: &str| if control { Value::Null } else { json!(value) };
    let sizing = json!({"b0_usd":10000,"stake_pct":"1.0","min_shares":5,
        "dd_throttle_pct":if control { Value::Null } else { json!((risk.dd_throttle_ppm / 10_000).to_string()) },
        "throttle_size_multiplier":optional("0.5")});
    let stop_line = 10_000_u32
        .saturating_sub(risk.dd_stop_ppm / 100)
        .to_string();
    if card["sizing"] != sizing
        || card["stop_line_usd"] != optional(&stop_line)
        || card["consistency_floor_pp"] != optional("0")
        || risk.dd_throttle_ppm > risk.dd_stop_ppm
        || risk.dd_exempt != control
        || (control
            && (card["dd_stop_pct"] != Value::Null
                || card["dd_exempt_reason"]
                    != "harness control; a stop pauses the control and is never a verdict"))
        || (!control && (card.get("dd_exempt").is_some() || card.get("dd_exempt_reason").is_some()))
        || risk.paper_stop_ppm != (id == "S019").then_some(250_000)
    {
        return Err(invalid("unsupported card risk or sizing"));
    }
    let calibrated = ["S029", "S099", "S077", "S022"].contains(&id);
    if calibrated {
        validate_sim(&card["dd_sim"])?;
    } else if card.get("dd_sim").is_some()
        || (!control && (risk.dd_stop_ppm != 250_000 || risk.dd_throttle_ppm != 120_000))
    {
        return Err(invalid("unsupported uncalibrated card risk"));
    }
    if let Some(note) = card.get("params_note") {
        if id != "S068" || note.as_str().is_none_or(str::is_empty) {
            return Err(invalid("invalid params note"));
        }
    }
    Ok(())
}

fn validate_sim(sim: &Value) -> io::Result<()> {
    if sim.as_object().is_none_or(|fields| fields.len() != 7)
        || sim["script"] != "scripts/dd_sim.py"
        || sim["seed"].as_u64().is_none()
        || sim["paths"] != 20_000
        || sim["trades"] != 1_000
        || sim["method"].as_str().is_none_or(str::is_empty)
        || sim["p_stop"].as_str().is_none_or(str::is_empty)
        || sim["price_range"]
            .as_array()
            .is_none_or(|range| range.len() != 2 || range.iter().any(|price| !price.is_number()))
    {
        return Err(invalid("invalid drawdown simulation evidence"));
    }
    Ok(())
}
