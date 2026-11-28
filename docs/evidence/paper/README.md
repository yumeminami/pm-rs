# Paper execution validation

Validated on macOS 27.2 arm64, Rust 1.93.0, 2026-11-28. This is an unsigned,
single-instrument simulation path in the existing engine. All new order tests
use independent loopback peers. No wallet/API credentials or real exchange orders
were used. [Runbook](../../PAPER_RUNBOOK.md) and [design](../../PAPER_EXECUTION.md).

## Observable closed loop

The [release scenario](paper_release.json) uses Python's own WebSocket framing
and Decimal arithmetic with real engine/ctl processes. The same scenario fills
two maker shares in the conservative model and three in the optimistic model.
After the maker orders, FAK takers consume the 20 visible shares at 0.5, and a
2.2 cash budget at a 0.4 limit obtains 6.285714 shares at 0.35. FOK refusal and
an unchanged quote leave consumed liquidity unavailable. Fees are explicitly
synthetic: maker 1%, taker 2% of collateral. They are not venue fee estimates.

The independent expected final balances are:

| Model | Cash | Shares |
| --- | ---: | ---: |
| Conservative | 86.748000 | 28.285714 |
| Optimistic | 86.344000 | 29.285714 |

These are accounting counterexamples, not strategy returns or a statistical
confidence interval. Each scenario starts with 100 synthetic cash and zero
shares. An attempted sale before settlement is rejected because provisional
incoming shares are unavailable. An invalid market frame cancels the remaining
quote. Shutdown and offline replay produce identical state/digest; restart is
paused and stale control sessions are rejected. Order hashes remain null.

The [fault scenario](paper_fault.json) actually SIGKILLs the owner after a fill
is committed but before its planned state is installed. Offline recovery contains
exactly one execution and 99.49 available cash for the 0.5 gross / 0.01 fee BUY.
Restart does not create another execution. This tests process-crash recovery,
not storage hardware power-loss behavior.

## Coverage

- Default `scripts/ci.sh`: 392 workspace tests and 73 process tests passed.
- Experimental market-stream CI: 401 workspace tests passed; direct/proxy peers,
  heartbeat timeout, queue overflow and SIGKILL scenarios passed.
- Experimental paper CI: 410 workspace tests and 100 selected release tests
  passed, plus both process/Decimal profiles and the fill-commit SIGKILL scenario.
- Two pre-existing opt-in long tests remain ignored in each full workspace run.
- The restored default release passes the [control runtime](legacy_runtime.json)
  and [automatic accounting flow](legacy_maintenance.json).

These are run counts across overlapping configurations, not unique test counts.
Pure matcher tests cover shared volume, price/FIFO order, FOK atomicity, cash BUY
price improvement, post-only rejection against displayed depth, unknown external
cancellations, gap cancellation, duplicate IDs, capacity and invalid inputs.
Program tests cover latency/cancel races, expired delayed arrivals, old prints,
equal-time receive order, bounded decimal text, fees/provisional credit exclusion,
early finality and conditional late-fill reversal. Replay tests reject changed
clocks, schemas, digests and foreign payloads. Parser version 1 keeps its recorded
decisions; version 2 exposes atomic typed facts and handles empty optional decimal
strings and side case normalization. Captured public v1 frames still replay.

The first feature CI attempt found three forbidden indexing expressions in a
new test fixture. The fixture now uses checked access; the complete feature
pipelines subsequently passed. No lint policy or production check was weakened.
[Validation metadata](validation.json) records source patch provenance, log
hashes, exact compiler/platform, dependency counts and executable hashes/sizes.

## Limits

Both paper models are uncalibrated. Original dual_mm/WVM source/parameters and
real fill samples remain unavailable, so no faithful strategy port, resimulation
parity or actual fill-rate/fee calibration is claimed. Public trade side as
aggressor is an explicit assumption; duplicate/omitted upstream prints and unknown
queue cancellations can distort fills. Resolution is a manual model input and
does not redeem positions. There is no automatic strategy or live authority.

Each account retains 512 orders / 4096 executions at most. One journal segment,
a conservative 64 MiB cap and bounded cloning/digesting keep this a finite
experiment. Sustained resource/latency measurements, Linux/cross-uid execution,
long-duration soak and real-wallet/live-order qualification remain outstanding.
The default dependency graph stays 16 direct / 100 total packages. Paper shares
the existing experimental market-stream graph, 18 direct / 115 total, and its
pending exception; this change adds no packages and does not raise the cap.
