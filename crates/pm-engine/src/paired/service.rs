//! One serial durable owner connects input workers to the paired experiment.
use super::{
    add,
    config::Leg,
    owner::{read, Owner},
    sources::{Bindings, Link, PairedBinding},
    state::{Event, Input},
};
use crate::{require, Error, Result};
use pm_feeds::{
    MarketStream, ReferenceConfig, ReferenceCredentials, ReferenceStream, StreamConfig,
};
use serde::Deserialize;
use std::{
    fs,
    io::Read,
    os::unix::fs::MetadataExt,
    path::Path,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Market {
    market: u64,
    source: StreamConfig,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    version: u8,
    reference: ReferenceConfig,
    credentials_file: String,
    markets: Vec<Market>,
    #[serde(default)]
    cycle: Option<CycleConfig>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CycleConfig {
    gamma_origin: String,
    data_origin: String,
    market_endpoint: String,
    #[serde(default)]
    market_proxy: Option<String>,
    #[serde(default)]
    lifecycle_proxy: Option<String>,
    quote_delay_s: u64,
    quote_cutoff_s: u64,
    settlement_delay_ms: u64,
}
impl CycleConfig {
    fn source(&self, condition: [u8; 32]) -> StreamConfig {
        StreamConfig {
            version: 1,
            endpoint: self.market_endpoint.clone(),
            condition_id: format!("0x{}", hex::encode(condition)),
            proxy: self.market_proxy.clone(),
        }
    }
    fn policy(&self, reference: &ReferenceConfig) -> Result<super::cycle::Policy> {
        pm_feeds::LifecycleClient::with_proxy(
            &self.gamma_origin,
            &self.data_origin,
            self.lifecycle_proxy.as_deref(),
        )?;
        let p = super::cycle::Policy {
            version: 2,
            symbols: reference
                .symbols
                .iter()
                .map(|s| match s {
                    pm_feeds::ReferenceSymbol::Btc => super::config::Symbol::Btc,
                    pm_feeds::ReferenceSymbol::Eth => super::config::Symbol::Eth,
                })
                .collect(),
            gamma_origin: self.gamma_origin.clone(),
            data_origin: self.data_origin.clone(),
            book_provider: self
                .source([3; 32])
                .binding(pm_types::InstrumentId::from_decimal_str("1")?)?
                .provider,
            quote_delay_s: self.quote_delay_s,
            quote_cutoff_s: self.quote_cutoff_s,
            settlement_delay_ms: self.settlement_delay_ms,
        };
        p.check()?;
        Ok(p)
    }
}
fn credentials(path: &Path, uid: u32) -> Result<ReferenceCredentials> {
    let before = fs::symlink_metadata(path)?;
    require(
        before.file_type().is_file()
            && before.uid() == uid
            && before.mode() & 0o077 == 0
            && before.len() <= 4096,
        "reference private credential file",
    )?;
    let file = fs::File::open(path)?;
    let after = file.metadata()?;
    require(
        after.file_type().is_file()
            && after.uid() == uid
            && after.mode() & 0o077 == 0
            && after.len() <= 4096
            && after.dev() == before.dev()
            && after.ino() == before.ino(),
        "reference credential file changed",
    )?;
    let mut bytes = Zeroizing::new(Vec::new());
    file.take(4097).read_to_end(&mut bytes)?;
    Ok(ReferenceCredentials::from_json(&bytes)?)
}
fn ms(d: Duration) -> Result<u64> {
    u64::try_from(d.as_millis()).map_err(|_| Error::Invalid("paired duration"))
}
fn links(
    owner: &mut Owner,
    reference: &ReferenceStream,
    books: &[MarketStream],
    now: &impl Fn() -> Result<u64>,
) -> Result<()> {
    let status = reference.status()?;
    let mut observed = vec![Link {
        generation: status.generation,
        online: status.online,
        fault: status.fault.map(str::to_owned),
    }];
    for reader in books {
        let status = reader.status()?;
        observed.push(Link {
            generation: status.generation,
            online: status.online,
            fault: status.fault,
        });
    }
    let sources = owner
        .state
        .sources
        .as_ref()
        .ok_or(Error::Invalid("paired sources"))?;
    if observed
        .iter()
        .enumerate()
        .any(|(i, link)| sources.link(i).is_ok_and(|old| old != link))
    {
        owner.input(now()?, Input::StreamLinks { links: observed })?;
    }
    Ok(())
}
pub fn serve(mut owner: Owner, source_file: &Path, socket: &Path) -> Result<String> {
    let config: Config = serde_json::from_slice(&read(source_file, 65536)?)?;
    require(
        config.version == 1
            && if config.cycle.is_some() {
                config.markets.is_empty()
            } else {
                !config.markets.is_empty()
            }
            && config.markets.len() <= 8
            && !config.credentials_file.is_empty()
            && config.credentials_file.len() <= 4096,
        "paired stream configuration",
    )?;
    require(
        config.cycle.is_some() || owner.state.cycle.is_none(),
        "paired cycle sources required",
    )?;
    let cycle_policy = config
        .cycle
        .as_ref()
        .map(|c| c.policy(&config.reference))
        .transpose()?;
    let mut bindings = Bindings {
        version: 1,
        reference_provider: config.reference.binding()?,
        symbols: config.reference.symbols.clone(),
        books: Vec::new(),
    };
    for m in &config.markets {
        let market = owner.state.market(m.market)?;
        for leg in [Leg::Up, Leg::Down] {
            let mut book = m.source.binding(market.token(leg)?)?;
            book.version = 2;
            bindings.books.push(PairedBinding {
                market: m.market,
                leg,
                book,
            });
        }
    }
    bindings.check_mode(&owner.state.config, cycle_policy.is_some())?;
    let (_server, control, uid) = crate::control_socket::start(socket)?;
    let credential_path = Path::new(&config.credentials_file);
    let credential_path = if credential_path.is_absolute() {
        credential_path.to_path_buf()
    } else {
        source_file
            .parent()
            .ok_or(Error::Invalid("paired source directory"))?
            .join(credential_path)
    };
    let secrets = credentials(&credential_path, uid)?;
    let clock = super::service_clock::Clock::new(owner.state.now)?;
    let now = || clock.now();
    if let Some(policy) = &cycle_policy {
        owner.input(
            now()?,
            Input::CycleStart {
                policy: policy.clone(),
            },
        )?;
    }
    let stream_at = now()?;
    if cycle_policy.is_some() {
        bindings.books = owner.state.cycle_books_at(stream_at)?;
    }
    let mut book_bindings = bindings.books.clone();
    owner.input(stream_at, Input::StreamStart { uid, bindings })?;
    let reference = ReferenceStream::start(&config.reference, secrets)?;
    let mut books = Vec::new();
    for m in &config.markets {
        for leg in [Leg::Up, Leg::Down] {
            books.push(MarketStream::start(
                &m.source,
                owner.state.market(m.market)?.token(leg)?,
            )?);
        }
    }
    if let Some(cycle) = &config.cycle {
        for b in &book_bindings {
            books.push(MarketStream::start(
                &cycle.source(b.book.condition),
                pm_types::InstrumentId::new(b.book.instrument)?,
            )?);
        }
    }
    let mut lifecycle = cycle_policy
        .as_ref()
        .map(|p| {
            super::cycle_service::Service::new(
                p,
                config
                    .cycle
                    .as_ref()
                    .and_then(|c| c.lifecycle_proxy.as_deref()),
            )
        })
        .transpose()?;
    let mut last_tick = Instant::now();
    let mut resets = vec![None; books.len().saturating_add(1)];
    loop {
        owner.check_stop()?;
        links(&mut owner, &reference, &books, &now)?;
        if let (Some(lifecycle), Some(cycle)) = (&mut lifecycle, &config.cycle) {
            lifecycle.step(&mut owner, &now)?;
            // Use one instant for both selection and durable validation. Sampling
            // again can cross a quote/metadata deadline and reject our own plan.
            let change_at = now()?;
            let desired = owner.state.cycle_books_at(change_at)?;
            if desired != book_bindings {
                owner.input(
                    change_at,
                    Input::StreamBooks {
                        books: desired.clone(),
                    },
                )?;
                let mut next_books = Vec::new();
                let mut next_resets =
                    vec![*resets.first().ok_or(Error::Invalid("paired reset state"))?];
                for b in &desired {
                    if let Some(i) = book_bindings.iter().position(|old| old == b) {
                        next_books.push(books.remove(i));
                        next_resets.push(resets.remove(i.saturating_add(1)));
                        book_bindings.remove(i);
                    } else {
                        next_books.push(MarketStream::start(
                            &cycle.source(b.book.condition),
                            pm_types::InstrumentId::new(b.book.instrument)?,
                        )?);
                        next_resets.push(None);
                    }
                }
                // All retired readers receive stop before joining any one of them.
                for reader in &mut books {
                    reader.request_stop();
                }
                books = next_books;
                resets = next_resets;
                book_bindings = desired;
            }
        }
        if let Some(d) = reference.take()? {
            // Read status after dequeue too: the queued fact may predate a loss.
            links(&mut owner, &reference, &books, &now)?;
            owner.input(
                now()?,
                Input::StreamReference {
                    generation: d.generation,
                    sequence: d.sequence,
                    received_ns: d.received_ns,
                    age_ms: ms(d.received.elapsed())?,
                    fact: d.fact,
                },
            )?;
        }
        for (index, reader) in books.iter().enumerate() {
            if let Some(d) = reader.take()? {
                links(&mut owner, &reference, &books, &now)?;
                owner.input(
                    now()?,
                    Input::StreamMarket {
                        source: index.saturating_add(1),
                        age_ms: ms(d.received.elapsed())?,
                        event: d.event,
                    },
                )?;
            }
        }
        links(&mut owner, &reference, &books, &now)?;
        if let Ok(work) = control.try_recv() {
            if work.deadline <= Instant::now() || work.reply.is_closed() {
                continue;
            }
            let request = work.request;
            let id = request.request_id.clone();
            let shutdown = matches!(request.action, pm_ctl::Action::Shutdown { .. });
            let response = if matches!(request.action, pm_ctl::Action::Info) {
                let mut value = owner.control_info()?;
                value
                    .as_object_mut()
                    .ok_or(Error::Invalid("paired control info object"))?
                    .insert("local_clock".into(), clock.view());
                pm_ctl::Response::success(&id, value)
            } else if matches!(request.action, pm_ctl::Action::PairedParameters) {
                pm_ctl::Response::success(&id, owner.state.parameter_view()?)
            } else {
                let event = Event {
                    sequence: add(owner.state.sequence, 1)?,
                    at_ms: now()?,
                    input: Input::Control {
                        uid: work.uid,
                        request,
                    },
                };
                // User errors are rejected before disk I/O. A journal failure is
                // fatal to this owner, never an ordinary rejected control command.
                match owner.state.plan(event.clone()) {
                    Ok(_) => {
                        owner.apply(event)?;
                        pm_ctl::Response::success(&id, owner.control_info()?)
                    }
                    Err(_) => pm_ctl::Response::error(&id, "paired-control-rejected"),
                }
            };
            let done = shutdown && response.ok;
            let _ = work.reply.send(response);
            if done {
                break;
            }
        }
        links(&mut owner, &reference, &books, &now)?;
        if last_tick.elapsed() >= Duration::from_millis(100) {
            owner.input(now()?, Input::Clock)?;
            last_tick = Instant::now();
        }
        let sources = owner
            .state
            .sources
            .as_ref()
            .ok_or(Error::Invalid("paired sources"))?;
        for source in 0..resets.len() {
            let link = sources.link(source)?;
            let fenced = if source == 0 {
                sources.reference_fenced
            } else {
                sources
                    .books
                    .get(source.saturating_sub(1))
                    .is_some_and(|b| b.fenced)
            };
            let reset = resets
                .get_mut(source)
                .ok_or(Error::Invalid("paired reset index"))?;
            if link.online && fenced && *reset != Some(link.generation) {
                if source == 0 {
                    reference.resnapshot(link.generation)?;
                } else {
                    books
                        .get(source.saturating_sub(1))
                        .ok_or(Error::Invalid("paired reader index"))?
                        .resnapshot(link.generation)?;
                }
                *reset = Some(link.generation);
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(serde_json::to_string(&owner.info(false)?)?)
}
