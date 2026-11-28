//! Approved exchange/ledger pairs. No token-based inference or fallback.
//! See docs/EXCHANGE_V3.md for the compatibility and admission contract.
use crate::{receipts::bytes, require, Error, Result};
use pm_types::{OrderType, Side};
use serde::{Deserialize, Serialize};

pub const EXCHANGE_V3: &str = "0xe3333700ca9d93003f00f0f71f8515005f6c00aa";
pub const POSITION_MANAGER: &str = "0x006f54f7f9a22e0000cc2ab60031000000ae9fef";

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PositionLedger {
    #[default]
    Ctf,
    PositionManager,
}
impl PositionLedger {
    pub fn is_ctf(&self) -> bool {
        *self == Self::Ctf
    }
    pub fn for_exchange(exchange: [u8; 20]) -> Result<Self> {
        if exchange == bytes::<20>(crate::CTF_EXCHANGE)?
            || exchange == bytes::<20>(crate::NEG_RISK_EXCHANGE)?
        {
            Ok(Self::Ctf)
        } else if exchange == bytes::<20>(EXCHANGE_V3)? {
            Ok(Self::PositionManager)
        } else {
            Err(Error::Field("unsupported exchange"))
        }
    }
    pub fn domain_version(self) -> u8 {
        match self {
            Self::Ctf => 2,
            Self::PositionManager => 3,
        }
    }
    pub fn balance_version(self) -> u8 {
        match self {
            Self::Ctf => 1,
            Self::PositionManager => 2,
        }
    }
    pub fn contract(self) -> &'static str {
        match self {
            Self::Ctf => crate::CTF_TOKEN,
            Self::PositionManager => POSITION_MANAGER,
        }
    }
    pub fn check_order_kind(self, side: Side, kind: OrderType) -> Result<()> {
        self.check_amount(side, kind, false)
    }
    pub fn check_intent(self, intent: pm_types::Intent) -> Result<()> {
        self.check_amount(
            intent.side(),
            intent.order_type(),
            intent.budget().is_some(),
        )
    }
    pub(crate) fn check_amount(self, side: Side, kind: OrderType, budget: bool) -> Result<()> {
        require(
            budget == (!self.is_ctf() && side == Side::Buy && kind != OrderType::Gtd),
            if budget {
                "collateral-budget/order protocol mismatch"
            } else {
                "ExchangeV3 FAK/FOK BUY requires collateral-budget accounting"
            },
        )
    }
}
