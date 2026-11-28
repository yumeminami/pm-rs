# Terminal order retention validation

Local macOS 27.2 arm64 evidence, 2026-11-29, extending `44f17e6`. This removes
the lifetime 512-order stop from the paired paper owner while retaining a hard
512-object resident bound. It adds no live trading authority.

| Gate | Rust pass events | Ignored |
|---|---:|---:|
| Default workspace and production constraints | 504 | 2 |
| Paired paper, debug/release/process kill | 577 | 2 |
| Paired stream and market cycle | 590 | 2 |
| Additional release matcher integration tests | 9 | 0 |

These are pass events across repeated build configurations, not unique tests.
See [validation.json](validation.json) for source, binary and log hashes. The six
prior paired scenarios and two crash prefixes retain their original state hashes.
No dependency manifest changed. The restored default release executable is byte
identical to the previous milestone; the feature-enabled paper binaries changed.

## Account and matching proof

[Release evidence](release.json) covers 550 quote/arrival/pause cycles over
137.5 seconds of synthetic event time, with fresh normalized books and reference
points. The engine creates 1103 orders in one account, archives 953, and ends with
150 resident orders. This is active automated order churn, not a wall-clock soak
or measured venue workload. Debug and release semantic reports are identical.

Three 10-share maker fills each cost 4 collateral units. After all three order
objects have been archived, two executions remain provisional and one final:
exposure cash is 88 and settled cash is 96 from an opening 100. Late finality
finalizes the first and reverses the second. The result is 92 cash, 20 settled
shares, zero reservations and no duplicate effects from repeated finality or
whole-file input retry. Archived execution rows and settlement identities remain.
Separate unit tests check taker fees on both finality paths, unchanged opportunity
consumption after reversal, malformed retirement evidence, waiting intents, live
orders below the cutoff, and reclaiming recent terminals at the hard resident cap.
Final and reversed executions remain immutable terminal states.

Matcher tests create more than 1100 identities while keeping an older live quote.
For conservative and optimistic models, subsequent fills match an unretired
control exactly. Previously consumed taker depth stays consumed, old/skipped IDs
remain forbidden after retirement and coverage gaps, and retirement cannot free
capacity occupied by live orders. These tests pass in debug and release.

## Crash and old-version continuation

[Crash evidence](crash.json) kills the real engine after retirement is synced but
before owner publication. Recovery at input 769 retains two live quotes and the
first provisional fill: 257 lifetime orders, 191 archived, 66 resident. Reserved
cash is still 8.016384; exposure cash remains 96 and settled cash 100. Continuing
the complete input file produces the same final account and byte-identical journal
as an uninterrupted run. Offline policy resimulation also agrees.

[Migration evidence](migration.json) uses the saved pre-retention release
executable to reproduce its 512-order ceiling. The new executable resimulates
that old log without changing its digest, then continues the same account to 1073
orders, 893 archived and 180 resident. Balances match the new-from-start run.
Order histories differ because the old owner missed 30 placements while at its
capacity limit. IDs are not reused and opening cash is not reset. After the first
version 2 retirement record, the old reader refuses the log.

[Stream/cycle reports](stream.json) cover the existing synthetic HTTP/WebSocket
peers, heartbeat, reconnect/fencing, offline recovery without networking, shared
account fills and paper payouts, including the existing fill/payout SIGKILL cases.
No real credentials or live orders were used.

## Reproduction and remaining limits

Run `bash scripts/ci_paired.sh`, `bash scripts/ci.sh`, and
`bash scripts/ci_paired_stream.sh`. The migration extension is
`python3 scripts/smoke_paired_retention.py --legacy-binary /path/to/old/pm-engine`
with a current `paired-paper` release executable. Full process reports can be
retained through `PM_PAIRED_EVIDENCE_DIR`, `PM_PAIRED_STREAM_EVIDENCE_DIR`, and
`PM_PAIRED_CYCLE_EVIDENCE_DIR`. Committed crash/migration files extract those
sections from the script reports; `release.json` retains the complete reference
scenario. The extra core check is `cargo test --release -p pm-oms --test sim --locked`.

Still bounded: 4096 executions, 128 markets/256 tokens, 4096 control IDs per stream
session, and the existing journal segment count. Recovery replays full history;
there is no constant-time recovery or latency/uptime guarantee. The previously
observed intermittent reference-peer retention failure remains unlocated even
though this stream gate passed. Real feed entitlement, resolution transport,
execution calibration, Linux and multi-day operation remain unqualified. The two
existing opt-in tests `random_differential_full` and `kill_full_matrix` were not
run. The prior 64 MiB/100000-input log pressure matrix and optional wall-clock
rollover extension were not repeated for this change. This is not industrial
live-trading qualification or a profitability result.
