# Authenticated history: local Debug and Release acceptance passed

Both complete 520-order capacity scenarios now pass the unchanged 60-second
recovery deadline. See [validation.json](validation.json), the
[Debug report](history-debug.json) and [Release report](history-release.json).
This closes the local history integration gate; production placement remains held.

Results on an ARM64 Mac16,12, 16 GiB, macOS 27.2, Rust 1.93.0:

| Observation | Debug | Release |
| --- | ---: | ---: |
| Policy-generated orders independently verified by the offline SDK | 520 | 520 |
| Order generation elapsed time | 194.52 s | 181.44 s |
| Observed maximum resident orders | 255 | 256 |
| Retired orders | 288 | 288 |
| SIGKILL restart readiness | 43.837 s | 2.540 s |

The configured resident limit remains 512. These are single local runs with
synthetic loopback peers and a fixed order cadence, not throughput benchmarks or
latency percentiles. The complete logs are retained for
[Debug](history-debug.log) and [Release](history-release.log).

Both runs preserve 816,384 micro-units of holds on two archived orders while
receipts are deliberately withheld. Restart stays paused and does not resend.
Verified late receipts then book exactly once: cash 9,196,000, fees 4,000, and
inventory 1,000,000 for each of the two assets. Repeated discovery does not book
again. Cold CLI synchronization, final offline info/resimulation equality,
journal immutability, old-reader refusal and absence of fixture secrets all pass.

The separate [small Debug service scenario](service-debug.json) passes disconnect,
cancellation, reconnection, pause, SIGKILL restart and offline replay. The large
history scenarios do not exercise those disconnect/cancellation cases.

## Recovery corrections and retained failures

The original Debug capacity attempt reached 520 SDK-verified orders and exceeded
the startup deadline. Its [failure report](previous-debug-failure.json) and
[log](debug-capacity.log) remain unchanged. A subsequent Release diagnostic
exposed an undrained stdout pipe in the fixture shutdown wait; the fixture now
drains that pipe with `communicate`.

The first recovery correction replaced the slow SHA-256/HMAC implementation with
the existing dependency's backend. On the retained 17,288,960-byte journal,
Debug info improved from 84.055 to 57.481 seconds, but resimulation still exceeded
60 seconds. That [Release-only result](previous-release-only-validation.json)
and the [SHA measurements](../recovery-sha256/validation.json) are preserved.

The final correction reuses bounded, value-checked order encodings inside one
recovery call. The same retained history now takes 45.738 seconds for Debug info
and 50.738 seconds for Debug resimulation. All 12 fixed-corpus/profile/operation
cases preserve complete reference output and journal hashes; see
[encoding contracts](../../RECOVERY_ENCODING_CACHE.md) and
[measurement evidence](../recovery-encoding/README.md). Neither correction changes
the digest preimage, policy resimulation, capacity limits or acceptance deadlines.

## Verification and reproduction

The final configuration checks pass: 248 all-feature Debug library/binary tests,
248 all-feature Release tests, 145 default Debug tests, 73 independent-process
scenarios, default/all-feature Clippy, engine production lints in both profiles,
and core/layer/design checks. These groups overlap. The validation JSON records
the exact scope and binary hashes. Linux CI is configured but has not run remotely.

`scripts/ci_auto.sh` builds and tests both profiles, then runs the small Debug and
both large history scenarios. Provide an auto-strategy reader built from
`92f0e29b966a9b769e2bf8184a4d0c1ce197862c` and a Python environment with
`polymarket-client==0.20.1`, `eth-account==0.13.7`, `eth-abi==5.2.0` and
`eth-utils==5.3.1`; the SDK oracle runs without network access:

```sh
PM_AUTO_LEGACY_ENGINE=/path/to/frozen/pm-engine \
PM_AUTO_SDK_PYTHON=/path/to/pinned-sdk/bin/python \
PM_AUTO_EVIDENCE_DIR=/tmp/pm-auto-evidence bash scripts/ci_auto.sh
```

Instrument/execution retention, full revival/quarantine policy, orphan adoption,
settlement and capital reuse, real-data calibration, 72-hour sustained operation,
Linux execution and live venue qualification remain open. This result does not
establish unlimited history or bounded lifetime replay.
