# Authenticated closed-market retirement acceptance

Local macOS validation, base `38ac79f`. This change makes resolved, reconciled
markets leave the automatic account's resident working set. It preserves the
same cash ledger, cumulative fees and cold order/execution identities; it does
not increase the 128-market / 256-instrument limits or start a new account.
The [contract](../../AUTHENTICATED_MARKET_RETIREMENT.md) describes durable enrollment
with `maintenance.market_retirement: true`, closure evidence and failure behavior.

The capsule includes market metadata, resolution, post-resolution scan and balance
evidence, verified conversions, completed work, acquisition-cost releases and taken
state. Its digest is committed before cache publication. Retirement removes those
resident rows and their scheduler entries together. A qualified surviving asset
becomes primary. The opening record remains immutable. Old order queries attach
one empty closed inventory without restoring stale qualification or re-registering
an asset. Unknown/conflicting late fills remain durable alarms and cannot create
spendable money.

## Checks

The [manifest](validation.json) records source and binary fingerprints, actual
reports, failure artifacts and environment. Production binaries use `auto-strategy`;
separate all-feature test executables provide the fault-injection checkpoints.
Captured text logs retain their original bytes, including Cargo's trailing blank lines.

- Engine/control/ledger full suites: Debug and Release each 358 passed, 0 failed,
  11 ignored. Nine new engine tests and two ledger tests cover closure, shared cash,
  replay, cold queries, identity reuse and changed/unknown evidence.
- Clippy denies warnings for all targets in default, auto-strategy and paired-paper
  configurations, and for the all-feature workspace. Formatting, design-comment
  checks, shell syntax and Python parsing pass.
- The isolated capacity test admits 132 markets / 264 assets into one account,
  retires 131 markets / 262 assets, never exceeds four resident assets and ends
  with two. All later windows in this capacity fixture are empty; the first
  contains actual synthetic fill/conversion evidence. Final cash is 10,462,666
  collateral micros and fees are 4,000. Old fill/conversion checks and offline
  replay/resimulation remain exact in both profiles.
- Both profiles undergo actual SIGKILL before and after the retirement commit.
  Restart recovers the expected side of the commit, repeated retirement appends
  nothing, and cold receipts cannot credit money again. The unenrolled prefix
  matches the frozen `38ac79f` reader; that reader rejects the new protocol.
- Complete continuous services cross a real five-minute boundary in both profiles.
  Each sends ten independently SDK-verified loopback orders, including the next
  window after verified redemption, cost release and retirement. Three additional
  SIGKILLs cover unresolved orders, a pending conversion and the retired registry.
  Each restart stays paused without resending; resume produces the next pair.
  Both old filled orders (IDs 9 and 10 in these runs) are queried again through
  authenticated CLI discovery/receipts, followed by exact offline resimulation.

Service cash ends at 10,196,000 collateral micros, fees at 4,000 and every resident
inventory at zero. Debug retains two instruments and Release four because their
wall-clock discovery schedules admit different future windows. Each balance,
authorization and trade-scan scheduler count equals its resident instrument count;
completed old work, conversion rows and cost-release rows are removed. Startup
and offline replay keep their 60-second deadlines. These fixtures enroll the new
protocol at startup, so their `pre_work_reader_compatible` field is false; the
separate unenrolled-prefix crash checks provide the old-reader compatibility proof.

The full suites precede a test-only fixture correction that moves auxiliary JSON
into the allowed evidence directory. Both fault executables were rebuilt and
Clippy rerun after that correction. Production binaries are unchanged. All eleven
ignored tests remain explicitly reported; the two new capacity/process fixtures
are exercised separately. Other ignored fixtures were not all repeated here.

Retained failures include the fixture's extra root JSON and a missing optional
empty summary field. Neither changed journal validation or serialization. The
first continuous Debug run reached ten SDK-verified orders and shutdown, then
the new capsule command hit the harness's default 20-second command timeout.
Offline queries already have a 60-second replay limit; `auto-market-history` now
belongs to that same class. An isolated query on the retained 38,887,024-byte
account passed in 42.98 seconds, with unchanged journal bytes. No 60-second
readiness/replay deadline was raised. A diagnostic invocation initially used
macOS's `/tmp` symlink as the stop root and was refused; use the canonical account
path without weakening that check.

Review also found that `sync-trades` assumed every historical order still had a
resident asset scan scope. Retired assets now use authenticated per-order pages
through the closed lease; a focused regression and both complete service runs
exercise that path without re-registering the old asset.

The unchanged 32,011,192-byte historical account also matches its saved reference
in all four recovery checks: Debug INFO/resimulation 49.18/49.12 seconds, Release
4.47/4.41 seconds. Each run has the existing 60-second deadline and leaves journal
bytes unchanged. Runs were sequential with input hashes warming the OS file cache
and no concurrent build or acceptance service. These timings describe this local
corpus and host; they are not a throughput or sustained-recovery guarantee.

## Reproduction and limits

Run `scripts/ci_market_history.sh` with `PM_MARKET_HISTORY_LEGACY_ENGINE` pointing
to a frozen pre-retirement `38ac79f` binary and `PM_AUTO_SDK_PYTHON` pointing to the
pinned `polymarket-client==0.20.1` interpreter. Optional
`PM_MARKET_HISTORY_EVIDENCE_DIR` retains reports. Keep the venv interpreter path;
resolving its symlink may bypass that environment. Run service acceptance without
concurrent builds or capacity/performance tests. It uses real five-minute window
boundaries and the existing readiness/replay deadlines.
The wrapper's individual components ran locally; the complete wrapper and Linux
CI job were not run in this validation.

This bounds the resident account and maintenance maps for qualified completed
windows. The journal and cold evidence still grow; bounded recovery duration,
checkpoints and sustained resource qualification remain open. Unresolved markets,
pending receipts, unavailable balances or unsupported execution/conversion routes
hold capacity instead of discarding obligations. A connected conversion group
needs a qualified survivor outside that group. Multi-market transitive grouping
is tested as a grouping algorithm; the receipt/service fixtures use a single
market conversion, not an actual multi-market conversion transaction.

No live venue acceptance, Linux deployment, 72-hour run, FVM behavioral replication,
fill calibration, profitability or throughput claim follows from these synthetic
transactions. The [FVM implementation target](../../FVM_IMPLEMENTATION.md) remains active.
