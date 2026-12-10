//! One immutable read job in flight. This thread has no writer or send permits.
use crate::{Error, Result};
use pm_types::{InstrumentId, Side};
use pm_venue::{
    AuthorizationContext, AuthorizationEvidence, AuthorizationRpc, BalanceEvidence, BalanceRpc,
    ClobClient, DiscoveryPage, ReceiptEvidence,
};
use std::{
    sync::{
        mpsc::{self, Receiver, SyncSender, TryRecvError},
        Arc,
    },
    thread::JoinHandle,
};

#[derive(Clone, PartialEq, Eq)]
pub struct PageOrder {
    pub id: u64,
    pub hash: [u8; 32],
    pub side: Side,
}

#[derive(Clone, PartialEq, Eq)]
pub enum Job {
    #[cfg(feature = "auto-strategy")]
    AutoRedemption {
        wallet: [u8; 20],
        token: InstrumentId,
        first: u64,
    },
    #[cfg(feature = "auto-strategy")]
    Redemption {
        key: [u8; 32],
        transaction: [u8; 32],
    },
    #[cfg(feature = "auto-strategy")]
    AssetPage {
        wallet: [u8; 20],
        token: InstrumentId,
        condition: Option<[u8; 32]>,
        cursor: String,
        timestamp: u64,
        generation: u64,
    },
    Balances {
        maker: [u8; 20],
        token: InstrumentId,
    },
    Authorizations {
        context: AuthorizationContext,
    },
    Page {
        orders: Vec<PageOrder>,
        wallet: [u8; 20],
        token: InstrumentId,
        cursor: String,
        timestamp: u64,
    },
    Receipt {
        id: u64,
        transaction: [u8; 32],
    },
}
impl Job {
    pub fn name(&self) -> &'static str {
        match self {
            #[cfg(feature = "auto-strategy")]
            Self::AutoRedemption { .. } => "auto_redemption",
            #[cfg(feature = "auto-strategy")]
            Self::Redemption { .. } => "redemption_receipt",
            #[cfg(feature = "auto-strategy")]
            Self::AssetPage { .. } => "discovery",
            Self::Balances { .. } => "balances",
            Self::Authorizations { .. } => "authorizations",
            Self::Page { .. } => "discovery",
            Self::Receipt { .. } => "receipt",
        }
    }
}
pub enum Outcome {
    #[cfg(feature = "auto-strategy")]
    AutoRedemption(Result<(u64, Option<ReceiptEvidence>)>),
    #[cfg(feature = "auto-strategy")]
    AssetPage(Result<pm_venue::AssetPage>),
    Balances(BalanceEvidence),
    Authorizations(Result<AuthorizationEvidence>),
    Page(Result<Vec<DiscoveryPage>>),
    Receipt(Result<ReceiptEvidence>),
}
pub struct Completed {
    pub job: Job,
    pub outcome: Outcome,
}
pub struct Sources {
    pub client: Arc<ClobClient>,
    pub providers: [String; 2],
    pub balances: BalanceRpc,
    pub authorizations: AuthorizationRpc,
}

#[cfg(feature = "auto-strategy")]
pub(crate) fn read_asset_page(
    client: &ClobClient,
    wallet: [u8; 20],
    token: InstrumentId,
    condition: Option<[u8; 32]>,
    cursor: &str,
    timestamp: u64,
) -> pm_venue::Result<pm_venue::AssetPage> {
    let origin = &client.binding().origin;
    let credentials = client.credentials();
    match condition {
        Some(condition) => pm_venue::fetch_market_asset_trades(
            origin,
            credentials,
            wallet,
            token,
            condition,
            cursor,
            timestamp,
        ),
        None => pm_venue::fetch_asset_trades(origin, credentials, wallet, token, cursor, timestamp),
    }
}

impl Sources {
    fn read(&self, job: &Job) -> Outcome {
        match job {
            #[cfg(feature = "auto-strategy")]
            Job::AutoRedemption {
                wallet,
                token,
                first,
            } => Outcome::AutoRedemption(
                pm_venue::discover_auto_redemption(&self.providers, *wallet, token.bytes(), *first)
                    .map_err(Error::Venue),
            ),
            #[cfg(feature = "auto-strategy")]
            Job::AssetPage {
                wallet,
                token,
                condition,
                cursor,
                timestamp,
                ..
            } => Outcome::AssetPage(
                read_asset_page(
                    &self.client,
                    *wallet,
                    *token,
                    *condition,
                    cursor,
                    *timestamp,
                )
                .map_err(Error::Venue),
            ),
            Job::Balances { maker, token } => Outcome::Balances(self.balances.read(*maker, *token)),
            Job::Authorizations { context } => Outcome::Authorizations(
                crate::identity::authorization_challenge(*context)
                    .map(|c| self.authorizations.read(&c)),
            ),
            Job::Page {
                orders,
                wallet,
                token,
                cursor,
                timestamp,
                ..
            } => {
                let expected: Vec<_> = orders
                    .iter()
                    .map(|order| pm_venue::ExpectedOrder {
                        hash: order.hash,
                        owner: self.client.credentials().owner(),
                        wallet: *wallet,
                        instrument: *token,
                        side: order.side,
                    })
                    .collect();
                Outcome::Page(
                    pm_venue::fetch_trade_pages(
                        &self.client.binding().origin,
                        self.client.credentials(),
                        &expected,
                        cursor,
                        *timestamp,
                    )
                    .map_err(Error::Venue),
                )
            }
            #[cfg(feature = "auto-strategy")]
            Job::Redemption { transaction, .. } => Outcome::Receipt(
                pm_venue::fetch_receipt(&self.providers, *transaction).map_err(Error::Venue),
            ),
            Job::Receipt { transaction, .. } => Outcome::Receipt(
                pm_venue::fetch_receipt(&self.providers, *transaction).map_err(Error::Venue),
            ),
        }
    }
}
pub struct Worker {
    requests: Option<SyncSender<Job>>,
    results: Receiver<Completed>,
    join: Option<JoinHandle<()>>,
}
impl Worker {
    pub fn new(sources: Arc<Sources>) -> Result<Self> {
        let (requests, work) = mpsc::sync_channel::<Job>(1);
        let (completed, results) = mpsc::sync_channel(1);
        let join = std::thread::Builder::new()
            .name("pm-read".into())
            .spawn(move || {
                while let Ok(job) = work.recv() {
                    let outcome = sources.read(&job);
                    // Admission is one-at-a-time. Never block shutdown on a full result queue.
                    if completed.try_send(Completed { job, outcome }).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            requests: Some(requests),
            results,
            join: Some(join),
        })
    }
    pub fn submit(&self, job: Job) -> Result<()> {
        self.requests
            .as_ref()
            .ok_or(Error::Invalid("read worker closed"))?
            .try_send(job)
            .map_err(|_| Error::Invalid("read worker admission"))
    }
    pub fn take(&self) -> Result<Option<Completed>> {
        match self.results.try_recv() {
            Ok(result) => Ok(Some(result)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(Error::Invalid("read worker stopped")),
        }
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.requests.take();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}
