# Shared-account strategy execution evidence

This experiment connects the pinned source model/policies to paired books, one
cash account, reservations, matching and explicit settlement on normalized recorded
inputs. It does not claim authenticated price provenance, a streaming strategy
service, real-fill calibration, profitability or live qualification.

Reproduce with `bash scripts/ci_paired.sh`. The fixture and runnable commands are
in [the paired runbook](../../PAIRED_PAPER_RUNBOOK.md). Implementation constraints
and the current reference-feed migration are in
[the design](../../PAIRED_STRATEGY_RUNTIME.md).

`debug.json` and `release.json` contain six independent process scenarios. After
removing only the executable hash, their reports are identical. They check
conservative/optimistic makers, delayed FOK with a known curve-fee calculation,
final/reversed executions, gap/restart coverage, one shared cash budget, exact
whole-file retry, malformed events, cross-schema rejection and persistent STOP.
State hashes are commitments to complete account/matcher/history state, not
exchange order hashes or evidence of performance.

`crash.json` repeats those scenarios and kills the actual engine with SIGKILL
after a durable event commit and after a durable fill commit. Recovery retains one
execution and retry leaves it unchanged. `fixture-result.json` is the checked-in
synthetic example's actual output: 10 initial collateral units, 10 Up shares at
.45, .1584 configured fee and 5.3416 final cash. No keys or network are involved.

The Rust tests separately cover ledger cross-instrument conservation, excluded
provisional credit, execution identity, atomic failure, finality/rollback,
global risk/reservations, queue identity and timing, causal depth/prints, quantity
grids, rounding cushions within market/total cost caps, unavailable inputs and
expiry. One test deliberately changes an otherwise valid recorded decision:
recovery applies the historical operation, while policy resimulation rejects the
drift. Another changes a recorded execution amount without changing its after-hash;
recovery rejects the inconsistent execution evidence.

The [validation manifest](validation.json) records exact commands, observed test
counts, skipped tests, build and fixture hashes, platform, source patch identity
and compatibility checks. Default, legacy paper and offline source-comparison
checks are separate from the paired scenarios. Source decision comparison is not
an execution calibration substitute.

The release graph adds no package for `paired-paper`. This remains an engine
feature, not the planned standalone strategy/replay distribution. Fixed capacities,
allocation/clone cost, fsync latency, long-run resource use, Linux qualification,
raw authenticated feeds and actual venue behavior remain outside this evidence.
