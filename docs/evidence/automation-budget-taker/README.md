# Automatic V3 budget taker acceptance

2026-11-29, base `3a1d8dd1da50cba87dac157b28555c3671f5800d`.
The exact code patch, source files, binaries, environment and report fingerprints
are in [validation.json](validation.json). Design and operator selection:
[AUTOMATION_BUDGET_TAKER.md](../../AUTOMATION_BUDGET_TAKER.md).

## Observable behavior

The existing authenticated owner now executes the shared policy's pending take
as an explicit V3 cash-budget FOK. Selection is a paused/drained parameter update;
BTC and ETH have separate per-order cash ceilings, sharing account/market cost
limits. The document expressly selects nominal share targets. Default profiles
continue to hold V3 takers, and fixed-share paper rejects the extension.

Fees reserve `ceil(gross cash * configured rate bound)` plus the existing
8,192-micro cushion. Actual receipts can exceed nominal shares without a false
overfill alarm; real cash/fee breaches still book money and alarm. A clock tick
after the 250-ms pending delay waits for qualifying new depth rather than consume
the reservation repeatedly. Completed/reversed takes remain remembered when
orders retire, including late receipts for orders originally archived at zero fill.

## Verification

* Debug and Release all-feature `pm-engine` + `pm-ctl` suites: **311 passed,
  0 failed, 9 ignored per profile**. The new ignored fixture is exercised by the
  external SIGKILL matrix below; the other isolated capacity/process fixtures
  were not rerun separately in this milestone.
* All-target Clippy for default, auto-strategy, paired-paper and all features,
  warnings denied. Formatting, design comments and script syntax checks passed.
* [Debug crash report](crash-debug.json) and [Release crash report](crash-release.json):
  actual SIGKILL before/after automation commit and before/after order-retirement
  commit. Recovery exactly matches uninterrupted states, replay/resimulation is
  exact, repeated completion does not append, and old readers reject new profiles.
* [Debug service](service-debug.json) and [Release service](service-release.json):
  actual local WebSocket reference/books, authenticated HTTP POST/GET/DELETE,
  independent offline `polymarket-client==0.20.1` amount/signature verification,
  and two RPC receipt readers. Kill with an unresolved sent FOK; restart paused
  without another POST; then discover and settle an improved-price fill.
* BTC maker/ETH budget selection, shared funding, cents/minimum/fee/depth bounds,
  invalid profile rejection, late/duplicate receipts and durable taken state
  are covered by deterministic owner tests. Existing budget accounting tests
  retain partial, terminal-missing-receipt and reversal coverage.

Both service builds sent exactly one order and obtained the same financial result:

| Value | Micros | Human units |
| --- | ---: | ---: |
| Gross cash budget | 400,000 | 0.40 pUSD |
| Reserved fee cap | 48,192 | 0.048192 pUSD |
| Actual fee | 30,000 | 0.03 pUSD |
| Signed minimum / nominal target | 2,000,000 | 2 shares |
| Actual received shares | 4,000,000 | 4 shares |
| Final cash from 10.00 opening cash | 9,570,000 | 9.57 pUSD |

All peers and keys are synthetic. These results establish execution/accounting
behavior, not trading returns. `production_placement_qualified` remains false.

## Retained failures and limits

`validation.json` links initial compile/Clippy and fixture failures with their
corrections. In particular, strict journal validation rejected an extra fixture
JSON file; no journal allowlist was widened. Startup financial scans can reject
configuration, so the peer retries only that explicit refusal with the unchanged
expected fingerprint.

The [depth phase-lock failure](failures/depth-phase-lock.json) is a production
defect found by continuous acceptance: 67 `FokFailed` decisions and zero POSTs
under 300-ms snapshots. The final implementation keeps the same snapshot cadence,
deadlines and risk checks, preserves the pending reservation until new depth, and
sends one qualifying FOK. Deterministic tests also prove a book gap abandons it.

The fee bound is configured, not attested by live market metadata. There is no
hard received-share ceiling. Budget paper simulation, authenticated instrument/
market retirement, Linux sustained operation and real-input/forward evaluation
remain open. No new speed, live-acceptance or FVM-replication claim is made.

Reproduce with `scripts/ci_auto.sh` and its pinned legacy binary/SDK environment;
the existing authenticated-strategy job runs both new scripts in both profiles.
