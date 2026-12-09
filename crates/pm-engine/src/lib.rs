//! A serial, journal-owned order lifecycle. See docs/ENGINE_SLICE.md.
//! Authenticated order transport is journal-bound and redacted. Production
//! placement remains held pending live qualification. Receipt readers use HTTPS.
//! Replay never sends requests; all account state is derived from the journal.
#![forbid(unsafe_code)]

mod account;
mod authorizations;
#[cfg(feature = "auto-strategy")]
mod automation;
mod balances;
#[cfg(feature = "paper")]
mod binance_cli;
#[cfg(feature = "market-stream")]
mod book_feed;
#[cfg(feature = "strategy")]
mod btc5_opening_cli;
#[cfg(all(unix, feature = "paper"))]
mod btc5_pair_audit;
#[cfg(feature = "paper")]
mod calibrated_paper;
#[cfg(feature = "paper")]
mod calibrated_replay;
mod clocks;
mod control_socket;
mod discovery;
mod engine;
mod executions;
#[cfg(feature = "auto-strategy")]
mod history;
#[cfg(any(feature = "paired-paper", feature = "auto-strategy"))]
#[path = "paired/archive_store.rs"]
mod history_store;
mod identity;
mod instruments;
#[cfg(all(unix, feature = "paper"))]
mod manager_cli;
mod markets;
mod model;
mod network;
mod nex_cli;
#[cfg(feature = "paired-paper")]
mod paired;
#[cfg(feature = "paper")]
mod paper;
#[cfg(feature = "strategy")]
mod paper_signals_cli;
mod read_worker;
#[cfg(feature = "auto-strategy")]
mod redemption_work;
mod redemptions;
mod runtime_control;
#[cfg(feature = "strategy")]
mod strategy_cli;
#[cfg(feature = "strategy")]
mod strategy_decision_cli;
#[cfg(any(feature = "paired-paper", feature = "auto-strategy"))]
mod strategy_runtime;
mod transport;
mod wire;
#[cfg(any(feature = "paper", feature = "paired-paper", feature = "auto-strategy"))]
mod wvm_strategy;
pub use engine::run;

#[derive(Debug)]
pub enum Error {
    Stop(pm_journal::StopError),
    Io(std::io::Error),
    Json(serde_json::Error),
    Journal(pm_journal::JournalError),
    Segments(pm_journal::SegmentError),
    Open(pm_journal::OpenError),
    Types(pm_types::TypesError),
    Sign(pm_sign::SignError),
    Settlement(pm_ledger::SettlementError),
    Portfolio(pm_ledger::PortfolioError),
    Venue(pm_venue::Error),
    Feeds(pm_feeds::Error),
    Invalid(&'static str),
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Venue(error) => write!(f, "Venue({error})"),
            _ => write!(f, "{self:?}"),
        }
    }
}
impl std::error::Error for Error {}
macro_rules! convert {
    ($ty:ty, $variant:ident) => {
        impl From<$ty> for Error {
            fn from(e: $ty) -> Self {
                Self::$variant(e)
            }
        }
    };
}
convert!(std::io::Error, Io);
convert!(serde_json::Error, Json);
convert!(pm_journal::JournalError, Journal);
convert!(pm_journal::SegmentError, Segments);
convert!(pm_journal::OpenError, Open);
convert!(pm_types::TypesError, Types);
convert!(pm_sign::SignError, Sign);
convert!(pm_ledger::SettlementError, Settlement);
convert!(pm_ledger::PortfolioError, Portfolio);
convert!(pm_venue::Error, Venue);
convert!(pm_feeds::Error, Feeds);
convert!(pm_journal::StopError, Stop);
pub type Result<T> = std::result::Result<T, Error>;

fn require(condition: bool, why: &'static str) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(Error::Invalid(why))
    }
}

fn checkpoint(name: &str) -> Result<()> {
    #[cfg(feature = "fault-injection")]
    if std::env::var("PM_ENGINE_PAUSE_AT").ok().as_deref() == Some(name) {
        use std::io::Write;
        println!("CHECKPOINT {name}");
        std::io::stdout().flush()?;
        let deadline = std::time::Instant::now()
            .checked_add(std::time::Duration::from_secs(30))
            .ok_or(Error::Invalid("crash hook deadline overflow"))?;
        while std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        return Err(Error::Invalid("crash hook watchdog expired"));
    }
    let _ = name;
    Ok(())
}
