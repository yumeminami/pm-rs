# Exchange clock evidence

The [official time contract](https://docs.polymarket.com/api-reference/data/get-server-time.md),
checked on 2026-11-28, is an unauthenticated `GET /time` returning a JSON int64
of Unix seconds. Our offset, age, drift and uncertainty limits are local policy;
the endpoint documentation does not promise those accuracy bounds.

## Reproduction

Use Rust 1.93.0 and Python 3.14.8. Build without fault-injection features last:

```sh
cargo build -p pm-engine -p pm-mock-exchange --release --locked
python3 scripts/generate_clock_fixture.py
python3 scripts/smoke_configured_account.py --authenticated --balances --authorizations --clock
python3 scripts/smoke_configured_account.py --authenticated --balances --authorizations --session-key --clock
python3 scripts/probe_exchange_clock.py
```

The golden generator is offline and does not call Rust. Its seven explicit
decisions exercise binding, pending state, whole-second uncertainty, full RTT,
drift, extrapolation, expiry and failed refresh. The fixture reproduced byte for
byte, SHA-256 `206ae05735595b93a3b48d898cdcc1f2b9e9e5740b978d106322bf1e0fc1c373`.
Replay recomputes these decisions from recorded facts without a clock or network;
it cannot restore a runtime send lease.

`owner_release_smoke.json` and `session_release_smoke.json` are independent
Python HTTP-peer results from the default release binary on macOS 27.2 arm64.
The peer reports local wall time plus two seconds. Each flow requires six public
samples, checks the corrected HMAC timestamp, posts exactly one order to the
local mock, recovers and cancels without the signing key, settles receipt-backed
fills, refreshes balances/allowances and replays identically offline. The initial
clock qualification succeeds with both credential files removed. All keys and
credentials in these local tests are existing public fixtures, never funded.
The five older smoke profiles also passed unchanged.

## Real endpoint attempt

`public_time_20261128.json` records one release-binary attempt at 07:23 UTC.
It **did not qualify**: no HTTP response was received, elapsed time was
2,002,514,500 ns and the recorded result was `Held / Transport`. It was not
repeated until successful. A separate TCP-only diagnostic resolved the host to
`69.171.229.73` and also timed out at approximately two seconds. Proxy variables
were present; no proxy address or credential was recorded. The application uses
direct connections and deliberately ignores proxy environment variables.
These observations establish a failure on this machine's direct network path;
they do not identify its root cause or establish an exchange outage.

The probe creates a synthetic empty account, removes its public credential files
before reading time, and never creates a signing key. Its journal replays
identically offline, with zero orders and production placement still closed.
This is failure-handling evidence, **not successful live API compatibility**.
Both smoke files and this probe record the same release executable SHA-256.

## Validation and limits

- Workspace: 332 passed, 0 failed, 2 existing opt-in tests ignored.
- Fault-injection process suite: 58 passed, 0 failed.
- Release engine/venue/clock/sign/journal with all features: 277 passed,
  0 failed, 1 existing opt-in test ignored.
- All-feature Clippy, formatting, core purity, layer rules and their self-tests,
  debug/release production checks, dependency policy and cargo-deny passed.
  Layer probes: 340 expected rejections and 26 accepted controls.
- Network tests cover malformed/oversized responses, redirects, delay, skew,
  pre-connect expiry, expiry after enqueue, and ciphertext buffered inside TLS.
  In the TLS control, valid data reaches the peer; after expiry, no buffered
  application bytes reach it. Crash prefixes never restore a process-local lease.

The ignored tests are `random_differential_full` and `kill_full_matrix`; the
release selection includes only the latter. Linux CI and extended soak tests
were not run on this host. Line-count advice remains advisory, with existing
size warnings. No new third-party dependencies, unsafe code or production mutex
were added. OS preemption between a user-space check and the actual syscall
cannot be made atomic by this guard, and already-sent bytes cannot be recalled.
Market metadata/endDate integration, operator-wallet and accepted-order evidence,
heartbeat/kill controls and the continuous trading loop remain outstanding.
