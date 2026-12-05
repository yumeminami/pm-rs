//! One Paper owner consumes OKX public prints as they arrive on the stream.
use super::{
    apply, feeds, market_input, next_settlement, publish, quote, record_settlement,
    resolution_market, trade_input, Cursor, EvidenceInput, Market, Owner, Result, Settings,
    Snapshot, STALE_MS,
};
use pm_feeds::outcome_venues::{OkxEvent, OkxPaperStream, Resolution};
use std::{
    thread::{self, JoinHandle},
    time::Duration,
};

const POLL: Duration = Duration::from_millis(150);
const RETRY: Duration = Duration::from_secs(1);

#[derive(Default)]
struct SettlementFetch {
    cursor: Option<u64>,
    next_ms: u64,
    request: Option<JoinHandle<Option<(Market, Resolution)>>>,
}

impl SettlementFetch {
    fn step(&mut self, owner: &mut Owner, at: u64) -> Result<()> {
        if self.request.as_ref().is_some_and(JoinHandle::is_finished) {
            if let Some((market, result)) = self
                .request
                .take()
                .and_then(|job| job.join().ok().flatten())
            {
                record_settlement(owner, market, result, at)?;
            }
        }
        if self.request.is_none() && at >= self.next_ms {
            self.next_ms = at.saturating_add(1_000);
            if let Some(market) = next_settlement(owner, &mut self.cursor, at) {
                let instrument = resolution_market(&market)?;
                self.request = Some(
                    thread::Builder::new()
                        .name("okx-paper-settlement".into())
                        .spawn(move || {
                            feeds::resolution(
                                &instrument,
                                std::env::var_os("OKX_PUBLIC_PROXY").as_deref(),
                            )
                            .ok()
                            .flatten()
                            .map(|result| (market, result))
                        })?,
                );
            }
        }
        Ok(())
    }
}

fn executable(snap: &Snapshot, at: u64) -> bool {
    snap.market
        .starts_at_ms
        .is_some_and(|start| (start..snap.market.expires_at_ms).contains(&at))
        && at
            .checked_sub(snap.book_at_ms)
            .is_some_and(|age| age <= STALE_MS)
        && !snap.up.bids.is_empty()
        && !snap.up.asks.is_empty()
}

fn session(
    owner: &mut Owner,
    settings: &Settings,
    cursor: &mut Cursor,
    settlements: &mut SettlementFetch,
    mut stream: OkxPaperStream,
) -> Result<()> {
    let market = super::ExternalMarket::bind(stream.market(), settings.settlement_fee_ppm)?;
    let end = market.end_ms()?;
    let mut book: Option<Box<Snapshot>> = None;
    let mut next_quote_at = 0;
    let mut last_status = 0;
    loop {
        owner.stop.check()?;
        let at = feeds::now_ms()?;
        if at >= end {
            break;
        }
        settlements.step(owner, at)?;
        let event = match stream.next_event(POLL) {
            Ok(event) => event,
            Err(error) => {
                eprintln!("OKX Paper public stream reconnecting: {error:?}");
                break;
            }
        };
        let at = feeds::now_ms()?;
        if at >= end {
            break;
        }
        if book.as_ref().is_some_and(|snap| !executable(snap, at)) {
            cursor.gap(owner, at)?;
            book = None;
        }
        match event {
            Some(OkxEvent::Book(snapshot)) => {
                if executable(&snapshot, at)
                    && book
                        .as_ref()
                        .is_none_or(|old| old.book_at_ms <= snapshot.book_at_ms)
                {
                    book = cursor
                        .evidence(owner, &snapshot, market.clone(), Vec::new(), at)?
                        .then_some(snapshot);
                } else if !executable(&snapshot, at) {
                    cursor.gap(owner, at)?;
                    book = None;
                }
            }
            Some(OkxEvent::Trades(rows)) => {
                if rows.last().is_some_and(|trade| trade.at_ms > at) {
                    cursor.gap(owner, at)?;
                    book = None;
                } else if book.is_some() {
                    let mut events = Vec::new();
                    for trade in rows {
                        if let Some(event) = trade_input(&market, trade, at)? {
                            events.push(event);
                        }
                    }
                    apply(owner, events)?;
                }
            }
            None => {}
        }
        if let Some(snap) = book.as_ref().filter(|_| at >= next_quote_at) {
            if owner
                .state
                .account
                .orders()
                .values()
                .any(|row| !row.terminal())
            {
                apply(owner, vec![market_input(at, EvidenceInput::Clock)])?;
            }
            if owner
                .state
                .account
                .orders()
                .values()
                .all(|row| row.terminal())
            {
                let orders = quote(owner, &market, settings, snap, at)?;
                next_quote_at = if orders.is_empty() {
                    at.saturating_add(150)
                } else {
                    at.saturating_add(settings.timing.arrival_ms)
                        .saturating_add(settings.timing.maker_lifetime_ms)
                        .saturating_add(settings.timing.cancel_ms)
                };
                apply(owner, orders)?;
            }
        }
        if at.saturating_sub(last_status) >= 1_000 {
            let (status, detail) = if book.is_some() {
                ("running", "market_mid_maker")
            } else {
                ("observing", "stale_or_inactive_book")
            };
            publish(owner, settings, status, detail, cursor.market.as_ref())?;
            last_status = at;
        }
    }
    cursor.gap(owner, feeds::now_ms()?)
}

pub(super) fn serve(owner: &mut Owner, settings: &Settings) -> Result<String> {
    let mut cursor = Cursor::default();
    let mut settlements = SettlementFetch::default();
    eprintln!("OKX Paper market data: public books5 and trades-all WebSockets");
    loop {
        owner.stop.check()?;
        settlements.step(owner, feeds::now_ms()?)?;
        publish(
            owner,
            settings,
            "observing",
            "market_unavailable",
            cursor.market.as_ref(),
        )?;
        match feeds::discover_okx(std::env::var_os("OKX_PUBLIC_PROXY").as_deref()) {
            Ok(Some(market)) if market.threshold.is_some() => match OkxPaperStream::connect(
                market,
                std::env::var_os("OKX_PUBLIC_PROXY").as_deref(),
            ) {
                Ok(stream) => session(owner, settings, &mut cursor, &mut settlements, stream)?,
                Err(error) => eprintln!("OKX Paper public stream unavailable: {error:?}"),
            },
            Ok(_) => {}
            Err(error) => eprintln!("OKX Paper instrument discovery unavailable: {error:?}"),
        }
        thread::sleep(RETRY);
    }
}
