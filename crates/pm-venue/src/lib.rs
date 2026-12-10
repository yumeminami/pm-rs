//! Venue parsing boundaries. Gross execution evidence is not settled money.
//! Parsing is pure; bounded readers acquire receipts and authenticated trades.
//! See docs/ENGINE_SLICE.md, "Execution accounting transition".
#![forbid(unsafe_code)]

mod trades;
pub use trades::{parse_trades, ExpectedOrder, GrossFill, TradePage};
mod asset_discovery;
mod discovery;
pub use asset_discovery::{
    fetch_asset_trades, fetch_market_asset_trades, AssetPage, TradeAllocation,
    ASSET_ALLOCATION_LIMIT,
};
mod market_order;
mod nex;
mod open_orders;
mod order_wire;
pub use market_order::MarketOrder;
pub use nex::{
    check_nex, read_nex_open_orders, read_nex_order, NexCheck, NexRoute, NEX_AMOY_CHAIN_ID,
};
pub use open_orders::{OpenOrder, OpenOrdersPage, OpenOrdersQuery};
mod clob_auth;
mod orders;
pub use clob_auth::derive_clob_credentials;
mod time;
mod time_reader;
mod wallet_signer;
pub use orders::{
    BatchLeg, ClobBinding, ClobClient, Exchange, ExchangeEvidence, ExpectedSignedOrder, Operation,
    PostAuthorization, PostGate, RequestBinding, LOCAL_POST_WITHHELD,
};
pub use time::{wall_time_ns, TimeBinding, TimeFault, TimeLease, TimeObservation, TimePoint};
pub use time_reader::{TimeClient, TimeRead};
pub use wallet_signer::WalletSigner;
mod authorization;
mod authorization_rpc;
mod balances;
pub use authorization::{
    verify_authorizations, AuthorizationBinding, AuthorizationChallenge, AuthorizationContext,
    AuthorizationEvidence, AuthorizationOutcome, AuthorizationReading, ChallengeReceipt,
    NEG_RISK_ADAPTER,
};
pub use authorization_rpc::AuthorizationRpc;
mod clock_stream;
pub use clock_stream::ClockStream as DispatchStream;
mod http;
mod polymarket_region;
pub use polymarket_region::{polymarket_api_region, PolymarketRegion};
mod protocol;
mod receipts;
mod redemptions;
pub use protocol::{PositionLedger, EXCHANGE_V3, POSITION_MANAGER};
pub use redemptions::{
    verify_redemption, ConfirmedRedemption, ConvertedPosition, ExpectedRedemption,
};
mod rpc;
pub use balances::{
    verify_balances, BalanceBinding, BalanceBlock, BalanceEvidence, BalanceOutcome, BalanceRpc,
    BalanceRpcFault, BalanceSample, CTF_TOKEN, PUSD_TOKEN,
};
pub use discovery::{
    fetch_trade_page, fetch_trade_pages, ApiCredentials, DiscoveredTrade, DiscoveryPage,
    TradeStage, TRADE_PAGE_BATCH_LIMIT,
};
pub use receipts::{
    verify_binary_resolution, verify_receipt, ConfirmedReceipt, ExpectedReceipt, ReceiptEvidence,
    ReceiptReading, CTF_EXCHANGE, NEG_RISK_EXCHANGE, ORDER_FILLED_TOPIC,
};
pub use rpc::{discover_auto_redemption, fetch_binary_resolution, fetch_receipt};

#[derive(Debug)]
pub enum Error {
    Json(serde_json::Error),
    Field(&'static str),
    Transport(&'static str),
    NexResponse {
        path: &'static str,
        status: u16,
    },
    AuthenticatedReply {
        status: u16,
        length: usize,
        sha256: [u8; 32],
        class: &'static str,
    },
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Json(_) => write!(f, "JSON response schema"),
            Self::NexResponse { path, status } => write!(f, "Nex {path} returned HTTP {status}"),
            Self::AuthenticatedReply {
                status,
                length,
                sha256,
                class,
            } => write!(
                f,
                "authenticated reply: status={status} length={length} sha256={} class={class}",
                hex::encode(sha256)
            ),
            _ => write!(f, "{self:?}"),
        }
    }
}
impl std::error::Error for Error {}
pub type Result<T> = std::result::Result<T, Error>;

fn require(condition: bool, field: &'static str) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(Error::Field(field))
    }
}
