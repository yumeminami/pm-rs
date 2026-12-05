//! Encode evidence and reconstruct the durable facts used by the account fold.
//! Unknown record kinds fail recovery. Rejected: encoding private order state.
//! The two long conversion matches keep the schema mapping exhaustive and
//! show every field beside its journal representation.
use super::{event::*, evidence::*};
use serde::{Deserialize, Serialize};
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum AccountVariant {
    Primary,
    L500,
    L2000,
    Depth50,
    MakerS1Optimistic,
    MakerS2Queue150,
    MakerS3L2000,
}
impl From<pm_strategy::AccountVariant> for AccountVariant {
    fn from(value: pm_strategy::AccountVariant) -> Self {
        match value {
            pm_strategy::AccountVariant::Primary => AccountVariant::Primary,
            pm_strategy::AccountVariant::L500 => AccountVariant::L500,
            pm_strategy::AccountVariant::L2000 => AccountVariant::L2000,
            pm_strategy::AccountVariant::Depth50 => AccountVariant::Depth50,
            pm_strategy::AccountVariant::MakerS1Optimistic => AccountVariant::MakerS1Optimistic,
            pm_strategy::AccountVariant::MakerS2Queue150 => AccountVariant::MakerS2Queue150,
            pm_strategy::AccountVariant::MakerS3L2000 => AccountVariant::MakerS3L2000,
        }
    }
}
impl From<AccountVariant> for pm_strategy::AccountVariant {
    fn from(value: AccountVariant) -> Self {
        match value {
            AccountVariant::Primary => pm_strategy::AccountVariant::Primary,
            AccountVariant::L500 => pm_strategy::AccountVariant::L500,
            AccountVariant::L2000 => pm_strategy::AccountVariant::L2000,
            AccountVariant::Depth50 => pm_strategy::AccountVariant::Depth50,
            AccountVariant::MakerS1Optimistic => pm_strategy::AccountVariant::MakerS1Optimistic,
            AccountVariant::MakerS2Queue150 => pm_strategy::AccountVariant::MakerS2Queue150,
            AccountVariant::MakerS3L2000 => pm_strategy::AccountVariant::MakerS3L2000,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Registration {
    pub card_hash: [u8; 32],
    pub registered_at_ms: u64,
    pub seq: u64,
}
impl From<pm_strategy::Registration> for Registration {
    fn from(value: pm_strategy::Registration) -> Self {
        let pm_strategy::Registration {
            card_hash,
            registered_at_ms,
            seq,
        } = value;
        Registration {
            card_hash,
            registered_at_ms,
            seq,
        }
    }
}
impl From<Registration> for pm_strategy::Registration {
    fn from(value: Registration) -> Self {
        let Registration {
            card_hash,
            registered_at_ms,
            seq,
        } = value;
        pm_strategy::Registration {
            card_hash,
            registered_at_ms,
            seq,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Status {
    Running,
    Throttled,
    PaperPaused,
    InvalidBug,
    Stopped { reason: String },
}
impl From<pm_strategy::account::Status> for Status {
    fn from(value: pm_strategy::account::Status) -> Self {
        match value {
            pm_strategy::account::Status::Running => Status::Running,
            pm_strategy::account::Status::PaperPaused => Status::PaperPaused,
            pm_strategy::account::Status::Throttled => Status::Throttled,
            pm_strategy::account::Status::InvalidBug => Status::InvalidBug,
            pm_strategy::account::Status::Stopped { reason } => Status::Stopped {
                reason: reason.to_owned(),
            },
        }
    }
}
impl Status {
    pub fn into_core(self) -> Option<pm_strategy::account::Status> {
        let value = self;
        Some(match value {
            Status::Running => pm_strategy::account::Status::Running,
            Status::PaperPaused => pm_strategy::account::Status::PaperPaused,
            Status::Throttled => pm_strategy::account::Status::Throttled,
            Status::InvalidBug => pm_strategy::account::Status::InvalidBug,
            Status::Stopped { reason } => pm_strategy::account::Status::Stopped {
                reason: static_reason(&reason)?,
            },
        })
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind")]
#[serde(deny_unknown_fields)]
pub enum RecordKind {
    Decision {
        intent: Intent,
        evidence: Box<DecisionEvidence>,
    },
    Fill {
        up: OutcomeId,
        down: OutcomeId,
        lock: bool,
        maker: bool,
        levels: Vec<Fill>,
        decision_at_ms: u64,
        fill_at_ms: u64,
        avg_price_ppm: Option<u32>,
        fee_micros: i64,
        shares_filled_micros: i64,
    },
    NoFill {
        reason: String,
    },
    GateReject(GateFailure),
    StaleLeg,
    MinSize,
    FeeMismatch {
        observed: FeeSchedule,
        expected: Option<FeeSchedule>,
    },
    RegistryRefuse,
    ExecutionViolation {
        order_limit_pips: u32,
        realised_edge_ppm: Option<i64>,
    },
    WalletFeedMissing,
    PostOnlyReject {
        token: OutcomeId,
        price_pips: u32,
    },
    QueueAdvance {
        token: OutcomeId,
        ahead_micros: i64,
        print_at_ms: u64,
    },
    MakerPrintUnconfirmed {
        count: u64,
    },
    StrikeBasis {
        projected_micros: i64,
        gamma_micros: i64,
        abs_basis_micros: u64,
    },
    BookCatchup {
        decision_at_ms: u64,
        delay_ms: u64,
    },
    PairComplete {
        first_fill_at_ms: u64,
        delay_ms: u64,
    },
    MakerFirstFill {
        delay_ms: u64,
    },
    Merge {
        shares_micros: i64,
        pnl_micros: i64,
        accounting_only: bool,
    },
    QuoteVisible {
        token: OutcomeId,
        price_pips: u32,
        shares_micros: i64,
        ahead_micros: i64,
        q_own_only: bool,
    },
    QuoteCancel {
        token: OutcomeId,
        reason: String,
    },
    Settle {
        up_won: bool,
        payoff_micros: i64,
        pnl_micros: i64,
        single_leg_pnl_micros: Option<i64>,
        edge_ppm: Option<i64>,
    },
    Status {
        status: Status,
        reason: String,
    },
}
impl From<pm_strategy::account::RecordKind> for RecordKind {
    fn from(value: pm_strategy::account::RecordKind) -> Self {
        match value {
            pm_strategy::account::RecordKind::Decision { intent, evidence } => {
                RecordKind::Decision {
                    intent: intent.into(),
                    evidence: Box::new((*evidence).into()),
                }
            }
            pm_strategy::account::RecordKind::Fill {
                up,
                down,
                lock,
                maker,
                levels,
                decision_at_ms,
                fill_at_ms,
                avg_price_ppm,
                fee_micros,
                shares_filled_micros,
            } => RecordKind::Fill {
                up: up.into(),
                down: down.into(),
                lock,
                maker,
                levels: levels.into_iter().map(Into::into).collect(),
                decision_at_ms,
                fill_at_ms,
                avg_price_ppm,
                fee_micros,
                shares_filled_micros,
            },
            pm_strategy::account::RecordKind::NoFill { reason } => RecordKind::NoFill {
                reason: reason.to_owned(),
            },
            pm_strategy::account::RecordKind::GateReject(item) => {
                RecordKind::GateReject(item.into())
            }
            pm_strategy::account::RecordKind::StaleLeg => RecordKind::StaleLeg,
            pm_strategy::account::RecordKind::MinSize => RecordKind::MinSize,
            pm_strategy::account::RecordKind::FeeMismatch { observed, expected } => {
                RecordKind::FeeMismatch {
                    observed: observed.into(),
                    expected: expected.map(Into::into),
                }
            }
            pm_strategy::account::RecordKind::RegistryRefuse => RecordKind::RegistryRefuse,
            pm_strategy::account::RecordKind::ExecutionViolation {
                order_limit_pips,
                realised_edge_ppm,
            } => RecordKind::ExecutionViolation {
                order_limit_pips,
                realised_edge_ppm,
            },
            pm_strategy::account::RecordKind::WalletFeedMissing => RecordKind::WalletFeedMissing,
            pm_strategy::account::RecordKind::PostOnlyReject { token, price_pips } => {
                RecordKind::PostOnlyReject {
                    token: token.into(),
                    price_pips,
                }
            }
            pm_strategy::account::RecordKind::QueueAdvance {
                token,
                ahead_micros,
                print_at_ms,
            } => RecordKind::QueueAdvance {
                token: token.into(),
                ahead_micros,
                print_at_ms,
            },
            pm_strategy::account::RecordKind::MakerPrintUnconfirmed { count } => {
                RecordKind::MakerPrintUnconfirmed { count }
            }
            pm_strategy::account::RecordKind::StrikeBasis {
                projected_micros,
                gamma_micros,
                abs_basis_micros,
            } => RecordKind::StrikeBasis {
                projected_micros,
                gamma_micros,
                abs_basis_micros,
            },
            pm_strategy::account::RecordKind::BookCatchup {
                decision_at_ms,
                delay_ms,
            } => RecordKind::BookCatchup {
                decision_at_ms,
                delay_ms,
            },
            pm_strategy::account::RecordKind::PairComplete {
                first_fill_at_ms,
                delay_ms,
            } => RecordKind::PairComplete {
                first_fill_at_ms,
                delay_ms,
            },
            pm_strategy::account::RecordKind::MakerFirstFill { delay_ms } => {
                RecordKind::MakerFirstFill { delay_ms }
            }
            pm_strategy::account::RecordKind::Merge {
                shares_micros,
                pnl_micros,
                accounting_only,
            } => RecordKind::Merge {
                shares_micros,
                pnl_micros,
                accounting_only,
            },
            pm_strategy::account::RecordKind::QuoteVisible {
                token,
                price_pips,
                shares_micros,
                ahead_micros,
                q_own_only,
            } => RecordKind::QuoteVisible {
                token: token.into(),
                price_pips,
                shares_micros,
                ahead_micros,
                q_own_only,
            },
            pm_strategy::account::RecordKind::QuoteCancel { token, reason } => {
                RecordKind::QuoteCancel {
                    token: token.into(),
                    reason: reason.to_owned(),
                }
            }
            pm_strategy::account::RecordKind::Settle {
                up_won,
                payoff_micros,
                pnl_micros,
                single_leg_pnl_micros,
                edge_ppm,
            } => RecordKind::Settle {
                up_won,
                payoff_micros,
                pnl_micros,
                single_leg_pnl_micros,
                edge_ppm,
            },
            pm_strategy::account::RecordKind::Status { status, reason } => RecordKind::Status {
                status: status.into(),
                reason: reason.to_owned(),
            },
        }
    }
}
impl RecordKind {
    pub fn into_core(self) -> Option<pm_strategy::account::RecordKind> {
        let value = self;
        Some(match value {
            RecordKind::Decision { intent, evidence } => {
                pm_strategy::account::RecordKind::Decision {
                    intent: intent.into(),
                    evidence: Box::new((*evidence).into()),
                }
            }
            RecordKind::Fill {
                up,
                down,
                lock,
                maker,
                levels,
                decision_at_ms,
                fill_at_ms,
                avg_price_ppm,
                fee_micros,
                shares_filled_micros,
            } => pm_strategy::account::RecordKind::Fill {
                up: up.into(),
                down: down.into(),
                lock,
                maker,
                levels: levels.into_iter().map(Into::into).collect(),
                decision_at_ms,
                fill_at_ms,
                avg_price_ppm,
                fee_micros,
                shares_filled_micros,
            },
            RecordKind::NoFill { reason } => pm_strategy::account::RecordKind::NoFill {
                reason: static_reason(&reason)?,
            },
            RecordKind::GateReject(item) => {
                pm_strategy::account::RecordKind::GateReject(item.into())
            }
            RecordKind::StaleLeg => pm_strategy::account::RecordKind::StaleLeg,
            RecordKind::MinSize => pm_strategy::account::RecordKind::MinSize,
            RecordKind::FeeMismatch { observed, expected } => {
                pm_strategy::account::RecordKind::FeeMismatch {
                    observed: observed.into(),
                    expected: expected.map(Into::into),
                }
            }
            RecordKind::RegistryRefuse => pm_strategy::account::RecordKind::RegistryRefuse,
            RecordKind::ExecutionViolation {
                order_limit_pips,
                realised_edge_ppm,
            } => pm_strategy::account::RecordKind::ExecutionViolation {
                order_limit_pips,
                realised_edge_ppm,
            },
            RecordKind::WalletFeedMissing => pm_strategy::account::RecordKind::WalletFeedMissing,
            RecordKind::PostOnlyReject { token, price_pips } => {
                pm_strategy::account::RecordKind::PostOnlyReject {
                    token: token.into(),
                    price_pips,
                }
            }
            RecordKind::QueueAdvance {
                token,
                ahead_micros,
                print_at_ms,
            } => pm_strategy::account::RecordKind::QueueAdvance {
                token: token.into(),
                ahead_micros,
                print_at_ms,
            },
            RecordKind::MakerPrintUnconfirmed { count } => {
                pm_strategy::account::RecordKind::MakerPrintUnconfirmed { count }
            }
            RecordKind::StrikeBasis {
                projected_micros,
                gamma_micros,
                abs_basis_micros,
            } => pm_strategy::account::RecordKind::StrikeBasis {
                projected_micros,
                gamma_micros,
                abs_basis_micros,
            },
            RecordKind::BookCatchup {
                decision_at_ms,
                delay_ms,
            } => pm_strategy::account::RecordKind::BookCatchup {
                decision_at_ms,
                delay_ms,
            },
            RecordKind::PairComplete {
                first_fill_at_ms,
                delay_ms,
            } => pm_strategy::account::RecordKind::PairComplete {
                first_fill_at_ms,
                delay_ms,
            },
            RecordKind::MakerFirstFill { delay_ms } => {
                pm_strategy::account::RecordKind::MakerFirstFill { delay_ms }
            }
            RecordKind::Merge {
                shares_micros,
                pnl_micros,
                accounting_only,
            } => pm_strategy::account::RecordKind::Merge {
                shares_micros,
                pnl_micros,
                accounting_only,
            },
            RecordKind::QuoteVisible {
                token,
                price_pips,
                shares_micros,
                ahead_micros,
                q_own_only,
            } => pm_strategy::account::RecordKind::QuoteVisible {
                token: token.into(),
                price_pips,
                shares_micros,
                ahead_micros,
                q_own_only,
            },
            RecordKind::QuoteCancel { token, reason } => {
                pm_strategy::account::RecordKind::QuoteCancel {
                    token: token.into(),
                    reason: static_reason(&reason)?,
                }
            }
            RecordKind::Settle {
                up_won,
                payoff_micros,
                pnl_micros,
                single_leg_pnl_micros,
                edge_ppm,
            } => pm_strategy::account::RecordKind::Settle {
                up_won,
                payoff_micros,
                pnl_micros,
                single_leg_pnl_micros,
                edge_ppm,
            },
            RecordKind::Status { status, reason } => pm_strategy::account::RecordKind::Status {
                status: status.into_core()?,
                reason: static_reason(&reason)?,
            },
        })
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fill {
    pub token: OutcomeId,
    pub price_pips: u32,
    pub shares_micros: i64,
    pub cost_micros: i64,
    pub fee_micros: i64,
    pub edge_ppm: Option<i64>,
    pub gate_pass: bool,
}
impl From<pm_strategy::fill::Fill> for Fill {
    fn from(value: pm_strategy::fill::Fill) -> Self {
        let pm_strategy::fill::Fill {
            token,
            price_pips,
            shares_micros,
            cost_micros,
            fee_micros,
            edge_ppm,
            gate_pass,
        } = value;
        Fill {
            token: token.into(),
            price_pips,
            shares_micros,
            cost_micros,
            fee_micros,
            edge_ppm,
            gate_pass,
        }
    }
}
impl From<Fill> for pm_strategy::fill::Fill {
    fn from(value: Fill) -> Self {
        let Fill {
            token,
            price_pips,
            shares_micros,
            cost_micros,
            fee_micros,
            edge_ppm,
            gate_pass,
        } = value;
        pm_strategy::fill::Fill {
            token: token.into(),
            price_pips,
            shares_micros,
            cost_micros,
            fee_micros,
            edge_ppm,
            gate_pass,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateFailure {
    pub price_pips: u32,
    pub edge_ppm: Option<i64>,
}
impl From<pm_strategy::fill::GateFailure> for GateFailure {
    fn from(value: pm_strategy::fill::GateFailure) -> Self {
        let pm_strategy::fill::GateFailure {
            price_pips,
            edge_ppm,
        } = value;
        GateFailure {
            price_pips,
            edge_ppm,
        }
    }
}
impl From<GateFailure> for pm_strategy::fill::GateFailure {
    fn from(value: GateFailure) -> Self {
        let GateFailure {
            price_pips,
            edge_ppm,
        } = value;
        pm_strategy::fill::GateFailure {
            price_pips,
            edge_ppm,
        }
    }
}
fn static_reason(value: &str) -> Option<&'static str> {
    macro_rules! known {
        ($($reason:literal),*) => { match value { $($reason => Some($reason),)* _ => None } };
    }
    known!(
        "restart_gap",
        "invariant",
        "resolved",
        "feed_gap",
        "coverage_or_resolution",
        "drawdown",
        "no_snapshot",
        "complement_stale",
        "queue_unknown",
        "no_decision_book",
        "realised_gate",
        "dust",
        "replace_or_cancel",
        "drawdown_throttle",
        "drawdown_recovered",
        "paper_stop"
    )
}
