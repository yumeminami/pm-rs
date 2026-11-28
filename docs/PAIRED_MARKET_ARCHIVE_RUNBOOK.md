# Settled paper market history

Cycle accounts now reclaim working-set capacity after a market is paid, both
inventories are redeemed, every execution is terminal, every order has finished,
and its stream subscriptions have been removed. This preserves the same cash
account and cumulative realized PnL. It allows more than 128 lifetime markets and
4096 lifetime executions; the resident limits remain 128 markets, 256 instruments
and 4096 executions. Unresolved holdings remain resident and can fill those limits.

Reclamation is automatic at input boundaries, starting at 64 resident markets or
2048 resident executions. It removes one eligible market per input. Its terminal
orders use the existing retirement mechanism; active quotes and waiting orders
in other markets keep their matching state and reservations.

`paired-info DIR` and controller INFO expose `market_archive` counts, cumulative
archived realized PnL and the archive hash chain. `execution_retention` reports
`allocated`, `archived`, `resident` and `resident_limit`. The existing `executions`
array contains resident rows; controller INFO further limits that array to 64.
`realized_pnl_micros` includes both resident and archived payouts. Inspect history
with the exclusive offline commands:

```sh
target/release/pm-engine paired-archive JOURNAL_DIR 1
target/release/pm-engine paired-execution JOURNAL_DIR 1
```

The first argument after the directory is an archive ordinal or lifetime execution
ID, respectively. Archive output includes original market metadata, resolution,
payout and all its execution rows. Missing identities return an error. Stop the
service normally before opening its directory with an offline command.

Old market IDs, slugs, conditions and either token ID remain reserved. A repeated
terminal execution status is harmless; a conflicting status fails without changing
cash. Paid conditions stay in public-result polling. A validated changed or
disappearing result latches the account halt without reversing or repeating payouts.
Unpaid expired conditions get alternating priority over paid history. Revisiting
all paid conditions takes longer as history grows; this is not immediate conflict
detection.

The immutable journal is the authority. Version 1/2 prefixes replay unchanged;
the first archive and subsequent records use version 3. Older binaries refuse
these records. Keep the complete journal and do not downgrade an archived account.
If an old account already occupies all 128 markets, apply a new `clock` input at
its current or later timestamp before admitting a new market. This reclaims an
eligible paid market. If nothing qualifies, it remains held at capacity.

The owner rebuilds a verified derived index under
`JOURNAL_DIR/evidence/paired-cache-v1-*`. It cleans only its exact flat cache
namespace while retaining the journal lock; unrelated evidence is preserved.
Missing or changed expected cache bytes stop the current owner. Restart rebuilds
the index from verified journal records. Unexpected names, symlinks or unknown
contents in the cache namespace are preserved and refused; investigate them
before restart. Never remove original journal segments to bypass an error.

The index has 4096 shards, each bounded to 4 MiB; capsules are bounded to 4 MiB,
with eight verified capsules cached in RAM. These are hard bounds, not allocated
disk reservations. Journal segments and history remain finite and disk errors
stop the owner. Index reads and writes are synchronous, and recovery still replays
the full history. There is no latency or constant-time recovery guarantee.

Reproduce the ordinary debug/release, retry and crash checks with
`bash scripts/ci_paired.sh`. For the larger single-account fixture:

```sh
cargo build --release -p pm-engine --features paired-paper,fault-injection --locked
python3 scripts/smoke_paired_archive.py --stress --crash --output /tmp/paired-archive.json
# Add --legacy-binary /path/to/pre-archive/pm-engine for old-prefix continuation.
```

The stress scenario has 160 markets and 5120 one-share fills, independently checks
the 3,172-unit final cash balance, and tests SIGKILL after archive commit but before
cache/state publication. It advances synthetic event time. It does not establish
real profitability, multi-day uptime, live order authority, real settlement
availability or fill calibration. See the [design](PAIRED_MARKET_ARCHIVE_DESIGN.md)
and [validation evidence](evidence/paired-archive/README.md).
