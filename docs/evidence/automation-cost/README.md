# Converted strategy cost acceptance

Local macOS validation, 2026-11-29, base `12774e9`. The
[manifest](validation.json) records source/binary fingerprints, commands,
retained failures and actual reports. Production binaries use `auto-strategy`;
separate fault executables use all features. The [design and running behavior](../../AUTOMATION_COST_RELEASE.md)
describe the explicit event and unchanged monetary gates.

Verified converted positions now release their original acquisition cost from
current strategy risk usage. Every release binds the instrument, actual verified
conversion transaction and gross buy cost plus fees. The cash ledger, realized
losses, cumulative fees, historic trades and pending financial work remain intact.
Both normal replay and policy resimulation consume the same recorded event.

| Check | Result |
| --- | --- |
| Engine/control all-feature suites | Debug and Release each 300 passed, 0 failed, 8 ignored |
| Clippy, all targets, warnings denied | Default, auto-strategy and all features passed |
| SIGKILL before/after durable release | Both cases passed in both profiles; repeated scheduler adds nothing |
| Actual service across real five-minute boundary | Both profiles passed, each 10 independently SDK-verified loopback orders |
| 32,011,192-byte historical account | Exact reference output and unchanged journal in all four recovery/resimulation runs |

The new four owner tests cover unverified and merely reported transactions,
forged amount/identity, duplicate release, partial conversion, zero payout/loss,
retired executions, pending financial work and exact replay. A next-window policy
test lowers the shared limit to 1,000,000 collateral micros. Its original
3,204,000 cost blocks new orders; one leg's release is still insufficient. After
both verified releases, the same account creates two new one-share quotes with
816,384 total cash hold. Cash and old fees do not change, and converted assets
remain closed to new placement.

The service fixtures use V3 pUSD and a 1,000,000-micro shared cost ceiling. The
old two fills cost 804,000 micros, leaving 196,000 of room, below even the gross
400,000 cost of the next minimum quote. After verified redemption and two recorded
cost releases, the next window produces two actual one-share signed orders. SDK
verification covers all ten orders. Cash is 10,196,000, cumulative fees 4,000,
and all admitted instrument inventories are zero at shutdown. Different scheduler
timings admitted four instruments in Release and six in Debug; both exercised
the same old-to-next-window transition. These are synthetic amounts and receipts.

Crash fixtures compare the prefix byte-for-byte with frozen `12774e9` readers;
those readers reject the new release event. A separate prefix check also verifies
the older `e839bf8` reader used by the existing CI job. The whole old historical
corpus matches its unchanged reference without inventing release events. Debug
INFO/resimulation took 57.65/57.75 seconds, Release 6.29/6.16 seconds under the
unchanged 60-second deadline, measured sequentially with warm caches and no
concurrent builds or services. Debug has little margin; no speedup is claimed.

Retained failures: initial next-window unit fixtures advanced feeds without a new
qualified venue clock; decisions correctly held at `market_window`. The fixture
now supplies that clock and checks that its send window is open before testing
cost refusal. A first full Release suite exposed an older maintenance fixture
that rebuilt a fixed block's timestamp from wall time; crossing a second produced
contradictory evidence. Reusing the immutable block proof fixes that test without
relaxing production checks. A string-slice lint and a diagnostic formatting build
error were also corrected. Both final complete suites passed after corrections;
all failure logs are retained.

The existing redemption-work CI recipe now includes cost crash checks and the
tight-budget service case. Components ran locally; the wrapper and Linux job did
not. The ignored cost process fixture was explicitly exercised; other ignored
fixtures were not all repeated. The default full suite last ran in the parameter
milestone (99 passed, 2 ignored); current default Clippy includes all test targets.

This completes the cost-release slice, not the FVM goal. Live placement, real-fill
calibration, Linux/72-hour qualification, automatic V3 taker integration,
authenticated market/instrument retirement and bounded long-run recovery remain
open. The 128-market/256-instrument limits and bounded release list remain.
