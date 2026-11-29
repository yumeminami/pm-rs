# Native Linux acceptance and packaged replay

Base Rust source `226483e19680b21125f1461f82bf3eecb87bd07b`. The original bundle
also contains the declared replay-provenance fix and acceptance tooling. A later
patch changes only the journal crash integration test and the design note; all
eight Debug/Release application program hashes remain unchanged. See the original
[manifest](bundle-manifest.json), [patch](test-patch.json) and
[patched manifest](bundle-manifest-run02.json).

## Environment and isolation

Native Ubuntu 24.04.5 LTS, Linux 7.0.0-1014-aws, x86_64, glibc 2.39,
Python 3.12.3 and systemd 255. Hardware exposes two Intel Xeon Platinum 8259CL
vCPUs and 1,951,732 KiB RAM. All runtime checks use an unprivileged, separate
transient service with loopback-only networking, private temporary files,
read-only source/programs, writable private reports, 512 MiB memory, zero swap,
one CPU worth of quota, 256 tasks, one-hour runtime and low CPU/I/O priority.
Existing Python services are not restarted, replaced or supplied to the tests.

Local cross-compilation uses Rust 1.93.0, cargo-zigbuild 0.24.1 and Zig 0.13.0,
targeting `x86_64-unknown-linux-gnu.2.35`. Both Cargo profiles retain overflow
checks. [Build commands](build-commands.txt) and [tool versions](tool-versions.txt)
are recorded. These all-feature artifacts include fault injection and are not
production releases. No Docker, QEMU or Rust installation on the Linux host is
used for execution.

The first symbol-heavy transfer was stopped before extraction or execution.
Pinned Rust LLVM tools then removed debug metadata from 150 test/program images:
3,041,527,496 bytes became 512,789,840 bytes; every `.text` hash remained unchanged.
The completed original compressed archive is 189,868,286 bytes. Its
[stream result](package-result.json) binds the archive and manifest hashes.
Cross-compiled tests need the exact embedded source/program paths; the private
read-only bind alias in [the initial unit recipe](run-native.sh) supplies them.

## Completed results

The second native run passes all 156 serial command checks in 866.952 seconds.
Its [summary](run02/summary.json), independently aggregated
[Rust results](rust-results.json), [validation metadata](validation.json) and
[complete original reports](raw-reports.tar.gz) retain the evidence. The raw archive
is 568,176 bytes with SHA-256
`ff82a8e43861ccbae9b613ce845c80dbe6b8601297ccfbb7520c165ba57e4a38`.

| Native profile | Test executables | Passed | Failed | Default ignores |
| --- | ---: | ---: | ---: | ---: |
| Debug | 71 | 731 | 0 | 13 |
| Release | 71 | 731 | 0 | 13 |

Counts use each outer harness's final result; the nested strace child is not
counted twice. Doctests are not included. The ignored full kill matrix is exercised
separately below; the other opt-in/process-fixture entries remain listed in
[the ignore inventory](run02/ignored-debug.json).

- Both frozen replays match macOS's account SHA-256
  `d40eb91c9dab2d96f94161c6d7b3b76480f1b0a583f6101a9b1f5746b5b20e3b`,
  93 ready model comparisons and 508 conditional policy comparisons.
- The newly generated [Linux loopback capture](run02/live-loopback/summary.json)
  records 128 entries over 8.087 seconds, including current/next market discovery
  and injected book/reference faults. Both profiles produce 166 committed events,
  130 ready model comparisons, 652 policy comparisons and the same state hash
  `fffa1d55784bcce76bd5195c3bd387ca626481bad02f2b72296b3cd3ed9429c1`.
  Exact retry, malformed-preflight rejection, unchanged input and absent secret
  canaries also pass. These are synthetic Chainlink-protocol messages, not access
  to the real service.
- Both profiles pass operator control/persistent STOP, recorder SIGKILL/read-only
  damage checks, paired parameter/budget paths and stream crash recovery.
- Linux-specific mock-exchange tests pass the slow-list-reader deadline and an
  actual strace check of log sync, snapshot sync/rename/directory sync and response
  ordering. [Debug](run02/rust-debug-44-venue.stdout) and
  [Release](run02/rust-release-44-venue.stdout) retain the observed syscall sequence;
  the trace was executed, not skipped. This traces the mock oracle, not the
  production engine's complete I/O path.

