# Authenticated order-chain evidence

Base: `02d1354`. [Design, contracts and operator commands](../../AUTHENTICATED_LOG_SEGMENTS.md).
Typed order logging now keeps one writer issuer and outbox across bounded new
files. Recovery validates linked segments and reconstructs global Prepared
identities, including held backup inventories. The final active order segment
retains eligible backup-before-truncate recovery. The fact-only format and API
remain separate. No production placement qualification or automatic resend is
introduced.

## Authority, boundaries and recovery

The journal Debug and Release suites each passed 184 test occurrences, including
compile-fail contracts; the exhaustive `kill_full_matrix` remains ignored. New
cases verify:

- Public/private Prepared and Cancel use exact, once-only request bytes across
  rotation. An old commit cannot release a later pending request; a different
  writer's proof is refused. A recovered queue has no historical send authority.
- Actual 64 MiB capacity, a complete 4 MiB buffered round, rejected invalid and
  duplicate appends before publication, sequence exhaustion, segment capacity
  and poisoned publication. An actual 65 MiB legacy first file stays intact and
  rotates only before its next new round.
- Global identity rejection across files and held backups, private receipt
  redaction, changed run IDs, last-file cut evidence and holds surviving another
  rotation. Sealed/tail corruption, gaps, hidden frames, malformed payloads,
  wrong manifests, symlinks and ambiguous orphans refuse without rewriting them.
- Replay rechecks a sealed hash even if changed bytes have valid frame CRCs;
  a failed reader cannot resume. Its immutable borrow prevents writer mutation.
- Fifteen independent-process SIGKILL scenarios cover the six rotation stages
  both before and after an existing chain, plus backup/note/truncate publication
  in the second segment. Reopening neither loses committed Prepared identities
  nor reconstructs send permits. SIGKILL is not a storage power-loss experiment.

Both engine library profiles passed 157 tests. Added integration cases complete
pending authenticated replies and execution accounting from older segments
exactly once; later replay failure cannot publish an interrupted derived fact.
Automation resimulation also crosses SegmentStart boundaries without changing
its semantic digest. All-feature and minimal `auto-strategy` Clippy passed.

## Independent process scenarios

The configured-account scenario seals five times around placement, recovery,
cancellation and settlement, producing six files. Release uses session signing
(format 5); Debug uses owner signing (format 4). Independent Python peers check
HMAC, clock, balances, authorization and receipt flows. Each sends exactly one
POST and one DELETE. Final cash is 7,970,000 micro-units, inventory 5,000,000 and
fees 30,000. Credential deletion does not prevent offline replay; signatures and
credential canaries are absent from every segment. INFO remains identical at
each seal. The previous binary reads the clean legacy prefix and refuses the
published order chain without changing files.

The separate fact scenario produces 77,858,046 bytes in two bounded segments,
retains an unresolved fill and retry history, then books a paper payout. Both
the new and previous binaries recover and resimulate the final fact chain with
the same state digest. This is synthetic paper compatibility, not realized
trading profit.

## Recovery cost and failed trials

Apple M4, 16 GiB, macOS 27.2 ARM64, Rust 1.93.0. Final-script warm runs with no
concurrent builds or profilers; `/usr/bin/time -l` supplies child wall time and
RSS. These are individual observations, not latency percentiles. The earlier
script trial is retained separately in `chain-release/`.

| Profile and history | INFO seconds / peak MiB | Resimulation seconds / peak MiB |
|---|---:|---:|
| Debug, unchanged legacy file | 58.83 / 15.70 | 59.30 / 15.69 |
| Release, unchanged legacy file | 3.32 / 8.67 | 3.33 / 8.70 |
| Release, same history sealed into a chain | 3.43 / 8.58 | 3.46 / 8.69 |

Every completed healthy-history output above matches the previous binary's
exact stdout SHA-256
`d6facc9cf77ce49a71b1fb84168339cf6034e665f67ad6d3cc86fcd8df256ed8`.
Release repair takes 3.46 seconds with 8.59 MiB peak RSS, preserves the exact
damaged active-file backup and reports the expected placement hold. A later
seal, reopen and resimulation retain that hold and the original account state.

**Large-history Debug sealing did not pass:** `journal-rotate` exceeded the
unchanged 60-second deadline and its process group was killed. The helper did
not reach its later replay/repair checks in that run. Small-chain Debug account
and journal tests do not erase this recovery-budget failure. No timeout increase
or faster compiler profile was substituted for the failed result.
To separate sealing from replay, a Release process prepared another copied
two-file chain. Debug INFO on that valid chain also exceeded 60 seconds, with
all PMJ hashes unchanged; resimulation was not reached. Both failures remain
open performance gates, despite successful Release and small-chain checks.

The first all-feature Debug engine process suite also failed: its authenticated
test proxy hit a two-second upstream read timeout, and the order stayed
`CancelInFlight`. The unchanged isolated test passed on retry. The initial
failure log is retained; that retry alone neither identifies the cause nor
establishes a fix. No cancellation or financial check was relaxed.
The subsequent default `scripts/ci.sh` passed, including all 73 process tests:
584 pass occurrences across its invocations and two configured skips (the full
crash matrix and 600k-decode random differential loop). This successful rerun
does not root-cause the earlier proxy timeout. The dependency-count script still
reports the existing missing release roots `pm-kill` and `pm-recorder`.

Rebuilding the final source reproduces both measured engine binaries and the
associated client/mock hashes. [validation.json](validation.json) records the
base, source-diff hash, configurations, binary and artifact hashes, failed gates
and final check counts. The overall result is functional progress with open
performance/qualification gates, not production readiness.

## Reproduction

Build without fault injection for the account and timing scenarios:

```sh
cargo build -p pm-engine -p pm-ctl -p pm-mock-exchange --features auto-strategy,paired-stream,paper --locked
cargo build --release -p pm-engine -p pm-ctl -p pm-mock-exchange --features auto-strategy,paired-stream,paper --locked
python3 scripts/smoke_configured_account.py --authenticated --balances --authorizations --clock --segments --binary NEW_ENGINE --mock-binary NEW_MOCK --previous-binary OLD_ENGINE
python3 scripts/smoke_paired_log.py --binary NEW_ENGINE --legacy-binary OLD_ENGINE --cross-read
python3 scripts/measure_order_segments.py --binary NEW_ENGINE --previous-binary OLD_ENGINE --account STOPPED_ACCOUNT --reference OLD_INFO --output NEW_DIRECTORY
```

Use `--session-key` for the format-5 account scenario. The source history for
measurements is the retained 37,015,009-byte cycle account from
[automation recovery](../automation-recovery/README.md); its SHA-256 is
`1e9c1be1ca0c9252f407947ef5007618cf0fb3884175d46a2071958e2d324781`.
The new helper seals a copy without changing prior bytes or sequence references,
compares exact INFO/resimulation, checks old-reader refusal and repairs a torn
active suffix before rotating again with the hold intact. No source account is
modified. The same 60-second per-command deadline is retained.

## Limits

Account objects, historical identity sets, total retained disk bytes and replay
time are not bounded by segment rotation. The 4096-file limit eventually refuses
new work. A synchronous seal has not been given a latency percentile or upper
bound. Unsupported damaged private payloads retain their existing fail-closed
reconciliation limits. No Linux run, sustained service trial, realistic fill
calibration, production venue acceptance or live-money qualification is claimed.
