# Native Linux acceptance from a cross-compiled bundle

`scripts/linux_acceptance.py` runs existing offline and loopback checks on native
x86_64 Linux. It consumes an explicitly reviewed bundle; it does not build,
download dependencies, deploy the engine or grant trading authority. Its scope
and isolation decisions are in [the design](LINUX_ACCEPTANCE_DESIGN.md).
The [native results and retained failures](evidence/linux-native/README.md) include
both profiles, the verified cross-platform replay and a separate opt-in full
SIGKILL matrix. The normal runner retains that matrix's default ignore.

## Package the compiled tests

Build both profiles with the pinned Rust toolchain, all workspace features and
`--locked`. Preserve Cargo's `--message-format=json` output from `test --no-run`
as `tests-debug-build.jsonl` and `tests-release-build.jsonl`. The bundle root holds
`source/`, those build records and `target/x86_64-unknown-linux-gnu/{debug,release}`.
Each profile needs `pm-engine`, `pm-recorder`, `pm-ctl`, `pm-mock-exchange` and all
test executables reported by Cargo. Build programs separately after the test build.

Cross-compiled tests embed `CARGO_MANIFEST_DIR` and `CARGO_BIN_EXE` paths. Stage
source and binaries at those exact paths on Linux, using private bind mounts when
needed. The normal released programs do not require this test layout. For the
initial bundle, macOS canonicalized source to `/private/tmp/...` but Cargo embedded
`/tmp/...` binary paths; the isolated unit supplies a read-only alias for the latter.

Prepare provenance JSON containing `source_base_commit`, exact `toolchain` values
and `source_changes` (paths and hashes of every patch applied to the archived
source). Then stream the bundle to a new file, with shell pipeline failures enabled:

```sh
set -o pipefail
python3 scripts/package_linux_acceptance.py \
  --bundle /absolute/build/root --provenance /path/to/provenance.json \
  > /path/to/new-bundle.tar.gz 2> /path/to/package-result.json
```

The packager enumerates source and executable files, rejects symlinks, records
their byte lengths and SHA-256 values, and writes `bundle-manifest.json`. Its final
stderr JSON gives archive/manifest hashes and test counts. Only a completed stream
with matching transferred hash can be extracted. The packager does not modify
binaries. If debug symbols are stripped separately, preserve original/final
hashes, the exact tool/command and unchanged `.text` hashes in provenance.

## Run in an isolated process group

Use an unprivileged user and a separate, bounded supervisor with loopback-only
network access, private temporary files and read-only source/binaries. Grant write
access only to a new report parent. The initial acceptance uses a transient
systemd service with 512 MiB memory, zero swap, one CPU worth of quota, 256 tasks,
one hour maximum runtime, low CPU/I/O priority, no restart and cgroup-wide cleanup.
Existing application services and credentials are not inputs to this command.

```sh
python3 /absolute/build/root/source/scripts/linux_acceptance.py \
  --bundle /absolute/build/root --output /private/reports/new-run
```

The runner verifies every bundle file before execution and after success. It
runs projection tests, frozen cross-platform replay, every compiled Rust test
serially in both profiles, operator/STOP recovery, recorder damage/SIGKILL checks,
paired parameter/budget/crash scenarios and one independently captured synthetic
tape replayed through both profiles. No Cargo build runs concurrently.

Each command has a deadline and separate stdout/stderr. `summary.json` is replaced
after each step and records command, completion, status and Rust harness counts.
Failure leaves an inspectable prefix and a nonzero exit; the supervisor must reap
all remaining descendants. A timeout is a failed check, not a reason to restart an
unobserved job. Native Rust counts exclude doctests and retain ignored tests.

The all-feature artifacts include fault injection. They are acceptance artifacts,
not a production release. These checks do not establish sustained resource bounds,
authenticated full-service SDK parity on Linux, live execution, real reference
access, independent fill calibration or FVM-level trading results.
