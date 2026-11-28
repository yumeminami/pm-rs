# Settled-market archive validation

Local macOS arm64 validation on 2026-11-29, extending `23fa095b939ac9138d6982c8f2d0cb06bfb11636`.
Cycle paper accounts can now exceed the old lifetime market and execution limits
without reopening cash or forgetting retired identities. The
[design](../../PAIRED_MARKET_ARCHIVE_DESIGN.md) specifies the journal commit,
derived-index publication and replay contracts; the
[runbook](../../PAIRED_MARKET_ARCHIVE_RUNBOOK.md) covers operation and inspection.

## Single-account result

The final release with fault injection processed 160 synthetic five-minute
markets and 5120 one-share maker fills. Each fill costs 0.4 collateral and pays
1 at the fixture's explicitly reported winning result. Independent expectations
are therefore 3072 realized collateral and 3172 final cash from an initial 100.
Every end-state inventory and reservation is zero. These deliberately constructed
winning outcomes are accounting evidence, not a return forecast or calibrated
execution model.

| Quantity | Final observed value |
|---|---:|
| Lifetime markets | 160 |
| Archived markets / resident markets | 97 / 63 |
| Lifetime executions | 5120 |
| Archived executions / resident executions | 3104 / 2016 |
| Allocated orders / resident orders | 480 / 189 |
| Final cash, micro-units | 3,172,000,000 |
| Realized PnL, micro-units | 3,072,000,000 |
| Recorded inputs | 6561 |
| Normal journal bytes | 56,430,400 |

The final state SHA-256 is
`9be5101effc31b1a8f756023345238aff151fcca07bc864dcabea8f8561950e6`.
Recorded replay, policy resimulation and full input retry agree. Archive ordinal
1 and both archived/recent execution inspection commands return the expected
rows. Conflicting late terminal evidence is rejected without changing the log.
The complete [stress report](stress.json) includes exact counts, journal hashes,
executable identities and measurements.

## Migration and interrupted publication

A saved pre-archive executable first populated the old maximum of 128 markets
and 4096 executions. The new reader resimulated that version-1/2 prefix to the
identical state digest. One clock input reclaimed a paid market before new
admission; continuation reached the same final balances. The migrated journal
has two segments and 69,805,034 bytes, exercising archival across log rotation.
The old executable refused the new version-3 history.

A separate real process was killed with SIGKILL at
`after-paired-market-archive-commit`, after the archive record was synced but
before cache/state publication. Recovery returned input sequence 2585, one
archived market, 32 archived executions and 1,309,600,000 cash micro-units.
Continuation produced the exact normal final state and identical journal files;
full policy resimulation also passed. No account was reinitialized to continue.

The ordinary 66-market fixture additionally passed debug/release parity and the
same process-kill boundary. Its [reports](archive.json) contain 132 executions,
three archived markets, exact late-conflict rejection and identical replay/retry.

## Boundary and regression checks

The Rust tests cover redeemed-inventory retirement, cash/fees and unrelated
provisional holds; identity membership and absence; every shard address; missing,
truncated, reordered and changed shards; capsule corruption; symlinks and unknown
cache files; cache bounds and eviction; interrupted publication; owner-bound
preparations; and rebuild from durable history. Missing/corrupt required history
poisons the active owner before any additional input is committed.

Owner tests cover 140 markets with both final and reversed executions, all
historical identity namespaces, duplicate/conflicting finality, changed or
disappearing archived results, and byte-identical recovered state. Unpaid,
provisional, active/waiting and still-subscribed markets cannot retire. Forged or
omitted archive evidence and mismatched historical input contexts are refused.
Polling tests keep unpaid conditions from being starved by paid history.

| Local gate | Result | Rust pass events |
|---|---|---:|
| `scripts/ci_paired.sh` | Passed | 607 |
| `scripts/ci_paired_stream.sh` | Passed | 628 |
| `scripts/ci.sh` | Passed | 508 |
| Release incremental SHA-256 unit tests | Passed | 2 |

These are pass events across configurations, not counts of unique tests.
The two existing opt-in tests `random_differential_full` and `kill_full_matrix`
remained ignored. All six original paired scenario reports match their previous
goldens. The [regression reports](regressions.json) retain order churn, stream
authentication/heartbeat, source faults, cycle payouts/conflicts and committed
fill/payout kills. Core purity/layer probes, Clippy, dependency audit and default
production checks passed. No dependency manifest changed.

The paired gate's local log spans 888.726 seconds. Together with the other serial
gates, this exceeds the old CI job allowance, so the workflow timeout is now 40
minutes. The larger stress fixture remains an explicit command. This changes the
job limit; it does not establish Linux runner timing or spend additional CI time
by itself.

## Measurements and limits

On an Apple M4 with 16 GiB RAM, final normal batch application took 74.615 seconds;
the complete stress/migration/crash scenario took 478.102 seconds. Maximum child
RSS reported across that scenario was 95,125,504 bytes (about 90.7 MiB), including
the legacy subprocesses. Application timing includes journal sync and reopening
between bounded input batches. These are observations on a local cached
filesystem, not isolated throughput, latency or memory guarantees.

[Validation metadata](validation.json) records source/log/report hashes, compiler,
binary snapshots and omitted checks. The default executable was restored and
separate paper/stream/fault-injection binaries were saved locally. The final
stress state, migration result, input fixture and normal journal also match the
earlier development build; no performance comparison is claimed between them.

This advances synthetic event time and is not a continuous wall-clock soak.
Real feed entitlement, public result transport, real execution calibration, Linux
execution and live trading qualification remain outstanding. Unresolved holdings
still consume finite resident capacity, index reads/writes block the serial owner,
paid-history polling intervals grow, and recovery still replays all history. The
optional stream dependency-budget exception is unchanged. No real order or chain
transaction was sent.

To reproduce the larger proof, build with `paired-paper,fault-injection` and run
`python3 scripts/smoke_paired_archive.py --stress --crash --output /tmp/archive.json`.
Add `--legacy-binary /path/to/pre-archive/pm-engine` for the migration proof. The
script retains its temporary evidence on failure and removes it on success;
reports record the hashes needed to compare a deterministic rerun.
