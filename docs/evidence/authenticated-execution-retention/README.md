# Initial execution retention evidence

The subsequent [Debug and Release service acceptance](../recovery-history-pages/README.md)
now passes the unchanged deadlines. The results and failures below describe the
initial implementation and remain preserved.

The authenticated owner now retires verified Final executions without forgetting
their money, fees, risk progress or receipt anchors. The resident limit stays
4,096. The complete [Release service scenario](release-service.json) passes;
the unchanged 60-second Debug recovery gate remains open. Production placement
remains held. See [validation.json](validation.json) and the
[contract](../../AUTHENTICATED_EXECUTION_RETENTION.md).

The scenario seeds 4,000 receipts through the real owner and two-provider receipt
verifier, then discovers and settles another 128 through the continuous service.
It does not send all 4,128 through network peers. The strategy stays paused with
unavailable feeds; no POST or cancellation is sent. This is receipt maintenance
and recovery evidence, not strategy execution or a soak test.

| Observation | Release |
| --- | ---: |
| Lifetime verified receipts | 4,128 |
| Retired / final resident executions | 2,112 / 2,016 |
| Maximum resident count observed by control queries | 2,047 |
| Initial / SIGKILL restart readiness | 10.350 / 15.348 s |
| Cash / cash fees, in micro-units | 9,830,752 / 4,128 |
| Inventory for each asset, in micro-units | 206,400 |

Restart preserves pending receipt work and remains paused. An old archived
receipt does not book twice; a changed finalized anchor is refused before commit.
Complete offline info and policy resimulation agree, and journal hashes remain
unchanged. The frozen `6112930` reader accepts the prefix immediately before the
first execution retirement, then refuses the prefix including that single new
record. Both prefix reads leave bytes unchanged. The [service log](release-service.log)
and [seed log](release-seed.log) record the completed run.

## Retained failures and measurements

On a separate unchanged 25,621,689-byte owner corpus, Release info takes 8.291 s
and resimulation 7.828 s with identical full output. Debug info is killed at
60.004 s; its journal remains unchanged. These are single local copied-file
measurements, not cold-cache benchmarks or latency percentiles.
[Initial recovery results](initial-recovery.json).

A separate sampled diagnostic completes Debug info in 100.541 s with the same
output. It does not satisfy the gate. Historical order open/close dominates both
CPU samples; repeated JSON conversion and hashing are material. The
[profile result](initial-profile.json), compressed samples at
[30 seconds](initial-sample-30.txt.gz) and [70 seconds](initial-sample-70.txt.gz)
are preserved. Subsequent optimization must retain this failed baseline.

The stale-allowance regression first failed because an old shared authorization
prevented retirement despite fresh balances. Bounded later-debit cuts now retain
the restriction without pinning capacity. The [before log](stale-allowance-before.log)
and [13 passing history regressions](history-regressions.log) preserve that change.

Two fixture errors were corrected: omitted required strategy source configuration,
and expecting an inner unknown-variant message hidden by an untagged parser.
Their [configuration failure](fixture-missing-sources.log) and
[message-assertion failure](fixture-refusal-message.log) remain recorded. The
final compatibility check uses adjacent validated prefixes instead of relying
on that inner error text.

## Reproduction and remaining work

Build `pm-engine`, `pm-ctl` and its library test executable with `auto-strategy`.
Build the legacy reader from `6112930b35d97a3f1ceea3d66b5eabddc56d54ab` in a
separate target directory. Finish compilation before running:

```sh
python3 scripts/smoke_execution_history.py --binary /path/to/pm-engine \
  --seed-test /path/to/pm_engine-test-executable \
  --legacy-binary /path/to/frozen-6112930/pm-engine \
  --output /tmp/execution-history.json
```

Full workspace Debug/all-features, Debug/default and Release/all-features report
721, 532 and 721 passing tests respectively; these groups overlap. The service
workflow explicitly runs the ignored seeded-account case. The separate
4,128-receipt owner test is opt-in and is not counted in this ordinary matrix.
Other ignored stress cases remain skipped. Static, layer and production checks pass; exact scopes and log hashes
are in validation.json. Linux has not been executed here.

This result does not remove per-order discovery limits, instrument/market bounds,
linear lifetime replay, settlement/capital-reuse gaps, sustained-operation work
or live venue qualification. Debug service acceptance remains incomplete.
