//! Commit and send two prepared Maker orders as one authenticated request.
use super::*;
use pm_journal::{PreparedReceipt, PrivatePrepared};
use pm_risk::Reservation;
use pm_venue::{BatchLeg, ExpectedSignedOrder, MarketOrder};

struct PreparedLeg {
    input: Input,
    market: MarketOrder,
    expected: ExpectedSignedOrder,
    reservation: Reservation,
    prepared: PrivatePrepared,
}

#[derive(serde::Serialize)]
pub(super) struct PairTiming {
    before_post_ms: u64,
    post_ms: u64,
    record_replies_ms: u64,
    stages: PairStages,
}

#[derive(Clone, Copy, Default, serde::Serialize)]
pub(in crate::engine) struct PairStages {
    pub plan_age_at_sign_ms: Option<u64>,
    pub prechecks_us: Option<u64>,
    pub signing_us: Option<u64>,
    pub post_sign_checks_us: Option<u64>,
    pub journal_and_permits_us: Option<u64>,
    pub post_us: Option<u64>,
    pub http_us: Option<u64>,
    pub replies_us: Option<u64>,
    pub statuses: Option<[u16; 2]>,
}

fn micros(duration: Duration) -> u64 {
    u64::try_from(duration.as_micros()).unwrap_or(u64::MAX)
}

impl Engine {
    fn prepare_btc5_leg(
        &self,
        input: Input,
        (body, hash, sig): crate::identity::SignedWire,
        now: u64,
    ) -> Result<PreparedLeg> {
        self.automation_send_gate(&input)?;
        let intent = input.intent()?;
        let metadata = self
            .account
            .cycle_metadata(intent.instrument(), now)?
            .ok_or(Error::Invalid("automation cycle metadata held"))?;
        let reservation = self.account.reserve(&input)?;
        let expected = ExpectedSignedOrder {
            post_only: input.post_only,
            buy_budget: None,
            order: wire::order(&input, &self.account.identity)?,
            domain: self.account.identity.domain(),
            authorizer: self.account.identity.signer,
            wallet_signer: self.account.identity.wallet_signer,
        };
        self.account.unique_hash(&hash)?;
        let prepared =
            PrivatePrepared::from_submission(input.submission()?, &reservation, body, hash, sig)?;
        Ok(PreparedLeg {
            input,
            market: MarketOrder { intent, metadata },
            expected,
            reservation,
            prepared,
        })
    }

    pub(super) fn place_btc5_pair(
        &mut self,
        transport: Transport<'_>,
        pair: [Input; 2],
        live_gate: &dyn Fn() -> Result<()>,
    ) -> Result<PairTiming> {
        let started = Instant::now();
        #[cfg(unix)]
        let ids = [pair[0].id, pair[1].id];
        let mut stages = PairStages::default();
        let result = self.place_btc5_pair_inner(transport, pair, live_gate, started, &mut stages);
        #[cfg(unix)]
        if let Some(log) = self.btc5_pilot.as_ref().and_then(|p| p.event_log.as_ref()) {
            log.pair(
                ids,
                stages,
                micros(started.elapsed()),
                result.as_ref().err(),
            );
        }
        result
    }

