//! Map decision evidence to explicit JSON fields. Recovery uses the stored
//! evidence without re-evaluating a strategy. Rejected: debug-text evidence.
use super::{event::*, record::Registration};
use serde::{Deserialize, Serialize};
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BookEvidence {
    pub token: OutcomeId,
    pub age_ms: Option<u64>,
    pub verified_age_ms: Option<u64>,
    pub best_bid_pips: Option<u32>,
    pub best_ask_pips: Option<u32>,
    pub spread_pips: Option<u32>,
    pub bids: Vec<Level>,
    pub asks: Vec<Level>,
    pub bid_depth5_usd_micros: i64,
    pub ask_depth5_usd_micros: i64,
    pub ws_gap: bool,
}
impl From<pm_strategy::account::BookEvidence> for BookEvidence {
    fn from(value: pm_strategy::account::BookEvidence) -> Self {
        let pm_strategy::account::BookEvidence {
            token,
            age_ms,
            verified_age_ms,
            best_bid_pips,
            best_ask_pips,
            spread_pips,
            bids,
            asks,
            bid_depth5_usd_micros,
            ask_depth5_usd_micros,
            ws_gap,
        } = value;
        BookEvidence {
            token: token.into(),
            age_ms,
            verified_age_ms,
            best_bid_pips,
            best_ask_pips,
            spread_pips,
            bids: bids.into_iter().map(Into::into).collect(),
            asks: asks.into_iter().map(Into::into).collect(),
            bid_depth5_usd_micros,
            ask_depth5_usd_micros,
            ws_gap,
        }
    }
}
impl From<BookEvidence> for pm_strategy::account::BookEvidence {
    fn from(value: BookEvidence) -> Self {
        let BookEvidence {
            token,
            age_ms,
            verified_age_ms,
            best_bid_pips,
            best_ask_pips,
            spread_pips,
            bids,
            asks,
            bid_depth5_usd_micros,
            ask_depth5_usd_micros,
            ws_gap,
        } = value;
        pm_strategy::account::BookEvidence {
            token: token.into(),
            age_ms,
            verified_age_ms,
            best_bid_pips,
            best_ask_pips,
            spread_pips,
            bids: bids.into_iter().map(Into::into).collect(),
            asks: asks.into_iter().map(Into::into).collect(),
            bid_depth5_usd_micros,
            ask_depth5_usd_micros,
            ws_gap,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrderEvidence {
    pub token: Option<OutcomeId>,
    pub pm_ppm: Option<u32>,
    pub a_max_pips: Option<u32>,
    pub gate_margin_ppm: Option<i64>,
    pub e_mid_ppm: Option<i64>,
    pub e_paid_ppm: Option<i64>,
    pub order_limit_pips: Option<u32>,
    pub shares_target_micros: Option<i64>,
}
impl From<pm_strategy::account::OrderEvidence> for OrderEvidence {
    fn from(value: pm_strategy::account::OrderEvidence) -> Self {
        let pm_strategy::account::OrderEvidence {
            token,
            pm_ppm,
            a_max_pips,
            gate_margin_ppm,
            e_mid_ppm,
            e_paid_ppm,
            order_limit_pips,
            shares_target_micros,
        } = value;
        OrderEvidence {
            token: token.map(Into::into),
            pm_ppm,
            a_max_pips,
            gate_margin_ppm,
            e_mid_ppm,
            e_paid_ppm,
            order_limit_pips,
            shares_target_micros,
        }
    }
}
impl From<OrderEvidence> for pm_strategy::account::OrderEvidence {
    fn from(value: OrderEvidence) -> Self {
        let OrderEvidence {
            token,
            pm_ppm,
            a_max_pips,
            gate_margin_ppm,
            e_mid_ppm,
            e_paid_ppm,
            order_limit_pips,
            shares_target_micros,
        } = value;
        pm_strategy::account::OrderEvidence {
            token: token.map(Into::into),
            pm_ppm,
            a_max_pips,
            gate_margin_ppm,
            e_mid_ppm,
            e_paid_ppm,
            order_limit_pips,
            shares_target_micros,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecisionEvidence {
    pub ts_rx_ms: u64,
    pub runtime_sha: Option<String>,
    pub registration: Option<Registration>,
    pub counted: bool,
    pub slug: String,
    pub asset: Asset,
    pub horizon_s: u32,
    pub t_rel_s: i64,
    pub strike: Option<Strike>,
    pub composite: Option<Composite>,
    pub sig1_ppb: Option<u128>,
    pub fvn_up_ppm: Option<u32>,
    pub fvtw_up_ppm: Option<u32>,
    pub p_model_ppm: Option<u32>,
    pub books: [BookEvidence; 2],
    pub fee_schedule: Option<FeeSchedule>,
    pub order: OrderEvidence,
    pub khat_proj_micros: Option<i64>,
    pub seeded_quotes: bool,
}
impl From<pm_strategy::account::DecisionEvidence> for DecisionEvidence {
    fn from(value: pm_strategy::account::DecisionEvidence) -> Self {
        let pm_strategy::account::DecisionEvidence {
            ts_rx_ms,
            runtime_sha,
            registration,
            counted,
            slug,
            asset,
            horizon_s,
            t_rel_s,
            strike,
            composite,
            sig1_ppb,
            fvn_up_ppm,
            fvtw_up_ppm,
            p_model_ppm,
            books,
            fee_schedule,
            order,
            khat_proj_micros,
            seeded_quotes,
        } = value;
        DecisionEvidence {
            ts_rx_ms,
            runtime_sha: runtime_sha.map(str::to_owned),
            registration: registration.map(Into::into),
            counted,
            slug,
            asset: asset.into(),
            horizon_s,
            t_rel_s,
            strike: strike.map(Into::into),
            composite: composite.map(Into::into),
            sig1_ppb,
            fvn_up_ppm,
            fvtw_up_ppm,
            p_model_ppm,
            books: {
                let [up, down] = books;
                [up.into(), down.into()]
            },
            fee_schedule: fee_schedule.map(Into::into),
            order: order.into(),
            khat_proj_micros,
            seeded_quotes,
        }
    }
}
impl From<DecisionEvidence> for pm_strategy::account::DecisionEvidence {
    fn from(value: DecisionEvidence) -> Self {
        let DecisionEvidence {
            ts_rx_ms,
            runtime_sha: _,
            registration,
            counted,
            slug,
            asset,
            horizon_s,
            t_rel_s,
            strike,
            composite,
            sig1_ppb,
            fvn_up_ppm,
            fvtw_up_ppm,
            p_model_ppm,
            books,
            fee_schedule,
            order,
            khat_proj_micros,
            seeded_quotes,
        } = value;
        pm_strategy::account::DecisionEvidence {
            ts_rx_ms,
            runtime_sha: None,
            registration: registration.map(Into::into),
            counted,
            slug,
            asset: asset.into(),
            horizon_s,
            t_rel_s,
            strike: strike.map(Into::into),
            composite: composite.map(Into::into),
            sig1_ppb,
            fvn_up_ppm,
            fvtw_up_ppm,
            p_model_ppm,
            books: {
                let [up, down] = books;
                [up.into(), down.into()]
            },
            fee_schedule: fee_schedule.map(Into::into),
            order: order.into(),
            khat_proj_micros,
            seeded_quotes,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Composite {
    pub price_micros: i64,
    pub dispersion_bp_ppm: u64,
    pub venues: [Option<(Venue, u64)>; 3],
}
impl From<pm_strategy::market::Composite> for Composite {
    fn from(value: pm_strategy::market::Composite) -> Self {
        let pm_strategy::market::Composite {
            price_micros,
            dispersion_bp_ppm,
            venues,
        } = value;
        Composite {
            price_micros,
            dispersion_bp_ppm,
            venues: venues.map(|entry| entry.map(|(venue, age)| (venue.into(), age))),
        }
    }
}
impl From<Composite> for pm_strategy::market::Composite {
    fn from(value: Composite) -> Self {
        let Composite {
            price_micros,
            dispersion_bp_ppm,
            venues,
        } = value;
        pm_strategy::market::Composite {
            price_micros,
            dispersion_bp_ppm,
            venues: venues.map(|entry| entry.map(|(venue, age)| (venue.into(), age))),
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Strike {
    pub k_micros: i64,
    pub source: StrikeSource,
    pub khat_micros: Option<i64>,
    pub known_at_ms: Option<u64>,
    pub basis_bp_ppm: Option<u64>,
}
impl From<pm_strategy::market::Strike> for Strike {
    fn from(value: pm_strategy::market::Strike) -> Self {
        let pm_strategy::market::Strike {
            k_micros,
            source,
            khat_micros,
            known_at_ms,
            basis_bp_ppm,
        } = value;
        Strike {
            k_micros,
            source: source.into(),
            khat_micros,
            known_at_ms,
            basis_bp_ppm,
        }
    }
}
impl From<Strike> for pm_strategy::market::Strike {
    fn from(value: Strike) -> Self {
        let Strike {
            k_micros,
            source,
            khat_micros,
            known_at_ms,
            basis_bp_ppm,
        } = value;
        pm_strategy::market::Strike {
            k_micros,
            source: source.into(),
            khat_micros,
            known_at_ms,
            basis_bp_ppm,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Intent {
    Take {
        token: OutcomeId,
        p_model_ppm: Option<u32>,
    },
    Lock {
        up: OutcomeId,
        down: OutcomeId,
    },
    Quote {
        token: OutcomeId,
        price_pips: u32,
    },
    MakerSingle {
        token: OutcomeId,
        price_pips: u32,
        policy: MakerPolicy,
    },
    MakerPair {
        up_pips: u32,
        down_pips: u32,
        policy: MakerPolicy,
    },
    CancelQuote {
        token: OutcomeId,
    },
}
impl From<pm_strategy::Intent> for Intent {
    fn from(value: pm_strategy::Intent) -> Self {
        match value {
            pm_strategy::Intent::Take { token, p_model_ppm } => Intent::Take {
                token: token.into(),
                p_model_ppm,
            },
            pm_strategy::Intent::Lock { up, down } => Intent::Lock {
                up: up.into(),
                down: down.into(),
            },
            pm_strategy::Intent::Quote { token, price_pips } => Intent::Quote {
                token: token.into(),
                price_pips,
            },
            pm_strategy::Intent::MakerSingle {
                token,
                price_pips,
                policy,
            } => Intent::MakerSingle {
                token: token.into(),
                price_pips,
                policy: policy.into(),
            },
            pm_strategy::Intent::MakerPair {
                up_pips,
                down_pips,
                policy,
            } => Intent::MakerPair {
                up_pips,
                down_pips,
                policy: policy.into(),
            },
            pm_strategy::Intent::CancelQuote { token } => Intent::CancelQuote {
                token: token.into(),
            },
        }
    }
}
impl From<Intent> for pm_strategy::Intent {
    fn from(value: Intent) -> Self {
        match value {
            Intent::Take { token, p_model_ppm } => pm_strategy::Intent::Take {
                token: token.into(),
                p_model_ppm,
            },
            Intent::Lock { up, down } => pm_strategy::Intent::Lock {
                up: up.into(),
                down: down.into(),
            },
            Intent::Quote { token, price_pips } => pm_strategy::Intent::Quote {
                token: token.into(),
                price_pips,
            },
            Intent::MakerSingle {
                token,
                price_pips,
                policy,
            } => pm_strategy::Intent::MakerSingle {
                token: token.into(),
                price_pips,
                policy: policy.into(),
            },
            Intent::MakerPair {
                up_pips,
                down_pips,
                policy,
            } => pm_strategy::Intent::MakerPair {
                up_pips,
                down_pips,
                policy: policy.into(),
            },
            Intent::CancelQuote { token } => pm_strategy::Intent::CancelQuote {
                token: token.into(),
            },
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MakerPolicy {
    pub fv_up_ppm: u32,
    pub first_post_s: Option<u64>,
    pub cancel_fv_move_ppm: u32,
    pub adverse_jump_ppb: u64,
    pub cancel_margin_ppm: i64,
    pub max_age_ms: u64,
    pub end_s: u64,
    pub single_leg_cutoff_s: u64,
    pub max_posts: u32,
    pub requote_move_ppm: u32,
    pub lock_margin_pips: u32,
}
impl From<pm_strategy::MakerPolicy> for MakerPolicy {
    fn from(value: pm_strategy::MakerPolicy) -> Self {
        let pm_strategy::MakerPolicy {
            fv_up_ppm,
            first_post_s,
            cancel_fv_move_ppm,
            adverse_jump_ppb,
            cancel_margin_ppm,
            max_age_ms,
            end_s,
            single_leg_cutoff_s,
            max_posts,
            requote_move_ppm,
            lock_margin_pips,
        } = value;
        MakerPolicy {
            fv_up_ppm,
            first_post_s,
            cancel_fv_move_ppm,
            adverse_jump_ppb,
            cancel_margin_ppm,
            max_age_ms,
            end_s,
            single_leg_cutoff_s,
            max_posts,
            requote_move_ppm,
            lock_margin_pips,
        }
    }
}
impl From<MakerPolicy> for pm_strategy::MakerPolicy {
    fn from(value: MakerPolicy) -> Self {
        let MakerPolicy {
            fv_up_ppm,
            first_post_s,
            cancel_fv_move_ppm,
            adverse_jump_ppb,
            cancel_margin_ppm,
            max_age_ms,
            end_s,
            single_leg_cutoff_s,
            max_posts,
            requote_move_ppm,
            lock_margin_pips,
        } = value;
        pm_strategy::MakerPolicy {
            fv_up_ppm,
            first_post_s,
            cancel_fv_move_ppm,
            adverse_jump_ppb,
            cancel_margin_ppm,
            max_age_ms,
            end_s,
            single_leg_cutoff_s,
            max_posts,
            requote_move_ppm,
            lock_margin_pips,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::OrderEvidence;

    #[test]
    fn order_evidence_serializes_and_recovers_both_edges() {
        let core = pm_strategy::account::OrderEvidence {
            e_mid_ppm: Some(52_564),
            e_paid_ppm: Some(57_564),
            ..Default::default()
        };
        let mut json = serde_json::to_value(OrderEvidence::from(core.clone())).unwrap();
        assert_eq!(
            json.get("e_mid_ppm").and_then(serde_json::Value::as_i64),
            Some(52_564)
        );
        assert_eq!(
            json.get("e_paid_ppm").and_then(serde_json::Value::as_i64),
            Some(57_564)
        );
        let recovered = pm_strategy::account::OrderEvidence::from(
            serde_json::from_value::<OrderEvidence>(json.clone()).unwrap(),
        );
        assert_eq!(recovered.e_mid_ppm, core.e_mid_ppm);
        assert_eq!(recovered.e_paid_ppm, core.e_paid_ppm);

        if let serde_json::Value::Object(fields) = &mut json {
            fields.remove("e_mid_ppm");
            fields.remove("e_paid_ppm");
        }
        let old = serde_json::from_value::<OrderEvidence>(json).unwrap();
        assert_eq!(old.e_mid_ppm, None);
        assert_eq!(old.e_paid_ppm, None);
    }
}
