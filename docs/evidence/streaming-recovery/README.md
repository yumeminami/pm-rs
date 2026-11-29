# Authenticated streaming recovery evidence

Base: `623d292`. [Design and invariants](../../AUTHENTICATED_STREAMING_RECOVERY.md).
KnownOnDisk recovery and the authenticated engine now fold bounded frames.
Automatic repairs copy and verify complete backups with fixed scratch space;
held-order inventory upgrades and reconciliation read only the bounded suffix.
Prepared identity/hash checks, send capabilities, PMJ bytes and state digests
are unchanged. Reused matching evidence files are explicitly synced as well.

## Same stopped histories

The primary history is the existing
[37,015,009-byte cycle corpus](../automation-recovery/README.md), SHA-256
`1e9c1be1ca0c9252f407947ef5007618cf0fb3884175d46a2071958e2d324781`.
It has 24,674 frames and 6,929 automation events, including actual loopback
order submissions, receipt accounting, startup recovery and a window rollover.
The complete compressed corpus remains in that directory; it is not duplicated.

Apple M4, 16 GiB, macOS 27.2 ARM64, Rust 1.93.0. One warm, uninstrumented run per
profile/command; no concurrent builds or profilers. RSS below is **MiB**, and
elapsed times are the child process wall times from `/usr/bin/time -l`. JSON
reports also retain wrapper elapsed time. These are observations, not percentiles.

| Operation | Baseline peak RSS | New peak RSS | Baseline seconds | New seconds |
|---|---:|---:|---:|---:|
| Debug INFO | 50.23 | 15.28 | 59.45 | 59.38 |
| Debug resimulation | 50.36 | 15.31 | 59.96 | 59.34 |
| Release INFO | 43.80 | 8.45 | 3.35 | 3.74 |
| Release resimulation | 43.86 | 8.58 | 3.38 | 3.33 |
| Release auto-cut + INFO | 78.72 | 8.50 | 3.55 | 3.61 |
| Release old inventory upgrade + INFO | 78.84 | 8.41 | 3.37 | 3.31 |

The measured improvement is raw-history memory. Elapsed time is not materially
improved; Debug still has little margin against the unchanged 60-second deadline.
Every healthy-history INFO/resimulation output has SHA-256
`d6facc9cf77ce49a71b1fb84168339cf6034e665f67ad6d3cc86fcd8df256ed8`.
All primary PMJ hashes remain unchanged. The independent 31,661,507-byte Debug
cycle history also recovers/resimulates with the new Release binary in 2.79/2.80
seconds, with exact expected output hash
`7320347bb0ac0fe3201f6617d9277a979024b678e57c95c0298121c387ceeae7`.

## Repair and compatibility

The repair experiment appends exactly `PMJ1` to a temporary copy of the stopped
account. Both binaries preserve the complete damaged file in a backup, truncate
to exactly the original prefix and retain the placement hold. The full backup
SHA-256 is `a22eb439632070e3e365eafdca80b8d81bc3e7d18635cb209695c263a81fab5a`.
Backup, inventory and cut-note bytes match between binaries. Deleting the
inventory sidecar on the copy simulates an older account: recovery reconstructs
the same sidecar and keeps the same hold, account state and original PMJ hash.
The source account is unchanged throughout.

INFO after repair has exact SHA-256
`69f6de6198805072318845fbf666a5ce4aa9cbe2453f7c93a7b1fb4db2236d4b`.
The existing `auto-resimulate` command projects semantic account state with
`placement_hold=false`; INFO includes the operational hold. The initial harness
incorrectly required the resimulation projection to report that hold and failed
against the **unchanged baseline**. The corrected harness checks the hold using
INFO, verifies unchanged durable hold evidence, and compares each command to the
same old-binary command. It does not relax an engine check or alter either
command's behavior. Initial trial outputs/timings are retained separately.

## Focused checks

- Journal Debug and Release suites each passed 171 test occurrences, including
  compile-fail contracts and process-kill repair cases; the exhaustive
  `kill_full_matrix` remains explicitly ignored. Final scoped Debug engine tests
  passed 74 cases, and the all-feature Release engine suite passed 154 cases.
- All-feature journal/engine and minimal `auto-strategy` Clippy passed with
  warnings denied. No dependency, compiler profile or persistent format changed.
- Default `scripts/ci.sh` passed: 568 pass occurrences across its invocations,
  not 568 distinct tests. Its two configured ignored cases are the exhaustive
  crash matrix and 600k-decode random differential loop. Final-source builds
  reproduce both measured binary hashes. `validation.json` records commands,
  source patch, binary hashes, raw-log hashes and artifact hashes.
- New tests compare each incomplete final-frame boundary and byte mutation to
  the old whole-buffer opener, including framing-before-payload error precedence,
  hidden valid frames and private Prepared uniqueness. Reader tests exercise
  short/interrupted reads, I/O failures, oversized headers, CRC failure, maximum
  payloads and allocation reuse. A changed backup source cannot publish evidence
  or truncate the original. Nonempty legacy inventories reconstruct exactly.

## Reproduction and limits

Build both revisions using `cargo build -p pm-engine -p pm-ctl --all-features
--locked`, with and without `--release`. Use the existing corpus extraction
instructions, then run:

```sh
python3 scripts/measure_automation_recovery.py \
  --binary /path/to/pm-engine --account /path/to/stopped-account \
  --reference docs/evidence/automation-recovery/reference-info.json \
  --output /path/to/new-measurement-directory
python3 scripts/measure_automation_repair.py \
  --binary /path/to/new/pm-engine --reference-binary /path/to/old/pm-engine \
  --account /path/to/stopped-account --output /path/to/new-repair-directory
```

All repair/measurement commands operate on copies, invoke only offline commands,
and enforce a 60-second child deadline. Raw time files, reports and artifact
hashes accompany this record. The portable helpers ran under Python 3.9.6.

This bounds raw recovery buffers, not total application memory: frame requests
are at most 1 MiB + 44 bytes, eligible suffixes at most 4 MiB, and copy/hash
scratch space 64 KiB. Current account/OMS state and historical identity indexes
retain their original growth and limits. Replay time and disk usage still grow.
Known(RecordedSync), explicit operator-acknowledged repair and generic check tools
retain their old whole-buffer classifier. Authenticated segmentation, retirement,
Linux/soak qualification, live placement and execution calibration remain open.
The dependency gate still reports the existing missing `pm-kill` and
`pm-recorder` release roots; passing CI does not complete those deliverables.
No new live-cycle or production qualification is claimed by these offline runs.
