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
