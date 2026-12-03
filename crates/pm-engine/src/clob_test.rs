//! Manual, cash-capped BTC5 maker placements through the existing authenticated owner.
use super::*;
use pm_risk::{Hold, Reservation};
use pm_types::{InstrumentId, OrderType, Side};

#[derive(Clone, Copy)]
pub(super) struct ClobTest {
    pub cash_cap: i64,
    pub submit: bool,
}

impl Engine {
    pub(super) fn check_clob_test_scope(
        &self,
        transport: Transport<'_>,
        input: &Input,
        instrument: InstrumentId,
        cap: i64,
    ) -> Result<()> {
        let Transport::Authenticated(client) = transport else {
            return Err(Error::Invalid("test placement requires authenticated CLOB"));
        };
        let market = self
            .account
            .instrument(instrument)?
            .market
            .as_ref()
            .ok_or(Error::Invalid(
                "test placement requires bound market metadata",
            ))?;
        require(
            client.is_loopback()
                || (client.binding().origin == "https://clob.polymarket.com:443"
                    && market.binding.origin == "https://gamma-api.polymarket.com"),
            "test placement requires matching venue and market origins",
        )?;
        require(
            self.account.clock.is_some(),
            "test placement requires venue clock",
        )?;
        let intent = input.intent()?;
        require(
            cap > 0
                && input.post_only
                && intent.side() == Side::Buy
                && intent.order_type() == OrderType::Gtd
                && intent.budget().is_none(),
            "test placement requires capped post-only GTD buy",
        )?;
        require(
            self.account.runtime.is_none(),
            "test placement requires unmanaged account journal",
        )?;
        require(
            !self.account.execution.orders().contains_key(&input.id)
                && self
                    .account
                    .execution
                    .orders()
                    .values()
                    .all(|order| order.terminal()),
            "test placement requires a fresh id and all previous orders terminal",
        )
    }

    pub(super) fn check_clob_test_funds(
        &self,
        input: &Input,
        instrument: InstrumentId,
        reservation: &Reservation,
        cap: i64,
    ) -> Result<()> {
        let market = self
            .account
            .instrument(instrument)?
            .market
            .as_ref()
            .filter(|market| market.is_btc5())
            .ok_or(Error::Invalid("test placement requires BTC5 metadata"))?;
        let timestamp_ns = input
            .timestamp_ms
            .checked_mul(1_000_000)
            .ok_or(Error::Invalid("test order timestamp overflow"))?;
        let bounds = self
            .time_lease
            .as_ref()
            .ok_or(Error::Invalid("test placement requires clock lease"))?
            .bounds()?;
        require(
            timestamp_ns >= market.meta()?.start_ns && timestamp_ns <= bounds.upper_ns,
            "test order timestamp outside observed market window",
        )?;
        let Hold::Cash(principal) = reservation.held() else {
            return Err(Error::Invalid("test placement requires cash reservation"));
        };
        let commitment = principal
            .micros()
            .checked_add(input.cash_fee_cap)
            .ok_or(Error::Invalid("test cash commitment overflow"))?;
        require(
            commitment <= cap && input.share_fee_cap == 0,
            "test cash commitment exceeds cap",
        )?;
        require(
            self.account
                .authorization_budget_for(instrument)?
                .is_some_and(|funds| funds.cash >= commitment),
            "test placement requires verified funds and allowance",
        )
    }
}

pub(super) fn check_empty_venue(transport: Transport<'_>, timestamp: u64) -> Result<()> {
    let Transport::Authenticated(client) = transport else {
        return Err(Error::Invalid(
            "test open order check requires authenticated CLOB",
        ));
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let query = pm_venue::OpenOrdersQuery::default();
    let page = runtime.block_on(client.open_orders(&query, timestamp));
    runtime.shutdown_background();
    let page = page?;
    require(
        page.orders.is_empty() && page.next_cursor.is_none(),
        "test placement requires no working orders on the venue",
    )
}