    fn place_btc5_pair_inner(
        &mut self,
        transport: Transport<'_>,
        [up, down]: [Input; 2],
        live_gate: &dyn Fn() -> Result<()>,
        started: Instant,
        stages: &mut PairStages,
    ) -> Result<PairTiming> {
        live_gate()?;
        let Transport::Authenticated(client) = transport else {
            return Err(Error::Invalid("BTC5 batch needs authenticated CLOB"));
        };
        transport.validate(&self.account.opening)?;
        self.automatic_placement_route(transport)?;
        self.stop.check()?;
        require(
            self.service_active
                && self
                    .account
                    .runtime
                    .as_ref()
                    .is_some_and(|r| !r.paused && !r.cancel_all)
                && !self.placement_hold
                && !self.account.alarm
                && !self.account.financial_pending()
                && self
                    .account
                    .execution
                    .orders()
                    .values()
                    .all(|o| o.state() != pm_oms::OrderState::UnknownHeld),
            "placements held",
        )?;
        self.prepare_order_clock(true)?;
        self.tick_balances()?;
        self.tick_authorizations()?;
        self.check_runtime_clock()?;
        self.check_pilot_order_clock(true)?;
        self.check_market_order(&up)?;
        self.check_market_order(&down)?;
        let now = crate::strategy_runtime::clock::Clock::new(0)?.now()?;
        stages.plan_age_at_sign_ms = now.checked_sub(up.timestamp_ms.min(down.timestamp_ms));
        let signing = Instant::now();
        stages.prechecks_us = Some(micros(signing.duration_since(started)));
        let [up_wire, down_wire] = crate::identity::prepare_pair(
            [up.clone(), down.clone()],
            self.account.identity,
            transport.owner().into(),
        )?;
        let post_sign = Instant::now();
        stages.signing_us = Some(micros(post_sign.duration_since(signing)));
        let up = self.prepare_btc5_leg(up, up_wire, now)?;
        let down = self.prepare_btc5_leg(down, down_wire, now)?;
        require(
            up.prepared.receipt().order_hash() != down.prepared.receipt().order_hash(),
            "duplicate BTC5 pair hash",
        )?;
        self.tick_balances()?;
        self.tick_authorizations()?;
        self.check_runtime_clock()?;
        self.check_pilot_order_clock(true)?;
        for leg in [&up, &down] {
            self.automation_send_gate(&leg.input)?;
            self.account.reserve(&leg.input)?;
        }
        self.automatic_placement_route(transport)?;
        live_gate()?;
        let journaling = Instant::now();
        stages.post_sign_checks_us = Some(micros(journaling.duration_since(post_sign)));
        let mut outbox = self.writer.outbox::<PlaceOrder>();
        let mut queued = Vec::new();
        for leg in [up, down] {
            let receipt: PreparedReceipt = leg.prepared.receipt().clone();
            append(&mut self.writer, 1, &leg.input)?;
            append(&mut self.writer, 2, &leg.input.id)?;
            let pending =
                self.writer
                    .append_private_prepared(0, 0, leg.prepared, &leg.reservation)?;
            let sequence = pending.seq();
            outbox
                .queue(pending)
                .map_err(|_| Error::Invalid("BTC5 pair outbox"))?;
            queued.push((leg.input, sequence, receipt, leg.expected, leg.market));
        }
        checkpoint("before-prepared-commit")?;
        let committed = commit(&mut self.writer)?;
        for (input, sequence, receipt, ..) in &queued {
            self.account
                .prepared(input.clone(), *receipt.order_hash())?;
            self.account
                .execution
                .order_mut(&input.id)
                .ok_or(Error::Invalid("BTC5 prepared leg"))?
                .prepared_request = Some(pm_venue::RequestBinding::prepared(*sequence, receipt));
        }
        checkpoint("after-prepared-commit")?;
        let pairs: [(
            Input,
            u64,
            PreparedReceipt,
            ExpectedSignedOrder,
            MarketOrder,
        ); 2] = queued
            .try_into()
            .map_err(|_| Error::Invalid("BTC5 prepared pair count"))?;
        let [up_permit, down_permit] = outbox
            .release(&committed)
            .map_err(|_| Error::Invalid("BTC5 pair outbox proof"))?
            .try_into()
            .map_err(|_| Error::Invalid("BTC5 pair permit count"))?;
        let [(up, up_seq, up_receipt, up_expected, up_market), (down, down_seq, down_receipt, down_expected, down_market)] =
            &pairs;
        let clock = self
            .time_lease
            .as_ref()
            .ok_or(Error::Invalid("market runtime clock unavailable"))?;
        let posting = Instant::now();
        stages.journal_and_permits_us = Some(micros(posting.duration_since(journaling)));
        let (replies, http_elapsed) = client.post_pair_measured(
            [
                BatchLeg {
                    permit: up_permit,
                    sequence: *up_seq,
                    receipt: up_receipt,
                    expected: up_expected,
                    market: *up_market,
                },
                BatchLeg {
                    permit: down_permit,
                    sequence: *down_seq,
                    receipt: down_receipt,
                    expected: down_expected,
                    market: *down_market,
                },
            ],
            clock,
            &self.stop,
        )?;
        let recording = Instant::now();
        #[cfg(unix)]
        let seen = self.btc5_audit_seen(recording, Some(posting));
        stages.post_us = Some(micros(recording.duration_since(posting)));
        stages.http_us = Some(micros(http_elapsed));
        stages.statuses = Some([replies[0].status, replies[1].status]);
        for (id, reply) in [up.id, down.id].into_iter().zip(replies) {
            self.record_reply_seen(
                transport::reply(id, reply),
                #[cfg(unix)]
                seen,
            )?;
        }
        self.check_runtime_clock()?;
        self.stop.check()?;
        stages.replies_us = Some(micros(recording.elapsed()));
        Ok(PairTiming {
            before_post_ms: millis(posting.duration_since(started))?,
            post_ms: millis(recording.duration_since(posting))?,
            record_replies_ms: millis(recording.elapsed())?,
            stages: *stages,
        })
    }
}
