//! Production BTC5 startup preflight. This command only reads the venue/chain.
use super::*;
use crate::strategy_runtime::{config, lifecycle::WvmBtc5};
use pm_feeds::{LifecycleClient, LifecycleRequest};
use pm_types::InstrumentId;
use serde_json::{json, Value};
use std::{
    io::Write,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
};

const CLOB: &str = "https://clob.polymarket.com";
const GAMMA: &str = "https://gamma-api.polymarket.com";
const DATA: &str = "https://data-api.polymarket.com";
const BOOKS: &str = "wss://ws-subscriptions-clob.polymarket.com/ws/market";
// Leave one cent of the authorized $50 outside this pilot for historical risk.
pub(super) const BUDGET_MICROS: i64 = 49_990_000;
pub(super) const WINDOW_LOSS_MICROS: i64 = 7_500_000;
pub(super) const TAKE_PROFIT_MICROS: i64 = 15_000_000;
pub(super) const PARAMETER_REF: &str = "dual-mm-btc5-rust-eight-carry-v1";
pub(super) const WINDOW_COUNT: u64 = 8;

pub(super) fn pilot_end(start: u64) -> Result<u64> {
    start
        .checked_add(WINDOW_COUNT * 300)
        .ok_or(Error::Invalid("BTC5 pilot end time overflow"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pilot_admits_eight_complete_windows() {
        let start = 1_796_295_300;
        let end = pilot_end(start).unwrap();
        assert_eq!(end, start + 2_400);
        assert!((start..end).contains(&(start + 7 * 300)));
        assert!(!(start..end).contains(&(start + 8 * 300)));
        assert!(pilot_end(u64::MAX).is_err());
    }
}

fn variable(key: &'static str) -> Result<String> {
    std::env::var(key).map_err(|_| Error::Invalid(key))
}

fn future_start(now: u64) -> Result<u64> {
    now.checked_add(45)
        .and_then(|n| (n / 300).checked_add(1))
        .and_then(|n| n.checked_mul(300))
        .ok_or(Error::Invalid("BTC5 start time overflow"))
}

fn private_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn private_json(path: &Path, contents: &Value) -> Result<()> {
    private_file(path, &serde_json::to_vec(contents)?)
}

fn future_tokens(start: u64) -> Result<[InstrumentId; 2]> {
    let reader = LifecycleClient::new(GAMMA, DATA)?;
    let slug = format!("btc-updown-5m-{start}");
    let reply = reader.read(LifecycleRequest::Discover { slug: slug.clone() })?;
    require(
        reply.status == 200 && reply.fault.is_none(),
        "BTC5 upcoming market lookup unavailable",
    )?;
    let market = pm_feeds::discover_market(reply.body.as_bytes(), GAMMA, &slug)?;
    require(
        market.route == pm_feeds::Route::PositionManager
            && market.active
            && market.accepting
            && !market.closed,
        "BTC5 upcoming market is not accepting orders",
    )?;
    let [a, b] = market.instruments.as_slice() else {
        return Err(Error::Invalid("BTC5 upcoming token identities"));
    };
    Ok([InstrumentId::new(*a)?, InstrumentId::new(*b)?])
}

fn balance(
    rpc: &pm_venue::BalanceRpc,
    maker: [u8; 20],
    token: InstrumentId,
) -> Result<pm_venue::BalanceSample> {
    let facts = rpc.read(maker, token);
    match pm_venue::verify_balances(&facts, rpc.binding(), maker, token)? {
        pm_venue::BalanceOutcome::Reading(data) => Ok(data),
        pm_venue::BalanceOutcome::Fault(fault) => {
            eprintln!("BTC5 preflight: finalized Polygon balance evidence failed ({fault:?})");
            Err(Error::Invalid(
                "two Polygon providers did not verify the BTC5 wallet balance",
            ))
        }
    }
}

pub(super) fn prepare(dir: &Path) -> Result<String> {
    prepare_for(dir, None)
}

pub(super) fn prepare_wvm(dir: &Path, profile: &Path) -> Result<String> {
    let pilot: WvmBtc5 = serde_json::from_slice(&read_input(profile)?)?;
    pilot.check()?;
    let region = pm_venue::polymarket_api_region()?;
    eprintln!(
        "WVM public region check {}",
        serde_json::to_string(&region)?
    );
    prepare_for(dir, Some(pilot))
}

pub(super) fn check_wvm_access() -> Result<String> {
    let region = pm_venue::polymarket_api_region()?;
    let access = read_access()?;
    Ok(json!({
        "region":region, "closed_only":false, "wallet_open_orders":0,
        "funded_upcoming_market":true, "upcoming_market_start_s":access.start
    })
    .to_string())
}

struct Access {
    key: zeroize::Zeroizing<String>,
    api: zeroize::Zeroizing<Vec<u8>>,
    identity: Value,
    providers: [String; 2],
    start: u64,
    cash_micros: i64,
}

fn read_access() -> Result<Access> {
    let key = zeroize::Zeroizing::new(variable("PK")?);
    let signer = crate::identity::read_signer(&mut key.as_bytes())?;
    let maker = variable("BROWSER_ADDRESS")?;
    let identity = json!({"protocol_version":3,"chain_id":137,"exchange":pm_venue::EXCHANGE_V3,"signature_type":3,
        "maker":maker,"signer":format!("0x{}",hex::encode(signer.address()?))});
    let account = crate::identity::Identity::from_json(&serde_json::to_vec(&identity)?)?;
    let api = zeroize::Zeroizing::new(pm_venue::derive_clob_credentials(
        &signer,
        transport::timestamp()?,
    )?);
    let client = pm_venue::ClobClient::new(CLOB, pm_venue::ApiCredentials::from_json(&api)?)?;
    client.require_opening_enabled(transport::timestamp()?)?;
    clob_test::check_empty_venue(Transport::Authenticated(&client), transport::timestamp()?)?;
    eprintln!("BTC5 preflight: wallet credentials verified and CLOB has zero open orders");
    let providers = [variable("POLYGON_RPC")?, variable("POLYGON_RPC_SECONDARY")?];
    let rpc = pm_venue::BalanceRpc::for_positions(&providers, account.positions()?)?;
    let start = future_start(transport::timestamp()?)?;
    let [up, down] = future_tokens(start)?;
    let up = balance(&rpc, account.maker, up)?;
    let down = balance(&rpc, account.maker, down)?;
    require(
        up.cash_micros == down.cash_micros
            && up.cash_micros >= 5_000_000
            && up.share_micros == 0
            && down.share_micros == 0,
        "BTC5 wallet cash changed, insufficient collateral, or the upcoming round already has inventory",
    )?;
    Ok(Access {
        key,
        api,
        identity,
        providers,
        start,
        cash_micros: up.cash_micros,
    })
}

fn prepare_for(dir: &Path, wvm: Option<WvmBtc5>) -> Result<String> {
    let directory = fs::symlink_metadata(dir)?;
    require(
        directory.is_dir()
            && directory.permissions().mode() & 0o077 == 0
            && fs::read_dir(dir)?.next().is_none(),
        "BTC5 preflight requires an empty private runtime directory",
    )?;
    let Access {
        key,
        api,
        identity,
        providers,
        start,
        cash_micros,
    } = read_access()?;
    let mut strategy = json!({"paired_version":1,"policy":"r4-local-fixed-v1","parameter_ref":PARAMETER_REF,
        "cash_micros":cash_micros,"optimistic":false,"markets":[],"params":{
            "shrink_ppt":750_000_000_000_u64,"delta_ppt":24_000_000_000_u64,"maker_edge_ppt":0,"taker_edge_ppt":0,
            "fee_rate_ppt":50_000_000_000_u64,"base_qty_micros":30_000_000,"market_net_micros":40_000_000,
            "market_cost_micros":BUDGET_MICROS,"total_net_micros":40_000_000,"total_cost_micros":BUDGET_MICROS}});
    let mut sources = json!({"version":1,"markets":[],"shared_btc5_books":true,"cycle":{"gamma_origin":GAMMA,"data_origin":DATA,"market_endpoint":BOOKS,
        "btc5_fixed_cent_grid":true,
        "quote_delay_s":0,"quote_cutoff_s":10,"settlement_delay_ms":1000,"btc5_trial_start_s":start,
        "dual_mm_btc5":{"window_loss_micros":WINDOW_LOSS_MICROS,"cumulative_loss_micros":BUDGET_MICROS,
            "take_profit_micros":TAKE_PROFIT_MICROS,"fee_rate_ppm":50_000,"admit_partial_gtc_matches":true}}});
    let (end, window_count, total_cost_micros) = if let Some(wvm) = wvm {
        strategy = serde_json::to_value(config::Config {
            paired_version: 1,
            policy: "wvm-btc5-v1".into(),
            parameter_ref: WvmBtc5::PARAMETER_REF.into(),
            cash_micros,
            optimistic: false,
            markets: Vec::new(),
            params: wvm.params(),
        })?;
        sources["cycle"] = json!({
            "gamma_origin":GAMMA,"data_origin":DATA,"market_endpoint":BOOKS,
            "btc5_fixed_cent_grid":true,"wvm_safe_order_salt":true,"wvm_proven_post_rejections":true,"wvm_presign_slots":true,
            "quote_delay_s":0,"quote_cutoff_s":30,
            "settlement_delay_ms":1000,"btc5_trial_start_s":start,"wvm_btc5":wvm
        });
        let end = start
            .checked_add(wvm.window_count.saturating_mul(300))
            .ok_or(Error::Invalid("WVM pilot end time"))?;
        (end, wvm.window_count, wvm.total_cost_micros)
    } else {
        (pilot_end(start)?, WINDOW_COUNT, BUDGET_MICROS)
    };
    let service = json!({"version":1,"socket":"control.sock","poll_ms":100,"transport":{"kind":"clob","config":"clob.json"},
        "maintenance":{"version":1,"providers":providers,"parallel_authorizations":true,"market_retirement":true,"balances_ms":25000,"balance_confirmation_ms":1200,"authorizations_ms":1200,"discovery_ms":8000,"receipt_ms":200},
        "strategy_sources":sources});
    private_json(&dir.join("identity.json"), &identity)?;
    private_json(&dir.join("strategy.json"), &strategy)?;
    private_json(&dir.join("sources.json"), &sources)?;
    private_json(&dir.join("service.json"), &service)?;
    private_json(
        &dir.join("clob.json"),
        &json!({"endpoint":CLOB,"credentials_file":"clob-api.json"}),
    )?;
    private_file(&dir.join("clob-api.json"), &api)?;
    private_file(&dir.join("pm-signing-key"), key.as_bytes())?;
    Ok(
        json!({"btc5_preflight":"checked","start_s":start,"end_s":end,"window_count":window_count,
        "cash_micros":cash_micros,"pilot_budget_micros":total_cost_micros,"wallet_open_orders":0})
        .to_string(),
    )
}
