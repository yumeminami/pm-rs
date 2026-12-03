//! Inspect the Rust source equivalent of the deployed Python spot feed.
use crate::{Error, Result};
use pm_feeds::{BinanceHistory, BinanceSymbol};
use serde_json::json;

pub(super) fn run(args: &[&str]) -> Result<String> {
    let symbol = match args {
        ["BTCUSDT"] => BinanceSymbol::BtcUsdt,
        ["ETHUSDT"] => BinanceSymbol::EthUsdt,
        _ => return Err(Error::Invalid("paper-binance-input BTCUSDT|ETHUSDT")),
    };
    let now_ms = pm_venue::wall_time_ns()?
        .checked_div(1_000_000)
        .unwrap_or_default();
    let mut history = BinanceHistory::new(symbol);
    history.refresh(now_ms)?;
    Ok(serde_json::to_string(
        &json!({"symbol":symbol.name(),"spot_count":history.spot().len(),
        "twap_count":history.twap().len(),"latest_closed_spot":history.spot().back(),
        "latest_twap_60s":history.twap().back(),"observed_at_ms":now_ms}),
    )?)
}
