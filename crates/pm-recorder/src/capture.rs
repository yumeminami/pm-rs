//! Transport workers own I/O; this loop alone assigns capture order and writes.
use crate::{
    format::*,
    log::{elapsed_ns, wall_ns, Log},
    require, Result,
};
use pm_feeds::{
    Delivery, LifecycleClient, LifecycleReply, LifecycleRequest, MarketData, MarketStream,
    ReferenceConfig, ReferenceCredentials, ReferenceDelivery, ReferenceStream, StreamConfig,
};
use pm_types::InstrumentId;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::Path,
    sync::mpsc::{self, Receiver, SyncSender, TryRecvError},
    thread::JoinHandle,
    time::{Duration, Instant},
};

struct HttpReply {
    reply: LifecycleReply,
    received_ns: u64,
    received: Instant,
}
struct Discovery {
    requests: Option<SyncSender<LifecycleRequest>>,
    replies: Option<Receiver<std::result::Result<HttpReply, &'static str>>>,
    join: Option<JoinHandle<()>>,
    pending: bool,
}
impl Discovery {
    fn new(config: &Config) -> Result<Self> {
        let client = LifecycleClient::with_proxy(
            &config.gamma_origin,
            "https://data-api.polymarket.com",
            config.lifecycle_proxy.as_deref(),
        )?;
        let (requests, input) = mpsc::sync_channel(1);
        let (output, replies) = mpsc::sync_channel(1);
        let join = std::thread::Builder::new()
            .name("pm-recorder-discovery".into())
            .spawn(move || {
                while let Ok(request) = input.recv() {
                    let result = client
                        .read(request)
                        .map_err(|_| "discovery request")
                        .and_then(|reply| {
                            Ok(HttpReply {
                                reply,
                                received: Instant::now(),
                                received_ns: wall_ns().map_err(|_| "discovery clock")?,
                            })
                        });
                    if output.send(result).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            requests: Some(requests),
            replies: Some(replies),
            join: Some(join),
            pending: false,
        })
    }
    fn submit(&mut self, slug: String) -> Result<()> {
        require(!self.pending, "discovery already pending")?;
        self.requests
            .as_ref()
            .ok_or("discovery stopped")?
            .try_send(LifecycleRequest::Discover { slug })?;
        self.pending = true;
        Ok(())
    }
    fn take(&mut self) -> Result<Option<HttpReply>> {
        match self.replies.as_ref().ok_or("discovery stopped")?.try_recv() {
            Ok(result) => {
                self.pending = false;
                Ok(Some(
                    result.map_err(|s| -> Box<dyn std::error::Error> { s.into() })?,
                ))
            }
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err("discovery worker stopped".into()),
        }
    }
    fn finish(&mut self) -> Result<Option<HttpReply>> {
        self.requests.take();
        // Only one request can be outstanding, so its reply fits the single
        // empty slot even while the owner joins this bounded HTTP operation.
        if let Some(join) = self.join.take() {
            join.join().map_err(|_| "discovery worker panicked")?;
        }
        match self.replies.as_ref().ok_or("discovery stopped")?.try_recv() {
            Ok(result) => Ok(Some(
                result.map_err(|s| -> Box<dyn std::error::Error> { s.into() })?,
            )),
            Err(TryRecvError::Empty | TryRecvError::Disconnected) => Ok(None),
        }
    }
}
impl Drop for Discovery {
    fn drop(&mut self) {
        self.requests.take();
        self.replies.take();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

struct Market {
    start_s: u64,
    readers: [MarketStream; 2],
}
fn stream_config(config: &Config, condition: [u8; 32]) -> StreamConfig {
    StreamConfig {
        version: 1,
        endpoint: config.market_endpoint.clone(),
        condition_id: format!("0x{}", hex::encode(condition)),
        proxy: config.market_proxy.clone(),
    }
}
fn open_market(config: &Config, market: &MarketData, log: &mut Log) -> Result<Market> {
    let start_s = market
        .slug
        .rsplit('-')
        .next()
        .ok_or("market window")?
        .parse()?;
    let stream = stream_config(config, market.condition);
    let ids = market.instruments.map(InstrumentId::new);
    let [up, down] = ids;
    let (up, down) = (
        up.map_err(|_| "up instrument")?,
        down.map_err(|_| "down instrument")?,
    );
    let mut bindings = [stream.binding(up)?, stream.binding(down)?];
    for binding in &mut bindings {
        binding.version = 2;
    }
    log.push(Record::MarketOpen {
        market: Box::new(market.clone()),
        bindings,
    })?;
    // The binding is ordered before any delivery, including connection failure.
    let first = MarketStream::start_recording(&stream, up)?;
    let second = MarketStream::start_recording(&stream, down)?;
    Ok(Market {
        start_s,
        readers: [first, second],
    })
}
fn book(
    log: &mut Log,
    slug: &str,
    outcome: u8,
    delivery: Delivery,
    discarded: &mut u64,
) -> Result<()> {
    if log.nearing_limit()? {
        *discarded = discarded.checked_add(1).ok_or("discard count")?;
        return Ok(());
    }
    log.push(Record::Book {
        slug: slug.into(),
        outcome,
        received_mono_ns: elapsed_ns(log.origin, delivery.received)?,
        event: delivery.event,
    })
}
fn reference(log: &mut Log, delivery: ReferenceDelivery, discarded: &mut u64) -> Result<()> {
    if log.nearing_limit()? {
        *discarded = discarded.checked_add(1).ok_or("discard count")?;
        return Ok(());
    }
    log.push(Record::Reference {
        generation: delivery.generation,
        sequence: delivery.sequence,
        received_ns: delivery.received_ns,
        received_mono_ns: elapsed_ns(log.origin, delivery.received)?,
        fact: delivery.fact,
    })
}
fn retire(
    markets: &mut BTreeMap<String, Market>,
    slugs: &[String],
    log: &mut Log,
    discarded: &mut u64,
) -> Result<()> {
    for slug in slugs {
        if let Some(market) = markets.get_mut(slug) {
            for reader in &mut market.readers {
                reader.request_stop();
            }
        }
    }
    for slug in slugs {
        let mut market = markets.remove(slug).ok_or("retiring unknown market")?;
        for (index, reader) in market.readers.iter_mut().enumerate() {
            for delivery in reader.finish()? {
                book(log, slug, u8::try_from(index)?, delivery, discarded)?;
            }
        }
        log.push(Record::MarketClose { slug: slug.clone() })?;
    }
    Ok(())
}
pub fn run(dir: &Path, config: Config, credential_file: Option<&Path>) -> Result<()> {
    require(
        (config.mode == Mode::Chainlink) == credential_file.is_some(),
        "chainlink mode requires exactly one private credential file",
    )?;
    let provider = stream_config(&config, [1; 32])
        .binding(InstrumentId::new([1; 32]).map_err(|_| "probe instrument")?)?
        .provider;
    let reference_config = config
        .reference_endpoint
        .as_ref()
        .map(|endpoint| ReferenceConfig {
            version: 1,
            endpoint: endpoint.clone(),
            symbols: config.symbols.clone(),
            proxy: config.reference_proxy.clone(),
        });
    let reference_binding = reference_config
        .as_ref()
        .map(ReferenceConfig::binding)
        .transpose()?;
    let mut builder = fs::DirBuilder::new();
    builder.mode(0o700);
    builder.create(dir)?;
    let credentials = credential_file
        .map(|path| {
            ReferenceCredentials::from_private_file(
                path,
                fs::metadata(dir)
                    .map_err(|_| pm_feeds::Error::Transport("capture directory"))?
                    .uid(),
            )
        })
        .transpose()?;
    let origin = Instant::now();
    let mut log = Log::open(dir, config.max_bytes, origin)?;
    log.push(Record::Start {
        version: 1,
        sources: config.public(provider, reference_binding),
    })?;
    log.flush()?;
    let mut references = match (&reference_config, credentials) {
        (Some(source), Some(credentials)) => Some(ReferenceStream::start(source, credentials)?),
        (None, None) => None,
        _ => return Err("reference configuration".into()),
    };
    let mut discovery = Discovery::new(&config)?;
    let mut markets: BTreeMap<String, Market> = BTreeMap::new();
    let mut attempts: BTreeMap<String, Instant> = BTreeMap::new();
    let mut last_reference_status = None;
    let mut discarded = 0u64;
    let reason = loop {
        if log.nearing_limit()? {
            break EndReason::ByteLimit;
        }
        if origin.elapsed() >= Duration::from_secs(config.duration_seconds) {
            break EndReason::TimeLimit;
        }
        let now_s = wall_ns()? / 1_000_000_000;
        let expired = markets
            .iter()
            .filter(|(_, m)| !keep_window(m.start_s, now_s))
            .map(|(s, _)| s.clone())
            .collect::<Vec<_>>();
        retire(&mut markets, &expired, &mut log, &mut discarded)?;
        // Per-iteration quotas bound work; a hot book cannot starve other books,
        // references, lifecycle replies or the durability timer.
        for (slug, market) in &markets {
            for (index, reader) in market.readers.iter().enumerate() {
                for _ in 0..16 {
                    let Some(delivery) = reader.take()? else {
                        break;
                    };
                    book(
                        &mut log,
                        slug,
                        u8::try_from(index)?,
                        delivery,
                        &mut discarded,
                    )?;
                }
            }
        }
        if let Some(reader) = &references {
            let status = reader.status()?;
            let key = (
                status.generation,
                status.online,
                status.terminal,
                status.fault,
            );
            if last_reference_status != Some(key) {
                log.push(Record::ReferenceStatus {
                    generation: status.generation,
                    online: status.online,
                    terminal: status.terminal,
                    fault: status.fault.map(str::to_owned),
                })?;
                last_reference_status = Some(key);
            }
            for _ in 0..16 {
                let Some(delivery) = reader.take()? else {
                    break;
                };
                reference(&mut log, delivery, &mut discarded)?;
            }
        }
        let mut wanted = BTreeSet::new();
        for window in windows(now_s)? {
            for symbol in &config.symbols {
                wanted.insert(format!("{}-updown-5m-{window}", family(*symbol)));
            }
        }
        attempts.retain(|s, _| wanted.contains(s));
        if let Some(result) = discovery.take()? {
            let LifecycleRequest::Discover { slug } = &result.reply.request else {
                return Err("unexpected discovery request".into());
            };
            let candidate = if result.reply.status == 200
                && result.reply.fault.is_none()
                && wanted.contains(slug)
            {
                pm_feeds::discover_market(result.reply.body.as_bytes(), &config.gamma_origin, slug)
                    .ok()
            } else {
                None
            };
            log.push(Record::Discovery {
                received_ns: result.received_ns,
                received_mono_ns: elapsed_ns(origin, result.received)?,
                reply: result.reply,
            })?;
            if let Some(market) = candidate {
                if !markets.contains_key(&market.slug) {
                    require(markets.len() < 4, "market reader bound")?;
                    let readers = open_market(&config, &market, &mut log)?;
                    markets.insert(market.slug, readers);
                }
            }
        }
        if !discovery.pending {
            if let Some(slug) = wanted.into_iter().find(|s| {
                !markets.contains_key(s)
                    && attempts
                        .get(s)
                        .is_none_or(|t| t.elapsed() >= Duration::from_secs(5))
            }) {
                attempts.insert(slug.clone(), Instant::now());
                discovery.submit(slug)?;
            }
        }
        log.tick()?;
        std::thread::sleep(Duration::from_millis(5));
    };
    if let Some(reader) = &mut references {
        reader.request_stop();
    }
    let slugs = markets.keys().cloned().collect::<Vec<_>>();
    retire(&mut markets, &slugs, &mut log, &mut discarded)?;
    if let Some(reader) = &mut references {
        for delivery in reader.finish()? {
            reference(&mut log, delivery, &mut discarded)?;
        }
    }
    if let Some(result) = discovery.finish()? {
        if log.nearing_limit()? {
            discarded = discarded.checked_add(1).ok_or("discard count")?;
        } else {
            log.push(Record::Discovery {
                received_ns: result.received_ns,
                received_mono_ns: elapsed_ns(origin, result.received)?,
                reply: result.reply,
            })?;
        }
    }
    drop(discovery);
    log.push(Record::End {
        reason,
        discarded_deliveries: discarded,
    })?;
    log.flush()?;
    drop(log);
    let report = crate::verify::inspect(dir, None)?;
    require(report.complete, "closed capture did not verify")?;
    println!("{}", serde_json::to_string(&report)?);
    Ok(())
}
