//! Check public WebSocket handshakes and subscription replies under one deadline.
use crate::{
    spot_stream::{self, Address, Venue},
    stream_config::Endpoint,
    Error, Result,
};
use serde_json::{json, Value};
use std::time::Duration;

pub enum Feed<'a> {
    Spot(Venue),
    Market(&'a str),
    Okx,
}

pub fn websocket(feed: Feed<'_>) -> Result<()> {
    let (address, requests) = match feed {
        Feed::Spot(venue) => (
            Address::new(venue.endpoint(), venue.endpoint())?,
            venue.subscriptions(),
        ),
        Feed::Market(url) => {
            let endpoint = Endpoint::new(url)?;
            (
                Address::new(
                    &endpoint.url,
                    "wss://ws-subscriptions-clob.polymarket.com/ws/market",
                )?,
                Vec::new(),
            )
        }
        Feed::Okx => {
            let url = "wss://ws.okx.com:8443/ws/v5/public";
            (
                Address::new(url, url)?,
                vec![json!({"op":"subscribe","args":[{"channel":"tickers","instId":"BTC-USDT"}]})],
            )
        }
    };
    let runtime = spot_stream::runtime()?;
    let result = runtime.block_on(async {
        tokio::time::timeout(Duration::from_millis(4800), async {
            let mut socket = address.subscribe(requests).await?;
            if matches!(feed, Feed::Market(_)) {
                return Ok(());
            }
            let mut acknowledged = std::collections::BTreeSet::new();
            loop {
                let Some(text) = spot_stream::text(&mut socket).await? else {
                    continue;
                };
                let frame: Value = serde_json::from_str(&text)
                    .map_err(|_| Error::Field("probe subscription JSON"))?;
                let field = |key| frame.get(key).and_then(Value::as_str);
                match feed {
                    Feed::Spot(Venue::Coinbase) if field("type") == Some("subscriptions") => {
                        return Ok(())
                    }
                    Feed::Spot(Venue::Hyperliquid)
                        if field("channel") == Some("subscriptionResponse") =>
                    {
                        if let Some(coin @ ("BTC" | "ETH")) = frame
                            .pointer("/data/subscription/coin")
                            .and_then(Value::as_str)
                        {
                            acknowledged.insert(coin.to_owned());
                            if acknowledged.len() == 2 {
                                return Ok(());
                            }
                        }
                    }
                    Feed::Okx
                        if field("event") == Some("subscribe")
                            && frame.pointer("/arg/channel").and_then(Value::as_str)
                                == Some("tickers")
                            && frame.pointer("/arg/instId").and_then(Value::as_str)
                                == Some("BTC-USDT") =>
                    {
                        return Ok(())
                    }
                    _ if field("type") == Some("error") || field("event") == Some("error") => {
                        return Err(Error::Transport("probe subscription rejected"))
                    }
                    _ => {}
                }
            }
        })
        .await
    });
    runtime.shutdown_background();
    result.map_err(|_| Error::Transport("probe stream timeout"))?
}
