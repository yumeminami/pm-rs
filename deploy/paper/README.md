# Cross-venue Paper deployment

The Rust workspace owns the OKX and Hyperliquid service templates and example
Paper settings in this directory. The Polymarket Paper app and Dashboard remain
in the linked [Polymarket repository](https://github.com/yumeminami/polymarket).
Paper processes use public market data and simulated balances. Production order
submission, cancellation, and execution require a qualified Rust runtime.

| Venue | Market data | Paper owner |
| --- | --- | --- |
| Polymarket | Polymarket public market feeds | Existing Polymarket Paper services |
| OKX | OKX BTC five-minute up/down outcome market | `polybot-outcome-paper@okx.service` |
| Hyperliquid | Hyperliquid BTC five-minute close-threshold outcome market | `polybot-outcome-paper@hyperliquid.service` |

OKX and Hyperliquid have separate journals, balances, and settlement evidence.
The example profiles start with 50 USDT on OKX and 50 USDC on Hyperliquid.
The Hyperliquid configuration estimates a settlement fee of 700 ppm of winning
payout. See [strategy and execution assumptions](../../docs/STRATEGY_PORT.md#okx-and-hyperliquid-btc-outcome-paper).

## Install on a new Linux systemd host

Run these commands from the Rust workspace root.

```sh
cargo build --locked --release -p pm-feeds --bin pm-outcome-monitor
cargo build --locked --release -p pm-engine --features paper,strategy
sudo install -m 0755 target/release/pm-outcome-monitor /usr/local/bin/pm-outcome-monitor
sudo install -m 0755 target/release/pm-engine /usr/local/bin/pm-external-paper
sudo install -d -m 0755 /etc/polybot-paper
sudo install -m 0644 deploy/paper/venues/okx.json deploy/paper/venues/hyperliquid.json /etc/polybot-paper/
sudo install -m 0644 deploy/paper/polybot-outcomes.service deploy/paper/polybot-outcome-paper@.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now polybot-outcomes.service polybot-outcome-paper@okx.service polybot-outcome-paper@hyperliquid.service
```

The templates use the existing service names and state paths. On an existing
host, compare its settings and drop-ins before installing updates. Use the
deployment maintenance window for any restart of a running Paper owner.

## Dashboard inputs

| Source | Path |
| --- | --- |
| `polybot-outcomes.service` public market snapshot | `/run/polybot-outcomes/venues.json` |
| Per-venue Paper status | `/run/polybot-paper-<venue>/status.json` |
| Per-venue Paper journal | `/var/lib/polybot-paper-<venue>/ledger/journal` |

The Dashboard reads the public snapshot and each Paper status separately.
It keeps market and Paper freshness independent and serves them through
`/api/outcome-venues`. The journal belongs to the Rust Paper process.
The OKX monitor and OKX Paper owner each accept an optional loopback HTTP
CONNECT route via `OKX_PUBLIC_PROXY` in their own systemd drop-in. The OKX
Paper profile uses public WebSockets for `books5` and `trades-all` when
`okx_websocket` is true. The status field `market_data` identifies the source.
Use `okx_websocket: false` to run the REST profile.

Consolidate the Dashboard source after the repository and deployed Dashboard
agree on production routes and controls. Compare their source and configuration
without copying runtime data, then verify each exchange view and its data
contract before moving the app. The same file paths and endpoint can be used
through the migration.

## OKX Paper order lifecycle

Build `pm-engine` with the `paper` feature and install the binary as
`/usr/local/bin/pm-paper-replay-projector`. Enable `polybot-okx-replay.service`
on the host that owns the OKX Paper ledger. The service reads the journal over a
read-only bind mount, validates replayed results against the journal hashes,
and publishes `index.json` and per-window files under `/run/polybot-okx-replay`.
The Dashboard reads those files through `/api/okx-paper-replay`. The projection
does not acquire the journal writer lock. Starting it leaves the Paper owner
running.

The process replays the ledger on startup, then reads appended frames. It
publishes up to 96 five-minute windows. All order and execution times come from
simulated ledger records. Use `--once` after the output directory to project an
offline journal snapshot.

## Strategy paper pack

Build and register from a reviewed checkout. The registry binds cards to the
exact build SHA. Sage reviews cards before registration. Registration uses
the enabled roster from the required `--config` file and logs disabled IDs.
S018 is replay-only and disabled in deployment. S068 is disabled while
its BTC and ETH q90 values await fitting on TRAIN D1. Each ID binds once.
Use a new ID for changes. A duplicate ID in the registry fails verification.
Each enabled strategy needs a complete card with typed parameters. Wave-1
PAPER registration allows `expected_edge_pp = "unknown"`. Before any live
ask, pre-register a numeric `expected_edge_pp` under a new card ID.

Cards bind acceptance §4.4 at trade counts 50, 100, 200, 400, 800 and 1600.
Estimated clock skew above 250 ms pauses new entries. The live Gamma HTTP
Date clock check has one-second timestamp granularity. S029, S099 and S022
use simulated 20% stops and 10% throttles. S077 and the other candidates
retain 25% stops and 12% throttles. The five controls are exempt from
drawdown verdicts. S019 logs a paper pause at 25% and keeps the CONTROL
label. See the [strategy pack reference](../../docs/STRATEGY_PACK.md) for
the calibration method. Run `scripts/card_hashes.sh` to print SHA-256 hashes
of the canonical templates before binding the runtime SHA.

```sh
export PM_PAPER_PACK_SHA="$(git rev-parse HEAD)"
PM_PAPER_PACK_SHA=$(git rev-parse HEAD) cargo build --locked --release -p pm-paper-pack --features live
sudo install -m 0755 target/release/pm-paper-pack /usr/local/bin/pm-paper-pack
sudo install -d -m 0755 /etc/polybot-paper /etc/polybot-paper/registered
sudo install -m 0644 deploy/paper/strategy-pack.json /etc/polybot-paper/
sudo /usr/local/bin/pm-paper-pack register deploy/paper/cards /etc/polybot-paper/registry.jsonl \
    --config /etc/polybot-paper/strategy-pack.json \
    --runtime-sha "$PM_PAPER_PACK_SHA" --out /etc/polybot-paper/registered
sudo install -m 0644 deploy/paper/polybot-strategy-pack.service /etc/systemd/system/
sudo systemctl daemon-reload
/usr/local/bin/pm-paper-pack probe /etc/polybot-paper/strategy-pack.json
sudo systemctl enable --now polybot-strategy-pack.service
```

### Helm startup and first-day checks

On the deployment host, Helm Operations runs the probe with the installed
config before starting the systemd service. Review the JSON on stdout,
then start the service with the SHA-bound registry and registered cards
from the installation steps above.

Use the probe and first-24-hour checks from SPEC2 F and Sage
WAVES_LIVE_PAPER section 12.

- Check the Coinbase and Hyperliquid subscription results, the Polymarket
  handshake, and Gamma HTTP status. If `api.binance.com` returns HTTP 451,
  check that `data-api.binance.vision` returns 200. The pack defaults to
  `https://data-api.binance.vision` and accepts `binance_origin` to select
  either public origin.
- Record the OKX BTC-USDT ticker subscription result. OKX participates in the
  probe only.
- In `summary.json`, review `live_diagnostics.workers` for channel drops,
  spot reconnects, missed or late discovery, and unavailable REST checks.
  Compare print-side reductions with reported taker direction. Review the
  M1 confirmed and unconfirmed counts and confirmation rate across primary
  accounts. Compare Gamma `priceToBeat` delay from open with `finalPrice`
  delay from expiry. The delay sums and sample counts give the mean.
- Check S101's next-window discovery lead time, pre-open books and prints,
  and any pre-open fills in the S101 journal. Look for next-window books by
  T−30 s and inspect the journal at the T−10 s decision grid. Pre-open
  prints show matching activity before the window opens.
- Review `trade_fee_mismatches` and `trade_fee_zero_vs_005` for CLOB
  `last_trade_price.fee_rate_bps` of 0 against Gamma's rate of 0.05. Compare
  `rest_book_mismatches` with completed REST checks and inspect the matching
  feed gaps and resyncs. A best-price change or a top-five size difference
  above 5% on either side triggers a gap and a fresh subscription snapshot.

Use `replay` with the event format below to exercise fills and settlement.

For a graceful flush and final summary, run
`sudo touch /var/lib/polybot-strategy-pack/STOP` and wait for the unit to
exit. Remove `STOP` before starting again. `sudo systemctl stop
polybot-strategy-pack.service` also stops the service, via SIGTERM. That
path can lose the unflushed tail since the last journal sync. Restart
recovers durable entries and records an interruption in coverage. If an
enabled strategy has a missing or invalid card, a registry mismatch,
unsupported risk or sizing, or corrupt account journal records or segment
links, the pack quarantines that strategy and its shadows for the run.
Healthy accounts continue. Check the `quarantined` field in `summary.json`
or the quarantine section in `summary.md` for the reason and file location.
The service logs each quarantine once per run. A quarantined enabled control
sets `harness_valid` to false. An unreadable or corrupt registry or shared
heartbeat corruption prevents restart. A corrupt segment header on line 1 of any
journal still stops the entire pack during recovery.

State lives under `/var/lib/polybot-strategy-pack`. Accounts and their shadow
variants write to `accounts/<id>/seg-*.jsonl`. Shared one-second rows write
to `heartbeat/seg-*.jsonl`. Read `summary.json` or `summary.md` in the state
directory. The runtime writes account evidence and verdict ceilings.
Independent offline analysis of the raw logs produces e-BH, bootstrap-BH
concordance, DSR and acceptance checkpoint verdicts.

The journal rotates on UTC hour boundaries and at 8 MiB. The service syncs at
least every second while processing events and publishes summaries every 30
seconds. A free disk reading below 14 GiB, three consecutive failed disk
probes, or RSS above 256 MiB stops the pack with exit status 3. The pack must run below
wsrec in CPU priority. The unit sets a 25% CPU quota, CPU weight 20, nice
level 15, idle disk scheduling, and 320 MiB high / 384 MiB hard memory limits.


Each account stream, including each shadow, has a 128 MiB
`budgets.account_journal_cap_bytes` budget. Reaching it quarantines that
strategy and all its shadows with reason `journal_cap`. The pack retains
account evidence and records the pause across restarts. Other strategies
continue. Heartbeats are diagnostics. The separate 128 MiB
`budgets.heartbeat_cap_bytes` budget evicts the oldest closed heartbeat
segments first. The active heartbeat segment stays available, so a single
oversized row can briefly exceed the heartbeat budget.

The deploy defaults budget about 6.6 GiB of journal storage at capacity.
There are 13 enabled strategies with one primary and three shadows each.
The arithmetic is 13 × 4 × 128 MiB for account journals plus 128 MiB for
the shared heartbeat, totaling 6,784 MiB (6.625 GiB).

The replay fixture with the deploy roster measured 3,152 bytes for one
closed S002 trade, including headers and the session record. A second run
using the same fixture with one Tick per second wrote 367,181 heartbeat
bytes over 337 seconds, about 1.09 kB/s or 94 MB/day. For sizing, allow
3.2 kB per opportunity, 1,536 opportunities per day per stream
(two assets, 288 five-minute and 96 fifteen-minute windows per asset,
counted once each in the current and next phases), and 52 streams
(13 primary accounts and three shadows each). This gives about 256 MB/day
of account evidence and 350 MB/day of total writes before heartbeat
eviction. At that rate an account stream takes about 27 days to reach its
cap, and 1,600 trades use about 5 MB. Heartbeat eviction begins after about
1.4 days. These estimates use the fixture's record sizes and assumed
decision frequency. Live decision volume and diagnostic payloads can vary.

The replay input is receipt-ordered UTF-8 JSONL with a `kind` discriminator
such as `WindowOpen`, `VenueTrade`, `Book`, `Print`, `Tick` or
`WindowResolved`. Include `at_ms` on every line. Use lowercase assets and
venues, integer prices in pips and sizes in micros, and explicit whole-second
ticks after same-timestamp observations. The runnable fixture is in
`crates/pm-paper-pack/tests/fixtures/`. Cards use fixed-point integer params
with units in field names and decimal strings for risk percentages, rates
and latency in seconds.

## Rust Manager for Polymarket Paper

Build with `cargo build --locked --release -p pm-feeds --features market-stream --bin pm-paper-feed`.
Run the candidate on its own socket first. The Manager discovers and prewarms BTC5
and ETH5 windows, maintains CLOB depth in Rust, and serves the existing Paper
read protocol. Test it with `pm-engine paper-manager-input SOCKET BTC5` and the
same command for ETH5. Check fresh paired books across a window rotation.

When both Paper strategy units are external and the legacy Manager has no
in-process strategies, install the binary at `/opt/polybot/bin/pm-paper-feed`.
Install `manager-rust.conf` as a drop-in sorted after the existing Manager
`ExecStart` overrides and reload systemd. Cut over at the scheduled window
boundary after checking pending Paper orders. Keep the existing service name,
socket and Paper settings. The health endpoint and state file report the Rust
feed's state. Per-strategy state lives in the existing Rust Paper units.

Check the Manager executable, `/healthz`, `/readyz`, and both Paper journals.
For rollback, remove only the Rust drop-in, reload systemd and restart the
Manager in the maintenance window. Restart any dependent Paper unit that
stopped. The Paper journals stay at their existing paths.
