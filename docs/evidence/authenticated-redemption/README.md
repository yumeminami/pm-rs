# External redemption accounting

The local Debug and Release protocol/crash gate passes for complete ExchangeV3
Router redemptions with positive amounts. Production placement remains held. This is
synthetic loopback evidence, with no live transaction or order submission and no
Linux execution. The [route contract and operator procedure](../../AUTHENTICATED_REDEMPTION.md)
describe the supported module addresses and deliberate compatibility limits.

## Money and process boundaries

The independent PyCryptodome fixture burns 5,000,000 and 3,000,000 share micro-units
for exact payouts of 1,666,666 and 2,000,000. The authenticated owner begins with
10,000,000 cash, spends 3,200,000 on those shares and pays 48,000 in cash fees.
Import therefore produces 10,418,666 cash and zero converted inventory.
No rounded per-share rate is substituted for the actual payout.

The owner test refreshes balances and authorization, then reserves and signs a
new-instrument order that the pre-redemption cash could not fund. Stale samples
cap available cash at the old 6,752,000 amount. New orders and new execution IDs
for converted positions are rejected; known execution retries retain their old
behavior. Block cuts before and after the conversion reconstruct the appropriate
cash and inventory, and a conflicting hash at the conversion height is refused.

Both [Debug](debug.json) and [Release](release.json) run normal import, SIGKILL
before commit, and SIGKILL after commit. Restart before commit retains 6,752,000;
restart after commit yields 10,418,666. An exact retry leaves every journal byte
unchanged. Offline INFO and policy resimulation match exactly. A valid-looking
replacement finalized anchor is rejected before append. The frozen `6112930`
reader accepts the preceding signed-account prefix and refuses the new record.

Each profile makes exactly 80 read-only RPC calls through two local providers.
The reported case durations cover each entire small fixture case; they are not
startup latency percentiles or a service recovery SLA. See [ci.log](ci.log) and
the binary hashes in the two JSON reports. The gate is reproducible with
`scripts/ci_redemption.sh` and a frozen pre-redemption reader.

## Workspace regression and fixed-corpus recovery

The final serial workspace matrices pass. Counts overlap between configurations;
they must not be added as unique coverage. [Commands, environment and source
patch hash](validation.json) are recorded with the test output logs. Trailing
whitespace and final blank lines are normalized in the affected logs; their
original hashes are also retained. Recovery stdout and resource files are exact.

| Configuration | Passed | Explicitly ignored |
| --- | ---: | ---: |
| [Debug, all features](workspace-all-debug.log) | 737 | 5 |
| [Debug, default features](workspace-default-debug.log) | 542 | 3 |
| [Release, all features](workspace-all-release.log) | 737 | 5 |

The ignored counts include the redemption seed entry point, which the separate
protocol gate executes in both profiles. Other ignored cases retain their
existing opt-in status. Clippy passes with warnings denied for all-feature and
default builds; format, layer/self-test, core-purity, design-comment, venue-word,
tracked-target and Debug/Release production checks also pass. See
[static.log](static.log). The original parallel freshness failures are retained
below, with a link to the subsequent fix.

The shared receipt parser also runs on the unchanged 32,011,192-byte execution-
retention service corpus. Both profiles preserve the complete earlier reference
stdout (`ac401adb…`) and every PMJ byte (`fc75c1b5…`):

| Profile | INFO | Offline resimulation |
| --- | ---: | ---: |
| [Debug](recovery-debug/results.json) | 57.500 s | 57.267 s |
| [Release](recovery-release/results.json) | 6.562 s | 6.469 s |

The unchanged deadline is 60 seconds. These are single warm-filesystem runs
without concurrent builds or profilers; OS counters and exact output accompany
each result. The prior comparable observations were 57.782 / 57.484 seconds in
Debug and 6.573 / 6.042 seconds in Release. They are not latency percentiles.
Debug still has only about 2.5 seconds of margin. This old corpus has no new
redemption records; new-record recovery is covered by the small process gate.

## Failures retained during validation

The initial shared-account change incorrectly blocked a paper archive fixture
that inserts an old closed instrument. Restricting that insertion guard to the
new verified-conversion closure preserves paper's prior behavior. The original
failure is retained in [initial-regressions.log](initial-regressions.log).

The all-feature engine suite also failed its existing 513-order scan freshness
assertion twice under test concurrency, including with two workers; see
[parallel-two-workers-failure.log](parallel-two-workers-failure.log). The
[isolated comparison](scheduler-comparison.json) passes on both frozen prior
and new executables, taking 13.844 s and 13.872 s respectively. This does not
establish that the old full parallel suite would also fail, nor does it qualify
scan freshness under load. No production deadline was enlarged and no test was
disabled. This was an unresolved load/deadline limitation at this commit.

The subsequent [resident discovery commit change](../discovery-commits/README.md)
identifies repeated per-order syncs as the measured bottleneck. It keeps the
three-second deadline and ordinary record format. The formerly failing Debug
engine suite now passes at both default concurrency and two workers; an actual
512-order HTTP read is measured from before preparation. The historical results
above and their validation manifest have not been replaced with those new results.

Using the global `RUST_TEST_THREADS=1` variable initially broke an existing
subprocess-output parser: Rust's child harness printed `CHECK` after a test-name
prefix, so the parser could not find its line. That failure and the two resulting
poisoned-lock failures are retained in
[inherited-serial-env-failure.log](inherited-serial-env-failure.log). Removing
the inherited variable and passing `--test-threads=1` to the parent harness passes
[all six journal cases](serial-args-torn-kill.log), without code changes.

An early process fixture put its RPC JSON file inside the account root. The
account correctly rejected the unknown directory entry; the fixture now lives
beside the account. [Failure log](fixture-path-failure.log).

## Remaining scope

CTF adapters, direct module calls, AutoRedeemer, partial conversions, zero-amount
owned batch legs, automatic redemption request/result scheduling and market /
instrument retirement remain open. New conversion records are capped at 256;
all converted instruments stay registered. A conversion older than the retained
execution cut is refused because the aggregate history cannot prove its ordering.
The new owner test does not exercise conversion after execution retirement or an
active automatic policy cycle. Long-running operation, deployed-bytecode and
live-wallet qualification have not been established.
