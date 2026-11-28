//! Two public GETs through the service's real transport; no account or order APIs.
use pm_feeds::{
    discover_market, parse_market_resolution, parse_resolution, LifecycleClient, LifecycleRequest,
};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

fn now_ms() -> Result<u64, Box<dyn std::error::Error>> {
    Ok(u64::try_from(
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis(),
    )?)
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().collect();
    if !(2..=3).contains(&args.len()) {
        return Err(
            "usage: lifecycle_probe btc-updown-5m-<aligned epoch seconds> [http://127.0.0.1:port]"
                .into(),
        );
    }
    let slug = args.get(1).ok_or("missing slug")?;
    let gamma = "https://gamma-api.polymarket.com";
    let data = "https://data-api.polymarket.com";
    let proxy = args.get(2).map(String::as_str);
    let client = LifecycleClient::with_proxy(gamma, data, proxy)?;
    let started_ms = now_ms()?;
    let elapsed = Instant::now();
    let discovery = client.read(LifecycleRequest::Discover { slug: slug.clone() })?;
    let discovery_received_ms = now_ms()?;
    if discovery.status != 200 || discovery.fault.is_some() {
        return Err(format!("public discovery failed: {:?}", discovery.fault).into());
    }
    let market = discover_market(discovery.body.as_bytes(), gamma, slug)?;
    let reply = client.read(LifecycleRequest::Resolve {
        condition: market.condition,
    })?;
    let received_ms = now_ms()?;
    let result = if reply.status == 200 && reply.fault.is_none() {
        parse_market_resolution(reply.body.as_bytes(), &market)
    } else {
        Err(pm_feeds::Error::Transport("public resolution failed"))
    };
    let legacy = parse_resolution(reply.body.as_bytes(), market.condition);
    let output = serde_json::json!({
        "schema": "public-lifecycle-probe-1", "gamma_origin": gamma, "data_origin": data,
        "started_ms": started_ms, "elapsed_ms": u64::try_from(elapsed.elapsed().as_millis())?,
        "discovery_received_ms": discovery_received_ms, "received_ms": received_ms,
        "discovery_sha256": hex::encode(pm_codec::sha256(discovery.body.as_bytes())),
        "resolution_sha256": hex::encode(pm_codec::sha256(reply.body.as_bytes())),
        "discovery": discovery, "reply": reply, "metadata": market,
        "resolution": result.as_ref().ok().and_then(|v| v.as_ref()),
        "fault": result.as_ref().err().map(ToString::to_string),
        "legacy_fault": legacy.err().map(|e| e.to_string()),
        "transport": "LifecycleClient verified TLS; no credentials or redirects",
        "explicit_proxy": proxy,
        "live_orders": false, "chain_finality_proved": false
    });
    println!("{}", serde_json::to_string_pretty(&output)?);
    result?;
    Ok(())
}
