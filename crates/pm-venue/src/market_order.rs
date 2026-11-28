//! The venue checks policy against the same order that its wire verifier checks.
use crate::{require, Error, ExpectedSignedOrder, Result};
use pm_journal::PreparedReceipt;
use pm_types::{Intent, MarketMeta, Side};

#[derive(Clone, Copy, Debug)]
pub struct MarketOrder {
    pub intent: Intent,
    pub metadata: MarketMeta,
}
impl MarketOrder {
    pub(crate) fn check(
        &self,
        receipt: &PreparedReceipt,
        expected: &ExpectedSignedOrder,
        bounds: pm_clock::Bounds,
    ) -> Result<()> {
        let intent = self.intent;
        pm_oms::check_market(intent, self.metadata, bounds)
            .map_err(|_| Error::Field("venue market LocalPolicy"))?;
        let (maker, taker) =
            pm_oms::intent_amounts(intent).map_err(|_| Error::Field("venue market amounts"))?;
        let maker = pm_sign::word(&maker.micros().to_be_bytes())
            .map_err(|_| Error::Field("venue market maker amount"))?;
        let taker = pm_sign::word(&taker.micros().to_be_bytes())
            .map_err(|_| Error::Field("venue market taker amount"))?;
        require(
            intent.id() == receipt.intent_id()
                && intent.order_type() == receipt.order_type()
                && intent.expiration() == receipt.expiration()
                && intent.instrument().bytes() == expected.order.token_id
                && u8::from(intent.side() == Side::Sell) == expected.order.side
                && maker == expected.order.maker_amount
                && taker == expected.order.taker_amount,
            "venue market/order binding",
        )?;
        require(
            intent.budget() == expected.buy_budget,
            "venue market/budget binding",
        )
    }
}

#[cfg(test)]
#[path = "market_order_tests.rs"]
mod tests;
