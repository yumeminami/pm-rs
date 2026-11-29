# Resident-order discovery commit groups

This change removes repeated per-order journal syncs from resident-order trade
scans. It preserves kind-6 record bytes, exact accounting, the three-second
admission deadline and the thirty-second head-pass age. History-enabled automatic
accounts use a separate asset-scoped path, which this change does not optimize.
The [design and reproduction procedure](../../AUTHENTICATED_DISCOVERY_COMMITS.md)
define the 32-record / 2 MiB group bounds and the valid-prefix crash contract.

## Measured problem and comparison

The baseline is production code from `dda7e59` with diagnostic test instrumentation.
The [isolated capacity run](before-measurement.json) spends 2.024 s preparing
512 Start records and 2.016 s publishing their pages, before allowing any HTTP
time. The test's ordinary helper starts the completion clock after preparation,
so its passing result does not establish the real three-second admission bound.
The [initial optimized capacity run](after-measurement.json) spends 0.066 s and
0.123 s on those phases. Seed time is recorded separately and is outside admission.

An actual 512-row loopback response with a valid declared limit of 1,000 is tested
on frozen executables of both implementations. The unchanged implementation
[fails its admission watchdog](before-http.log), after spending 2.061 s preparing
the read. It did not emit a successful read-completion measurement. The changed
implementation [passes](after-http.json): preparation 0.065 s, worker result
1.011 s, complete publication 1.090 s, one HTTP request and fresh coverage for
all 512 orders. These values share the original admission clock; they are not
independent intervals to add together.

The measurements are individual warm-filesystem runs on an Apple M4 / Mac16,12,
16 GiB, macOS 27.2 (26B118), Rust 1.93.0, with no concurrent build or profiler.
They establish this synthetic case, not latency percentiles or a network SLA.
The JSON files include frozen executable hashes; total harness duration includes
seeding and replay and must not be confused with admission latency.

The final [Debug](discovery-debug.json) and [Release](discovery-release.json)
process gates repeat the valid HTTP case on the final source, building both
profiles before measurement. Each makes one request and covers all 512 orders:

| Profile | Start preparation | Worker result available | All pages published |
| --- | ---: | ---: | ---: |
| Debug | 0.065 s | 1.039 s | 1.112 s |
| Release | 0.060 s | 0.187 s | 0.243 s |

All columns are elapsed time from admission. The [recipe output](ci-discovery-final.log)
also records capacity scheduling and all process crash cases in both profiles.

## Accounting and crash contract

The large-record oracle publishes 33 independent order projections with 1,000
trades each, exceeding the journal's 4 MiB round limit in aggregate. Grouped and
sequential publication produce identical journal bytes and account summaries.
This separately exercises the byte bound; it does not model one HTTP body with
33,000 rows. Invalid membership, duplicate IDs, unknown orders and an existing
uncommitted writer round are rejected before the group can publish a prefix.
Economic merge conflicts still become durable alarms without discarding valid
observations for another order.

The process fixture seeds 33 signed orders with 10,000,000 cash micro-units and
145,200 held. A normal completion recovers all 33 observations. SIGKILL before
the first group commit recovers zero; killing after sync or after application
recovers 32. Retrying completes all 33 without duplicate observations or changed
holds. REST observations leave cash unchanged and financial work pending.
The frozen `6112930` reader accepts every new journal prefix and produces exactly
the same INFO output. Offline resimulation agrees and all read operations leave
journal bytes unchanged. A group is not an atomic business transaction: a real
partial disk write may leave any valid record prefix, and restart grants no
fresh-coverage authority.

## Regression coverage

The formerly failing 513-order scheduler assertion passes in complete
all-feature engine runs at default test concurrency and in library runs with two
workers, in both Debug and Release. The production deadlines are unchanged.
`RUST_TEST_THREADS` is unset so child test processes retain their normal harness
format. Counts overlap and must not be added as unique coverage.

| Engine configuration | Passed | Explicitly ignored |
| --- | ---: | ---: |
| [Debug, all features, default concurrency](engine-all-debug.log) | 282 | 5 |
| [Debug library, all features, two workers](engine-all-debug-two-workers.log) | 200 | 5 |
| [Debug, default features](engine-default-debug.log) | 97 | 2 |
| [Release, all features, default concurrency](engine-all-release.log) | 282 | 5 |
| [Release library, all features, two workers](engine-all-release-two-workers.log) | 200 | 5 |

The full all-feature configurations each include 73 crash integration cases.
The two new ignored cases are explicitly executed by the separate discovery
process gate in both profiles. Existing execution-capacity, execution-service
seed and redemption-seed cases keep their previous opt-in status; their entire
protocol gates are not rerun for this change. The changed engine is covered here;
the earlier full workspace matrices remain recorded with the redemption change.

Workspace Clippy passes with warnings denied under all features and default
features. Format, layers and their self-test, core purity, design comments and
their self-test, venue-word, tracked-target and Debug/Release engine production
checks pass. [Exact commands](commands.json) and
[source-patch identity](validation.json) accompany the output logs.

Text logs have trailing whitespace and final blank lines normalized for repository
checks. [Original and stored hashes](log-normalization.json) identify every changed
capture; `log_sha256` in the original process reports refers to the unnormalized
capture. Recovery JSON stdout and resource files retain their exact bytes.

## Fixed-corpus recovery

The replay regression also uses the unchanged 32,011,192-byte execution-retention
service corpus. Both production `auto-strategy` builds
preserve complete reference stdout (`ac401adb…`) and every journal byte
(`fc75c1b5…`), using offline commands without a concurrent build or profiler:

| Profile | INFO | Offline resimulation |
| --- | ---: | ---: |
| [Debug](recovery-debug/results.json) | 58.438 s | 57.623 s |
| [Release](recovery-release/results.json) | 6.617 s | 6.291 s |

The deadline remains 60 seconds. These are single warm-filesystem measurements,
not latency percentiles. The preceding change recorded 57.500 / 57.267 s in Debug
and 6.562 / 6.469 s in Release. This establishes exact replay within the current
bound, not a measured recovery speedup. Debug INFO has only about 1.6 seconds of
margin. The old corpus has no grouped-publication crash scenario; the separate
process gate above exercises those boundaries.

## Validation mistakes retained

The first HTTP fixture reused a helper declaring a 100-row limit while returning
512 rows. Both implementations correctly failed coverage. Their
[before](before-http-invalid-limit.json) and
[after](after-http-invalid-limit.json) timings are retained only as invalid-input
trials; they are not successful-scan performance evidence. The valid response
comparison above supersedes them.

A baseline checkout was initially built into the current checkout's target
directory. Cargo then reported the current target fresh while returning the
baseline executable. The duplicate hash and absent group-commit diagnostic string
exposed the reuse before it was measured as an optimized candidate. The
[artifact metadata](target-alias.json) and
[forced package rebuild](target-alias-rebuild.log) are retained. Subsequent frozen
executables had distinct verified hashes. Alternate source roots must have
separate target directories.

## Limits

All HTTP and process fixtures are local and synthetic. No live orders or
transactions were submitted, Linux was not executed, and production placement
remains held. Automatic redemption scheduling, supported-route expansion,
instrument retirement, sustained operation and live qualification remain open.
This resident-order fix does not qualify the complete automatic trading loop.
