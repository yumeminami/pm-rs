# Paired paper log rotation

`paired-init`, `paired-apply`, `paired-info`, `paired-resim` and `paired-serve` use
the same account and event schema. No new command or configuration is required.
An existing single-file paired journal is compatible; its first file remains
byte-for-byte unchanged when it is sealed. Semantic state digests are unchanged.

After a file would exceed 64 MiB, the owner creates the next PMJ1 segment and
publishes `fact-chain.manifest`. Each sealed file is bound by length, SHA-256,
frame CRCs and a continuous sequence; the next header links to it. INFO's
`journal` object reports actual encoded bytes, segment count and the 4096-entry
input cache limit. Older retries load an identity block from the journal and still
reject conflicting input. Previously the cumulative payload-plus-1024 estimate
could reject input well before 64 MiB of actual storage, and the in-memory identity
table stopped at 100,000 inputs.

The directory lock covers validation, recovery and rotation. A crash that leaves
only a valid, linked next-segment header is recoverable. Published segments may
not be removed, renamed or edited. Multi-segment damage, including a torn active
tail, is preserved and refused. Do not remove a manifest or segment to force a
restart; retain the complete directory for diagnosis. Existing single-segment
auto-cut and placement-hold behavior remains. Generic live-journal `check --fix`
does not repair the opt-in multi-segment fact log. Stop/backup procedures still
apply to the entire journal directory.

This changes paper persistence only. The live-order writer still rejects this
format and no send, signing or redemption authority is added. Rotation seals
synchronously, so its I/O can delay the owner and trigger existing source-age
fences. All history is retained; recovery replays it in bounded segment buffers.
There is no constant-time recovery or wall-clock stability claim.

Limits still include 512 resident order objects, 4096 resident executions, 128 resident markets/256 tokens,
4096 control IDs per stream session, and 4096 segments. The latter is an upper
bound of 256 GiB, not a reserved disk budget; disk exhaustion remains a fatal I/O
error. Monitor actual bytes and disk space. [Settled-market archival](PAIRED_MARKET_ARCHIVE_RUNBOOK.md)
now removes the lifetime market/execution ceiling when paid holdings qualify for
retirement. Long paper operation still needs settlement availability, real feed
credentials, fill calibration and sustained-run evidence. The later
[clock correction](evidence/paired-clock/README.md) addresses one captured cause
of false reference fences; log rotation itself makes no timing change.

[Order retention](PAIRED_ORDER_RETENTION.md) now archives terminal owner/matcher
objects in place. It preserves active quotes, executions and account balances and
records retirement in the same durable input commit. Order count can exceed 512
over time; resident objects still have a hard bound. The immutable log is the
complete order history; INFO includes only resident orders and cumulative counts.

Run `PM_PAIRED_LOG_STRESS=1 bash scripts/ci_paired.sh` for legacy parity, bounded
log pressure in debug and release, exact old-input retry, and a SIGKILL after payout
in a multi-segment journal. Without that flag, normal CI keeps the fast journal
unit/fault tests; large-file pressure adds several minutes per debug run on the
local host and is explicit to preserve the existing CI time budget.
The pressure fixture carries a real simulated 10-share fill through
rotation: pending cash is 6 units from an initial 10; a later winning payout leaves
16, with 6 realized. Large synthetic HTTP error bodies exercise byte pressure;
they do not represent measured provider traffic.

For the additional input-count proof:

```sh
python3 scripts/smoke_paired_log.py --long --output /tmp/paired-log-long.json
```

It processes more than 100,000 inputs and checks recovery/resimulation and retry
after cache eviction. It advances synthetic event time, not a real multi-day run.
`--legacy-binary PATH` creates the prefix with a prior compatible executable before
the current executable continues it. See the [design](PAIRED_LOG_DESIGN.md) for
publication ordering, failure behavior and deferred snapshot work.

Checked local results and binary/source identities are in
[the validation evidence](evidence/paired-log/README.md). The long input proof
keeps one account paused while a position is unresolved; it tests storage and
accounting continuity, not sustained active quoting or market profitability.
