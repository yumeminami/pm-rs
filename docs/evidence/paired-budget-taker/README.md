# Paired cash-budget execution acceptance

2026-11-29, base `ae94a8af59aa2ff9ded6337c19acfbcb546cd39d`.
The [validation manifest](validation.json) records the exact code patch, source
hashes, binaries, environment, test totals and artifact hashes. The
[design and operator contract](../../PAIRED_BUDGET_TAKER.md) describes selection.

## Behavior

The paired owner accepts the shared explicit budget profile after pause/drain.
Waiting takes reserve gross cash and the fee bound without entering the matcher.
Qualified FOKs use the existing typed budget intent, cash-ceiling risk and shadow
depth matcher. Makers remain share orders. Zero caps disable that symbol's taker.
Actual shares, cash and per-price modeled fees enter the existing shared ledger;
an improved-price fill above the nominal share target is not a false overfill.

Order diagnostics read immutable intent terms and execution totals, retaining
their meaning after parameters change. Finality, reversal, terminal order
retirement and paid-market archival preserve the same money and historical
identities. The existing taken flag survives a reversed fill and order retirement.
No new matcher, ledger, dependency, thread or unsafe code was introduced.

## Verification

The new deterministic tests cover pending latency/depth, cents/minimum/fee bounds,
BTC/ETH selection, zero-cap forged operations, unchanged maker intents, shared
funding, full-cash depth, atomic multilevel FOK rollback, repeated public depth,
actual per-price fees, final/reversed/duplicate executions, changed parameters,
order retirement, payout and market archival. Normal replay and policy resimulation
are checked against the same resulting state. Eight tests replace one obsolete
paired-profile rejection test. The all-feature `pm-engine` + `pm-ctl` + `pm-ledger`
suites each report **365 passed, 0 failed, 11 ignored** in Debug and Release. Those
11 existing isolated fixtures were not invoked separately in this milestone;
none of the new tests is ignored. Totals and raw logs are retained in the manifest.

Both `scripts/ci_paired.sh` and `scripts/ci_paired_stream.sh` are recorded in
[commands.json](commands.json). They include Debug/Release unit, integration and
real-process gates. Default, auto-strategy, paired-paper/paper and all-feature
Clippy checks deny warnings. The existing parameter, maker, order-history,
market-history, public-resolution and continuous cycle scenarios remain in these
gates. The optional long segmented-log stress mode was not selected.

[Debug compatibility and crashes](legacy-budget-debug.json) and
[Release compatibility and crashes](legacy-budget-release.json) check actual
SIGKILL before and after parameter commit and before and after fill commit.
Before-commit recovery equals the untouched prefix; after-commit recovery equals
the uninterrupted control account. Retrying reaches exactly the same journal bytes
and state without a duplicate execution. Both conservative and optimistic models
have independent final/reversed amount checks; insufficient cash depth produces
zero execution. Reports match across profiles after removing executable hashes.

Frozen `ae94a8a` readers produce and verify the unchanged no-budget parameter
prefix. They refuse the first explicit budget profile in normal recovery and
resimulation. The [Debug](legacy-shares-debug.json) and
[Release](legacy-shares-release.json) share-path checks also preserve old prefixes
and new continuations under both readers. CI reports without a supplied legacy
binary label those optional checks false; the compatibility reports above run them.

| Isolated budget fill | Micros | Human units |
| --- | ---: | ---: |
| Original gross cash budget | 400,000 | 0.40 |
| All-in reserved ceiling | 448,192 | 0.448192 |
| Nominal / protected minimum shares | 2,000,000 | 2 shares |
| Actual shares at improved 0.10 ask | 4,000,000 | 4 shares |
| Modeled cash fee, rate 0.10 | 36,000 | 0.036 |
| Final cash from 10.00 opening cash | 9,564,000 | 9.564 |

The continuous service checks use actual local WebSocket peers and control
processes in [Debug](ci-stream/budget-debug.json) and
[Release](ci-stream/budget-release.json), plus the corresponding
[Debug](ci-stream/budget-crash-debug.json) and
[Release](ci-stream/budget-crash-release.json) SIGKILL runs. They retain a prior
ten-share maker fill costing 4.00, publish budget parameters through control,
restart paused, wait for post-latency improved depth and add the four-share budget
fill. Both profiles end with **14,000,000 provisional Up share micros**, exposure
cash **5,564,000**, and zero reserved cash. A further restart/resume does not retake.
Offline binaries without streaming features replay/resimulate the service logs.
The crash run kills both the earlier maker commit and the new budget fill commit.
Source-gap, provider-failure, private credential-file, stale-session and canary
checks retain their existing scope in the normal service runs.

The market archival unit case starts with 100.00, spends 0.40 plus 0.036, pays
four winning shares and finishes at **103,564,000 cash micros**. Sixty-four later
empty windows cause archival of the first market. Historical duplicate finality
is idempotent, conflicting reversal fails, and recovery/resimulation preserve the
exact cold execution and cash. This is a lifecycle/accounting example, not a return.

## Retained failure and limits

The initial continuous fixture used spaces in a resume approval token and was
refused by strict control parsing. The [failure log](failures/invalid-control-fixture.log)
is retained. Only the fixture token was corrected; no input guard or deadline was
relaxed. The final CI gates use the corrected fixture and additionally assert the
retained ledger inventory after restart.

All new inputs and fills are synthetic. The fee formula is a configured paper
assumption; actual authenticated receipts remain authoritative and may differ.
No new SDK/signing result, live placement qualification, real-input Python
comparison, independent fill calibration, speed improvement or FVM replication is
claimed. No live orders were sent. Recorded real-input comparisons, fresh forward
evaluation, recovery checkpoints, Linux and sustained operations remain open.
