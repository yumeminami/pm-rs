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
    ClassA,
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
        token: TokenId,
        p_model_ppm: Option<u32>,
    },
    Lock {
        up: TokenId,
        down: TokenId,
    },
    Quote {
        token: TokenId,
        price_pips: u32,
    },
    CancelQuote {
        token: TokenId,
    },
}

pub trait Strategy {
    fn id(&self) -> StrategyId;
    fn spec(&self) -> &StrategySpec;
    fn on_book(&mut self, _ctx: &Ctx, _token: TokenId) -> Option<Intent> {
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
