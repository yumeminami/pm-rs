//! Define strategy metadata and cash-blind signals. Accounts validate signals
//! against execution policy. Rejected: strategy-specific balance access.
use crate::{event::*, market::Ctx};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct StrategyId(pub &'static str);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GateMode {
    Enforce,
    ReportOnly,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Style {
    Take,
    Lock,
    Maker,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Tier {
    Control,
    Paper,
    QueueModeled,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StrategySpec {
    pub tier: Tier,
    pub style: Style,
    pub gate: GateMode,
    pub assets: &'static [Asset],
    pub horizon_s: u32,
    pub control: bool,
}

impl StrategySpec {
    pub const fn new(tier: Tier, style: Style, gate: GateMode, assets: &'static [Asset]) -> Self {
        Self {
            tier,
            style,
            gate,
            assets,
            horizon_s: 300,
            control: matches!(tier, Tier::Control),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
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

pub trait Strategy {
    fn id(&self) -> StrategyId;
    fn spec(&self) -> &StrategySpec;
    fn on_book(&mut self, _ctx: &Ctx, _token: OutcomeId) -> Option<Intent> {
        None
    }
    fn on_trade(&mut self, _ctx: &Ctx, _print: &Print) -> Option<Intent> {
        None
    }
    fn on_tick(&mut self, _ctx: &Ctx, _window: WindowId) -> Option<Intent> {
        None
    }
    fn on_window_end(&mut self, _ctx: &Ctx, _window: WindowId) {}
}
