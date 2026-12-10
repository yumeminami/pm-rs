//! PositionManager AutoRedeemer batches contain multiple wallets, often holding
//! the same position. Bind each wallet transfer to its own completed conversion.
use super::*;

pub(crate) const AUTO_REDEEMER: &str = "0xa1200000d0002264c9a1698e001292d00e1b00af";
/// Redemption(address indexed from, uint256 indexed positionId, uint256 payout)
pub(crate) const AUTO_REDEMPTION: &str =
    "0xeebddeddf4ae1ee54a48517af27958e7666d69c7ba2e3e7c2b0ff87ef5f4491e";

pub(super) fn has_wallet_event(logs: &[Log], wallet: [u8; 20]) -> Result<bool> {
    for log in logs {
        if log.address.eq_ignore_ascii_case(AUTO_REDEEMER)
            && topic(log, 0)? == AUTO_REDEMPTION
            && address(topic(log, 1)?)? == wallet
        {
            return Ok(true);
        }
    }
    Ok(false)
}

struct Transfer {
    instrument: [u8; 32],
    shares: i64,
    burned: bool,
    module_payout: Option<i64>,
    received: i64,
}

pub(super) fn normalize(
    logs: &[Log],
    tx: [u8; 32],
    block_number: u64,
    block_hash: [u8; 32],
    expected: &ExpectedRedemption<'_>,
) -> Result<ConfirmedRedemption> {
    let auto = bytes(AUTO_REDEEMER)?;
    let mut sorted = logs
        .iter()
        .map(|log| Ok((quantity(&log.log_index)?, log)))
        .collect::<Result<Vec<_>>>()?;
    sorted.sort_by_key(|(index, _)| *index);
    let mut active: Option<Transfer> = None;
    let mut converted = BTreeMap::new();
    let mut indices = Vec::new();
    let mut cash = 0;
    for (index, log) in sorted {
        let emitter = bytes::<20>(&log.address)?;
        let event = log.topics.first().map(String::as_str);
        if emitter == bytes(POSITION_MANAGER)? && matches!(event, Some(SINGLE | BATCH)) {
            let (from, to) = (address(topic(log, 2)?)?, address(topic(log, 3)?)?);
            if from == expected.wallet || to == expected.wallet {
                require(
                    active.is_none()
                        && from == expected.wallet
                        && event == Some(SINGLE)
                        && address(topic(log, 1)?)? == auto,
                    "unexpected wallet position movement",
                )?;
                let [(instrument, shares)] = positions(log)?
                    .as_slice()
                    .try_into()
                    .map_err(|_| Error::Field("auto redemption position count"))?;
                require(
                    shares > 0
                        && expected.instruments.iter().any(|i| i.bytes() == instrument)
                        && to == module(instrument)?,
                    "auto redemption outgoing position",
                )?;
                active = Some(Transfer {
                    instrument,
                    shares,
                    burned: false,
                    module_payout: None,
                    received: 0,
                });
            } else if let Some(t) = active.as_mut() {
                let m = module(t.instrument)?;
                require(
                    !t.burned
                        && from == m
                        && to == [0; 20]
                        && address(topic(log, 1)?)? == m
                        && positions(log)? == [(t.instrument, t.shares)],
                    "auto redemption burn",
                )?;
                t.burned = true;
            } else {
                continue;
            }
        } else if emitter == bytes(PUSD_TOKEN)? && event == Some(TRANSFER) {
            let (from, to) = (address(topic(log, 1)?)?, address(topic(log, 2)?)?);
            if from != expected.wallet && to != expected.wallet {
                continue;
            }
            let t = active
                .as_mut()
                .ok_or(Error::Field("unexpected wallet cash movement"))?;
            let d = data(log)?;
            require(
                from == auto && to == expected.wallet && log.topics.len() == 3 && d.len() == 32,
                "auto redemption cash transfer",
            )?;
            t.received = add(t.received, integer(word(&d, 0)?)?)?;
        } else if [bytes::<20>(BINARY)?, bytes::<20>(NEG_RISK)?].contains(&emitter)
            && event == Some(REDEEMED)
        {
            require(
                address(topic(log, 3)?)? != expected.wallet,
                "mixed direct and automatic redemption",
            )?;
            let Some(t) = active.as_mut() else { continue };
            let d = data(log)?;
            require(
                t.burned
                    && t.module_payout.is_none()
                    && emitter == module(t.instrument)?
                    && log.topics.len() == 4
                    && address(topic(log, 1)?)? == auto
                    && bytes::<32>(topic(log, 2)?)? == t.instrument
                    && address(topic(log, 3)?)? == auto
                    && d.len() == 64
                    && integer(word(&d, 0)?)? == t.shares,
                "auto redemption module proof",
            )?;
            t.module_payout = Some(integer(word(&d, 1)?)?);
        } else if emitter == auto && event == Some(AUTO_REDEMPTION) {
            if address(topic(log, 1)?)? != expected.wallet {
                require(active.is_none(), "interleaved automatic redemption")?;
                continue;
            }
            let t = active
                .take()
                .ok_or(Error::Field("missing outgoing position"))?;
            let d = data(log)?;
            require(
                d.len() == 32
                    && log.topics.len() == 3
                    && bytes::<32>(topic(log, 2)?)? == t.instrument
                    && t.module_payout == Some(t.received)
                    && integer(word(&d, 0)?)? == t.received
                    && t.received <= t.shares,
                "auto redemption payout differs",
            )?;
            cash = add(cash, t.received)?;
            require(
                converted
                    .insert(
                        t.instrument,
                        ConvertedPosition {
                            instrument: t.instrument,
                            shares_micros: t.shares,
                            cash_micros: t.received,
                        },
                    )
                    .is_none(),
                "duplicate auto redemption position",
            )?;
        } else {
            continue;
        }
        indices.push(index);
    }
    require(
        active.is_none() && !converted.is_empty(),
        "incomplete automatic redemption",
    )?;
    Ok(ConfirmedRedemption {
        automatic: true,
        transaction: tx,
        block_number,
        block_hash,
        cash_micros: cash,
        log_indices: indices,
        positions: converted.into_values().collect(),
    })
}
