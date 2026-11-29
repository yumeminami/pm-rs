//! Bootstrap discovers before opening; one commit publishes genesis and enrollment.
//! Failed discovery cannot leave a half-configured cash owner. No keys sign here.
use super::*;
use crate::{
    automation::{cycle::Input as CycleInput, Event},
    instruments,
    strategy_runtime::config::{Config as Strategy, Leg},
};

pub(crate) fn initialize(
    dir: &Path,
    strategy: &Path,
    sources: &Path,
    identity: &Path,
    clob: &Path,
) -> Result<String> {
    let stop = pm_journal::StopDirectory::for_journal(dir)?.fence()?;
    stop.check()?;
    let mut config: Strategy = serde_json::from_slice(&read_input(strategy)?)?;
    config.check()?;
    require(
        config.markets.is_empty() && !config.optimistic,
        "cycle bootstrap requires empty strategy markets",
    )?;
    let source: Config = serde_json::from_slice(&read_input(sources)?)?;
    require(
        source.version == 1
            && source.markets.is_empty()
            && !source.credentials_file.is_empty()
            && source.credentials_file.len() <= 4096,
        "cycle bootstrap source configuration",
    )?;
    let c = source
        .cycle
        .as_ref()
        .ok_or(Error::Invalid("cycle bootstrap sources required"))?;
    source.reference.binding()?;
    let policy = c.policy(&source.reference)?;
    let identity = crate::identity::Identity::from_json(&read_input(identity)?)?;
    let client = transport::client(clob)?;
    require(
        identity.signer == client.credentials().address(),
        "credential signer differs from account",
    )?;
    let lifecycle = pm_feeds::LifecycleClient::with_proxy(
        &policy.gamma_origin,
        &policy.data_origin,
        c.lifecycle_proxy.as_deref(),
    )?;
    let clock = Clock::new(0)?;
    let mut replies = Vec::new();
    // Policy emits current then next for each symbol. Genesis only needs current;
    // the continuous worker subsequently admits future windows into this account.
    for request in policy.discovery(clock.now()?)?.into_iter().step_by(2) {
        let reply = lifecycle.read(request)?;
        let received_ms = clock.now()?;
        require(
            reply.status == 200 && reply.fault.is_none(),
            "cycle bootstrap discovery unavailable",
        )?;
        let pm_feeds::LifecycleRequest::Discover { slug } = &reply.request else {
            return Err(Error::Invalid("cycle bootstrap discovery request"));
        };
        let data = pm_feeds::discover_market(reply.body.as_bytes(), &policy.gamma_origin, slug)?;
        config.markets.push(policy.market(&data)?);
        replies.push((reply, received_ms, Instant::now()));
    }
    config.check()?;
    let portfolio = config
        .markets
        .iter()
        .flat_map(|m| {
            [Leg::Up, Leg::Down]
                .into_iter()
                .map(move |leg| instruments::Config {
                    token: if leg == Leg::Up {
                        m.up.clone()
                    } else {
                        m.down.clone()
                    },
                    tick: format!("0.{:04}", m.tick_pips),
                })
        })
        .collect::<Vec<_>>();
    let first = portfolio
        .first()
        .ok_or(Error::Invalid("cycle bootstrap empty portfolio"))?
        .clone();
    let opening = Opening {
        version: 6,
        cash: config.cash_micros,
        token: first.token,
        tick: first.tick,
        portfolio: Some(portfolio),
        identity: Some(identity),
        clob: Some(client.binding().clone()),
    };
    let mut account = Account::new(opening.clone())?;
    let mut namespace = [0; 32];
    fs::File::open("/dev/urandom")?.read_exact(&mut namespace)?;
    let at_ms = clock.now()?;
    let mut inputs = vec![
        Source::Bind { config, namespace },
        Source::Cycle {
            source: Box::new(CycleInput::Start { policy }),
        },
    ];
    for (reply, received_ms, received) in replies {
        inputs.push(Source::Cycle {
            source: Box::new(CycleInput::Reply {
                reply,
                received_ms,
                age_ms: millis(received.elapsed())?,
            }),
        });
    }
    let mut records = Vec::new();
    for (i, input) in inputs.into_iter().enumerate() {
        let sequence = u64::try_from(i)
            .ok()
            .and_then(|n| n.checked_add(1))
            .ok_or(Error::Invalid("cycle bootstrap sequence"))?;
        let (next, record) = account.plan_automation(Event {
            sequence,
            at_ms,
            input,
        })?;
        account = next;
        records.push(record);
    }
    let state = account
        .automation
        .as_ref()
        .ok_or(Error::Invalid("cycle bootstrap enrollment"))?;
    let cycle = state
        .cycle
        .as_ref()
        .ok_or(Error::Invalid("cycle bootstrap lifecycle"))?;
    require(
        state
            .config
            .markets
            .iter()
            .all(|m| cycle.ready(m.id, at_ms)),
        "cycle bootstrap metadata rejected",
    )?;
    // Discovery, route/identity, market capacity and all pure records succeeded.
    // Writer::Fresh rejects an existing account; no mutable state was published yet.
    stop.check()?;
    fs::create_dir_all(dir)?;
    let (mut writer, _) = Writer::open_segmented_live(dir, 1, LiveBound::Fresh)?;
    append(&mut writer, 515, &opening)?;
    for record in records {
        append(&mut writer, 13, &record)?;
    }
    checkpoint("before-automation-bootstrap-commit")?;
    commit(&mut writer)?;
    checkpoint("after-automation-bootstrap-commit")?;
    stop.check()?;
    account.summary(false)
}
