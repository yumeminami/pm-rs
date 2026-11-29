# Native Linux acceptance without changing the running services

Base `226483e`. Prior evidence was obtained on macOS/arm64. The available Linux
host is Ubuntu 24.04, x86_64, two vCPUs and about 2 GiB RAM, with existing Python
services. Linux execution and resource/supervision semantics need direct evidence.

## Build and isolation

Cross-compile the pinned Rust 1.93.0 source locally for x86_64 Linux GNU with an
explicit minimum glibc and pinned Zig/tooling. Record exact tool/package versions,
source revision/patch and binary SHA-256 values. Existing application dependencies
and build profiles stay unchanged. Do not compile on the constrained service host.
Cross-compiled test executables embed canonical source/binary paths; stage the
isolated bundle at that same canonical path on Linux. This is a test constraint,
not a location requirement for the ordinary released executables.

The first transfer was stopped because debug symbols dominated the package. Use
the pinned Rust toolchain's `llvm-objcopy --strip-debug` on these test artifacts;
record every before/after SHA-256 and require each `.text` section hash to remain
identical. This changes debug metadata, not the Debug/Release compiler settings.
Retain build logs and the interrupted transfer as explicitly incomplete evidence.

Transfer only the reviewed source/test fixtures and versioned test binaries into
a new private temporary directory owned by the existing unprivileged SSH user.
Verify archive/binary hashes before running. No existing account, credential file,
service configuration or deployment path is used. Never replace/restart the
Python services or submit actual orders/blockchain transactions.

Run synthetic/offline checks serially in a separate transient systemd unit with
explicit memory, CPU, process and runtime bounds, low scheduling/I/O priority and
no restart. Keep stdout/stderr/status and per-check completion in that directory;
a detached job is polled by its actual unit identity. Only fixture loopback I/O
is needed. Initial and final existing-service status checks are observations,
not permission to change those services. A verified native test result is not
production deployment, sustained acceptance or FVM qualification.

The first extracted-source check exposed a provenance bug: replay unconditionally
asked the caller's Git checkout for HEAD, and failed outside Git. Query the tool's
own repository root, accept only an exact top-level match, and explicitly record
an unavailable revision for extracted packages. Binary/script hashes still apply;
the independently verified bundle manifest supplies the archive's source revision.
Never borrow an unrelated caller/parent repository's commit or invent one.

## Evidence to obtain

First run the frozen recorder archive and pinned Python audit: require the same
state digest and conditional comparison counts as macOS. Then run the independent
recorder and paired streaming process checks in both profiles, including local
control, credential permissions, source faults, SIGKILL/recovery and real journal
file behavior. Extend to authenticated synthetic execution and systemd process
fencing where current fixtures support them. Keep platform-specific failures;
fix actual code/fixture assumptions instead of skipping the failing invariant.

The first native run exposed a crash-harness protocol failure under one CPU of
quota: libtest's default serial display prepended `test child_check ... ` to the
single `CHECK` line. The checker exited successfully, but its parent could not
find the line and poisoned the serial-test mutex. An independent subprocess probe
reproduced the lost frame and showed that terse output preserves the same complete
`CHECK` record. Pin terse, single-test child output and retain the strict ACK/CHECK
parsers and all durability assertions. Rebuild only the affected integration test,
record the patch separately from the original bundle, and repeat native acceptance.

Preserve source and binary provenance, native environment, commands, exit status,
resource measurements and explicit coverage limits. No broad Linux/industrial
claim follows from a cross-compile or a single smoke test. Repeat checks after a
relevant fix; do not repeatedly rebuild unchanged code to manufacture activity.

## Reference access remains separate

The official PolyBolt overview and RTDS migration guide were rechecked on
2026-11-29. Both require CLOB authentication plus a separate Chainlink API key for
Chainlink spot/TWAP. This acceptance uses synthetic references and does not bypass
that missing entitlement or substitute another provider. Qualified real-input
strategy evaluation, independent execution calibration and sustained runs remain
required for the user's FVM-level target.
