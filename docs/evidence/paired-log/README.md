# Paired log validation

Local macOS / Apple M4 evidence, 2026-11-29. Extends `a346035`; no live order or
redemption authority. Source patch and executable hashes are in
[validation.json](validation.json). Counts below are Rust pass events, including
repeated configurations, not unique tests.

| Gate | Passed | Ignored |
|---|---:|---:|
| Default workspace | 502 | 2 |
| Paired paper, including full log pressure | 565 | 2 |
| Final paired gate after process-test isolation | 565 | 2 |
| Paired stream and cycle | 578 | 2 |

Process-kill tests were moved out of the unit-test binary after one unrelated
close/reopen lock assertion observed `Locked` during concurrent child spawning.
Transient descriptor inheritance before exec is the inferred mechanism; no OS
trace established it. The original lock assertion was kept, and the separate
process matrix and final suites passed. Rotation/accounting function bodies did
not change; explicit rotation is now public on the fact-log API.

The final paired and stream gates passed lint and workspace tests; the paired gate
also tested the journal in release. Production MIR checks were repeated after the
bounded-read adjustment. The six prior paired scenarios and two crash prefixes
retain exactly their recorded hashes. No dependency manifest changed. Default
graph remains 16 direct / 100 total; the optional stream graph's prior 18 / 115
budget exception remains unresolved.

## Capacity and account proof

[debug](debug.json), [release](release.json) and [crash](crash.json) carry a
10-share paper fill costing 4 collateral units across two journal segments. Before
payout, the 10-unit account still has 6 exposure cash and 10 settled cash: pending
debits are not released by rotation. A later winning payout produces 16 settled
cash, 6 realized, and zero shares. Retried inputs and payout do not duplicate
effects. In the crash case, the process is killed after the durable payout record
and before state publication; recovery/resimulation reach the same final state.
Debug/release semantic reports agree. Files are independently checked against INFO
byte counts and the 64 MiB per-segment limit.

The release pressure report was repeated with the final source binary after test
isolation; its account and segment results match the earlier full matrix.

[Long input proof](long-release.json) reaches 100,101 inputs and 121,433,369 bytes
in two segments. It keeps the account paused while a position remains unresolved;
it is a storage/accounting pressure test, not active trading over multiple days.
576 synthetic 131,000-byte HTTP error bodies create byte pressure and are not a
measured provider workload. The long binary predates test reorganization and API
visibility changes; rotation and accounting function bodies match the final
implementation. The final
release binary separately continues an old 100,000-input journal to 100,101,
preserving balances, retry identity and resimulation:
[final-build migration](legacy-migration.json).

[Baseline](baseline.json): the prior release stopped at exactly 100,000 inputs,
with 45,829,394 actual bytes, in 4096-event batches. Applying its previous
payload-plus-1024 accounting to the same recorded lengths predicts refusal at
input 46,668 in one uninterrupted owner, after 21,374,300 actual bytes. That latter
number is an arithmetic estimate, not a separately observed process stop.

## Recovery, failure and cost

Journal tests cover 12 SIGKILL points across first and subsequent rotations,
canonical manifest damage, sealed-file truncation, tail damage, missing/foreign
files, symlinks, an orphan containing facts, directory exclusion and poisoning
after failed publication. A single valid empty orphan header can be adopted;
multi-segment damage is preserved and refused. These are process-kill tests, not
power-loss hardware qualification.

[Current stream/cycle reports](stream.json) cover synthetic authenticated reference
and book peers, recovery without networking, rollover subscription retention,
explicit paper payouts and the existing fill/payout crash boundaries.

[Recovery observation](recovery.json) uses the same 100,000-input legacy fixture
and matching `paired-stream` release features. Maximum resident sizes were
106,807,296 bytes before and 50,479,104 bytes after. This is one cached
run per binary on a shared host, with elapsed time also recorded; it is not a
throughput, latency or recovery-time guarantee. An intermediate implementation
increased peak memory; bounded exact-size reads and removal of a whole-file
preflight fixed that observed regression before final validation.

The expensive full pressure cases can be requested with
`PM_PAIRED_LOG_STRESS=1 bash scripts/ci_paired.sh`; normal CI retains the fast
journal fault/unit tests. Full pressure commands were executed before being
wrapped by this opt-in switch. The extra input-count run is
`python3 scripts/smoke_paired_log.py --long`.

Still unqualified: 512-order / 4096-execution / 128-market account history caps;
full-history recovery cost; automatic repair of damaged chain tails; Linux and
multi-day operation; real feed entitlement and execution calibration. The prior
intermittent reference-peer retention failure remains unresolved, even though
the current stream gate passed. Two existing opt-in long tests,
`random_differential_full` and `kill_full_matrix`, were not run. No profitability
or industrial live readiness claim follows from these results.
