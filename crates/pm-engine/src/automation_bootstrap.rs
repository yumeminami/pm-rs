//! Bootstrap discovers before opening; one commit publishes genesis and enrollment.
//! Failed discovery cannot leave a half-configured cash owner. No keys sign here.
use super::*;
use crate::{
    automation::{cycle::Input as CycleInput, Event},
    instruments,
    strategy_runtime::{
        config::{Config as Strategy, Leg},
        lifecycle::Policy,
    },
};

const WINDOW_SECONDS: u64 = 300;
const MAX_BOOTSTRAP_WAIT_MS: u64 = 60_000;

fn bootstrap_wait_ms(policy: &Policy, now_ms: u64) -> Option<u64> {
    let discoverable_ms = policy
        .btc5_trial_start_s?
        .checked_sub(WINDOW_SECONDS)?
        .checked_mul(1_000)?;
    let wait_ms = discoverable_ms.checked_sub(now_ms)?;
    (1..=MAX_BOOTSTRAP_WAIT_MS)
        .contains(&wait_ms)
        .then_some(wait_ms)
}

fn bootstrap_requests(policy: &Policy) -> Result<(Clock, Vec<pm_feeds::LifecycleRequest>)> {
    let deadline = Instant::now() + std::time::Duration::from_millis(MAX_BOOTSTRAP_WAIT_MS);
    loop {
        // No venue evidence is in flight during the idle wait. Start a fresh
        // local clock lease so the discovery reads share a valid time sample.
        let clock = Clock::new(0)?;
        let now = clock.now()?;
        let requests = policy.discovery(now)?;
        if !requests.is_empty() {
            return Ok((clock, requests));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        let wait_ms = bootstrap_wait_ms(policy, now)
            .filter(|_| !remaining.is_zero())
            .ok_or(Error::Invalid("cycle bootstrap has no discoverable window"))?;
        // A late preflight may select the round after next. Wait only until
        // it enters the usual lookahead and keep all discovery scope checks.
        std::thread::sleep(std::time::Duration::from_millis(wait_ms).min(remaining));
    }
}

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
    config.check_automation()?;
    require(
        config.markets.is_empty() && !config.optimistic,
        "cycle bootstrap requires empty strategy markets",
    )?;
    let source: Config = serde_json::from_slice(&read_input(sources)?)?;
    require(
        source.version == 1 && source.markets.is_empty(),
        "cycle bootstrap source configuration",
    )?;
    let c = source
        .cycle
        .as_ref()
        .ok_or(Error::Invalid("cycle bootstrap sources required"))?;
    let (_, symbols) = source.reference_identity(config.wvm_btc5())?;
    let policy = c.policy_for_symbols(&symbols)?;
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
    let (clock, requests) = bootstrap_requests(&policy)?;
    let mut replies = Vec::new();
    // Seed from the first eligible window per symbol. The continuous worker
    // subsequently admits future windows into this account.
    for request in requests.into_iter().step_by(2) {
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
    config.check_automation()?;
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
                resolution_evidence: None,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strategy_runtime::config::Symbol;

    #[test]
    fn late_btc5_preflight_waits_until_first_window_is_in_lookahead() {
        let mut policy = Policy {
            version: 2,
            symbols: vec![Symbol::Btc],
            gamma_origin: "https://gamma-api.polymarket.com".into(),
            data_origin: "https://data-api.polymarket.com".into(),
            book_provider: [1; 32],
            quote_delay_s: 0,
            quote_cutoff_s: 10,
            settlement_delay_ms: 1000,
            btc5_trial_start_s: Some(1_800),
            dual_mm_btc5: None,
            wvm_btc5: None,
        };
        let before = 1_455_000;
        let discoverable = 1_500_000;
        assert!(policy.discovery(before).unwrap().is_empty());
        assert_eq!(bootstrap_wait_ms(&policy, before), Some(45_000));
        assert_eq!(bootstrap_wait_ms(&policy, discoverable - 1), Some(1));
        assert_eq!(bootstrap_wait_ms(&policy, discoverable), None);
        assert_eq!(
            policy.discovery(discoverable).unwrap(),
            vec![pm_feeds::LifecycleRequest::Discover {
                slug: "btc-updown-5m-1800".into(),
            }]
        );
        assert_eq!(bootstrap_wait_ms(&policy, discoverable - 60_001), None);
        assert_eq!(bootstrap_wait_ms(&policy, 9_000_000), None);
        policy.btc5_trial_start_s = None;
        assert_eq!(bootstrap_wait_ms(&policy, before), None);
    }
}