The main unit consumes 539.036 CPU seconds and peaks at 457,883,648 charged bytes
(about 436.7 MiB), below its 512 MiB limit. All source/program hashes match again
after execution. The [before](services-before.txt) and
[after](services-after-all.txt) snapshots show both existing services active with
the same PIDs. All four test units were stopped/reset and have no remaining PID;
[cleanup evidence](test-unit-cleanup.txt) is retained.

## Additional full SIGKILL matrix

After the main unit ended, a separate serial unit ran the previously ignored
1,100-kill matrix in each profile. It uses the same CPU/memory bounds, a 30-minute
unit deadline, a 600-second per-profile deadline, and verified cgroup disk limits
of 16,000,000 write bytes/second and 32,000,000 read bytes/second. See the
[runner](run-full-matrix.py), [unit recipe](run-full-matrix.sh),
[actual I/O limits](matrix-io-max.txt) and [results](full-kill-matrix.json).

| Profile | SIGKILL attempts | Existing journals checked | Killed before journal creation | Torn tails recovered | Refusals / violations | Seconds |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Debug | 1,100 | 967 | 133 | 3 | 0 / 0 | 40.321 |
| Release | 1,100 | 967 | 133 | 13 | 0 / 0 | 61.314 |

All 1,934 existing journals satisfy the complete-frame/prefix checks and contain
at least every observed durable ACK. The 266 pre-creation cases require zero
observed ACKs; they are not counted as recovered journals. At least the first
round for each payload size waits for a nonzero ACK before killing its writer.
This exercises process death, not power failure or physical storage durability.
The separate unit peaks at 17,199,104 charged bytes and records 154,636,288 disk
write bytes; these are test-group measurements, not production throughput.

## Reproduced failures and fixes

An extracted package without `.git` could not start replay: the tool queried HEAD
from the caller's directory. The [original failure](archive-provenance-before.log)
and [successful archived-source replay](archive-provenance-after.log) are retained.
The tool now queries its own exact repository root, or explicitly records a null
revision for a package. An unrelated caller/parent checkout cannot supply its
identity. Script/binary hashes and the external package manifest remain available.
The ordinary checkout was also checked from an unrelated working directory.

The first native unit completed 30 Rust executables with 522 passing and 12
ignored tests before `torn_kill` failed. That failing executable reported three
passes, three failures and one ignored test. Its primary failure was in the
test protocol: the serial libtest display prepended the test name to the sole
`CHECK` line. The checker exited successfully, but the parent could not find its
line; two following tests then encountered the poisoned serial mutex. This was
not evidence of a corrupted recovered journal.

An independent, one-CPU subprocess probe reproduced the prefix and showed that
`--format=terse` preserves the same complete `CHECK` message. The fix pins terse,
single-thread child output and retains strict ACK/CHECK parsing and every journal
assertion. A missing message now includes captured output in the assertion.
Debug and Release each pass six tests with one existing full-matrix ignore on
macOS (with `RUST_TEST_THREADS=1`) and in the targeted native Linux repeat.
Clippy passes without weakening lint policy.

The 1,521,063-byte patch was applied only after checking the entire original
manifest. The patched manifest was verified afterward, including unchanged
application program hashes. The [patch builder](make-test-patch.py),
[verified patch application](apply-test-patch.py), [repeat unit recipe](run-native-r2.sh)
and [targeted-test wrapper](run-native-wrapper.py) preserve the procedure.
The complete second run starts from projection/frozen replay again; no failed
check is skipped and no test deadline, memory bound or CPU quota is enlarged.

## Interpretation

Frozen capture replay must produce the same 130-event account digest and Python
comparison counts on macOS/arm64 and Linux/x86_64: 93 ready model comparisons,
508 policy comparisons, including 369 with reservations and 404 with inventory.
The Python comparison uses actual Rust pre-decision states; it is not a second
independently evolving account. All feed/order/execution scenarios here are
synthetic or offline.

Rust harness totals exclude doctests and preserve opt-in/process-fixture ignores.
The Linux run does not execute every external SDK-backed authenticated service
scenario, legacy-executable compatibility matrix or full random differential matrix.
It is not the complete top-level CI pipeline or a wall-clock soak. The unit's
memory peak includes child processes and charged page cache; it is not engine RSS.
Test-suite elapsed time is not order latency or a Rust/Python speed comparison.

Real reference entitlement, qualified ready real-input evaluation, independent
fill calibration, full operational reconciliation and sustained forward evidence
remain separate requirements. This acceptance cannot establish FVM behavior,
profitability, live execution or production readiness. The reusable procedure is
in [the runbook](../../LINUX_ACCEPTANCE.md).
