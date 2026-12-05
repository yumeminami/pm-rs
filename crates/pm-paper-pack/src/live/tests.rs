//! Verify receipt ordering, bounded admission and actual public adapters with loopback feeds.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use crate::runner::GapCause;
use pm_feeds::{
    spot_stream::{Notice, SpotStream},
    StreamConfig,
};
use pm_strategy::{OutcomeId, Pack, Window, WindowId};
use pm_types::InstrumentId;
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    process::{Child, Command, Stdio},
};

struct FakeWs(Child, String);

impl FakeWs {
    fn start(request: Value, path: &str) -> Self {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/loopback_ws.py");
        let mut child = Command::new("python3")
            .args(["-I", "-S"])
            .arg(fixture)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        writeln!(child.stdin.take().unwrap(), "{request}").unwrap();
        Self(child, format!("ws://127.0.0.1:{}{path}", line.trim()))
    }
}

impl Drop for FakeWs {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn await_trade(stream: &SpotStream) -> spot_stream::SpotTrade {
    let start = Instant::now();
    loop {
        assert!(
            start.elapsed() < Duration::from_secs(4),
            "loopback trade deadline"
        );
        if let Some(Notice::Trade(trade)) = stream.take() {
            return trade;
        }
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn spot_composite_uses_loopback_prices_and_expires_each_venue() {
    use spot_stream::Venue as WireVenue;
    let coinbase = FakeWs::start(
        json!({
            "subscriptions":[{"type":"subscribe","product_ids":["BTC-USD","ETH-USD"],"channels":["matches"]}],
            "frames":[{"type":"match","product_id":"BTC-USD","price":"100.00","time":"2026-11-28T15:30:00.001Z"}]
        }),
        "/",
    );
    let hl = FakeWs::start(
        json!({
            "subscriptions":[{"method":"subscribe","subscription":{"type":"trades","coin":"BTC"}},
                             {"method":"subscribe","subscription":{"type":"trades","coin":"ETH"}}],
            "frames":[{"channel":"trades","data":[{"coin":"BTC","px":"104.00","time":1795879800002_u64}]}]
        }),
        "/ws",
    );
    assert!(
        SpotStream::start(WireVenue::Coinbase, &hl.1.replace("127.0.0.1", "localhost")).is_err()
    );
    let cb_stream = SpotStream::start(WireVenue::Coinbase, &coinbase.1).unwrap();
    let hl_stream = SpotStream::start(WireVenue::Hyperliquid, &hl.1).unwrap();
    let cb = await_trade(&cb_stream);
    let hyper = await_trade(&hl_stream);
    assert_eq!(cb.exchange_ms, 1_795_879_800_001);
    assert_eq!(hyper.exchange_ms, 1_795_879_800_002);
    assert_eq!(cb.asset, spot_stream::Asset::Btc);
    assert_eq!(hyper.venue, WireVenue::Hyperliquid);
    assert!(cb.received_ms > 0 && hyper.received_ms > 0);

    let mut pack = Pack::new(Vec::new()).unwrap();
    let event = |at_ms, venue, price_micros| Event::VenueTrade {
        at_ms,
        asset: Asset::Btc,
        venue,
        price_micros,
    };
    pack.apply(event(1000, Venue::Coinbase, cb.price_micros));
    assert_eq!(pack.market().latest_spot(Asset::Btc), None);
    pack.apply(event(2000, Venue::Hyperliquid, hyper.price_micros));
    assert_eq!(pack.market().latest_spot(Asset::Btc), Some(102_000_000));
    pack.apply(event(2500, Venue::Binance, 101_000_000));
    assert_eq!(pack.market().latest_spot(Asset::Btc), Some(101_000_000));
    pack.apply(Event::Tick { at_ms: 3001 });
    let composite = pack.market().composite(Asset::Btc).unwrap();
    assert_eq!(composite.price_micros, 102_500_000);
    pack.apply(Event::Tick { at_ms: 4001 });
    assert_eq!(pack.market().latest_spot(Asset::Btc), None);
}

#[test]
fn full_channel_drops_and_the_tick_reports_overflow() {
    let (mut source, output) = Source::channel(1000);
    for _ in 0..1024 {
        assert!(output.send(Event::ClockSkew {
            at_ms: 2000,
            abs_skew_ms: 4
        }));
    }
    assert!(!output.send(Event::ClockSkew {
        at_ms: 2000,
        abs_skew_ms: 5
    }));
    let tick = source.poll_at(1000).unwrap();
    assert_eq!(tick.event, Event::Tick { at_ms: 1000 });
    assert!(matches!(
        tick.live,
        Some(LiveObservation::Heartbeat(FeedCounters { drops: 1, .. }))
    ));
    assert_eq!(
        source.poll_at(2000).unwrap().event,
        Event::ClockSkew {
            at_ms: 2000,
            abs_skew_ms: 4
        }
    );
}

#[test]
fn market_loopback_sequences_window_book_print_and_runner_heartbeat() {
    let (source, output) = Source::channel(1000);
    let at_ms = now();
    let token = OutcomeId(1);
    let condition_id = format!("0x{}", "01".repeat(32));
    let id = WindowId {
        asset: Asset::Btc,
        t0_s: 300,
        len_s: 300,
    };
    let peer = FakeWs::start(
        json!({
            "subscriptions":[{"assets_ids":["123"],"type":"market"}],
            "frames":[
                {"event_type":"book","market":condition_id,"asset_id":"123","timestamp":"1000",
                 "bids":[{"price":"0.49","size":"10"}],"asks":[{"price":"0.51","size":"10"}]},
                {"event_type":"last_trade_price","market":condition_id,"asset_id":"123","timestamp":"1001",
                 "price":"0.51","side":"BUY","size":"5","fee_rate_bps":"0"}
            ]
        }),
        "/ws/market",
    );
    let config = StreamConfig {
        version: 1,
        endpoint: peer.1.clone(),
        condition_id,
        proxy: None,
    };
    output.critical(Event::WindowOpen {
        at_ms: 1000,
        window: Window {
            id,
            len_s: 300,
            up: token,
            down: OutcomeId(2),
            fee_rate_ppm: 50_000,
            tick_pips: 100,
            min_size_micros: 5_000_000,
            k_micros: None,
        },
    });
    let rate = std::sync::atomic::AtomicU32::new(50_000);
    let sequence = thread::scope(|scope| {
        let lane = books::Lane {
            token,
            instrument: InstrumentId::from_decimal_str("123").unwrap(),
            config: &config,
            output: &output,
            book_origin: "http://127.0.0.1:1",
            end: at_ms.saturating_add(5000),
            rate: &rate,
            condition: [1; 32],
        };
        scope.spawn(move || lane.run());
        let mut received = Vec::new();
        while let Ok(mut observation) = source.queue.recv_timeout(Duration::from_secs(4)) {
            let receipt = 1001_u64.saturating_add(u64::try_from(received.len()).unwrap());
            set_time(&mut observation.event, receipt);
            let finished = matches!(observation.event, Event::Print(_));
            received.push(observation);
            if finished {
                break;
            }
        }
        source.status.stop.store(true, Relaxed);
        received
    });
    assert!(matches!(
        &sequence[..],
        [
            Observation {
                event: Event::WindowOpen { .. },
                ..
            },
            Observation {
                event: Event::FeedGap { .. },
                gap_cause: Some(GapCause::Disconnect),
                ..
            },
            Observation {
                event: Event::Book { .. },
                ..
            },
            Observation {
                event: Event::Print(_),
                ..
            },
        ]
    ));
    run_sequence(sequence, "loopback");
}

#[test]
fn injected_source_observations_reach_runner_and_publish_diagnostics() {
    let id = WindowId {
        asset: Asset::Btc,
        t0_s: 300,
        len_s: 300,
    };
    let token = OutcomeId(1);
    let mut trade = Observation::from(Event::Print(pm_strategy::Print {
        token,
        at_ms: 1003,
        side: pm_strategy::TakerSide::Buy,
        price_pips: 5100,
        size_micros: 5_000_000,
        wallet_tag: None,
    }));
    trade.live = Some(LiveObservation::TradeFee {
        bps: 0,
        rate_ppm: 50_000,
    });
    run_sequence(
        vec![
            Event::WindowOpen {
                at_ms: 1001,
                window: Window {
                    id,
                    len_s: 300,
                    up: token,
                    down: OutcomeId(2),
                    fee_rate_ppm: 50_000,
                    tick_pips: 100,
                    min_size_micros: 5_000_000,
                    k_micros: None,
                },
            }
            .into(),
            Event::Book {
                at_ms: 1002,
                token,
                book: pm_strategy::book::Book::new(Vec::new(), Vec::new()).unwrap(),
                fresh: true,
            }
            .into(),
            trade,
        ],
        "injected",
    );
}

fn run_sequence(sequence: Vec<Observation>, mode: &str) {
    // Run the same bounded source fold under a deterministic test clock.
    let (mut deterministic, input) = Source::channel(1000);
    for observation in sequence {
        assert!(input.send(observation));
    }
    let events = std::iter::from_fn(|| deterministic.poll_at(2000).map(Ok));
    let mut config = Config::parse(include_bytes!("../../tests/fixtures/config.json")).unwrap();
    let state = std::env::temp_dir().join(format!("pm-live-{mode}-{}", std::process::id()));
    fs::create_dir(&state).unwrap();
    let templates = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/paper/cards");
    config.cards_dir = state.join("registered");
    config.registry_path = state.join("registry");
    let runtime = "0123456789abcdef0123456789abcdef01234567";
    assert!(crate::registry::register(
        &config,
        &templates,
        &config.registry_path,
        runtime,
        &config.cards_dir,
        0,
    )
    .unwrap()
    .is_empty());
    let result = runner::run(
        &config,
        "loopback",
        &state,
        events,
        Options {
            probes: Probes {
                disk: |_| Ok(u64::MAX),
                rss: || Ok(1),
            },
            runtime,
            mode: "live",
        },
    );
    let report = fs::read(state.join("summary.json")).unwrap();
    fs::remove_dir_all(&state).unwrap();
    assert_eq!(result.unwrap(), Exit::Clean);
    let report: Value = serde_json::from_slice(&report).unwrap();
    assert_eq!(report["process"]["at_ms"], 2000);
    assert_eq!(report["process"]["windows_seen"], 1);
    assert_eq!(report["live_diagnostics"]["pre_open_books"], 1);
    assert_eq!(report["live_diagnostics"]["trade_fee_zero_vs_005"], 1);
}
