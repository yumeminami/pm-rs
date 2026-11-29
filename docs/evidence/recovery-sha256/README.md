# SHA-256 recovery change: improvement, history gate still open

This is the result at `6655da7`. The subsequent
[encoding-cache and service results](../recovery-encoding/README.md) close the
local Debug history gate; the failed measurements below remain unchanged.

The codec and HMAC wrapper reuse the already locked RustCrypto SHA-256 0.11.2
and HMAC 0.13.0. No digest, signing protocol, journal format, compiler profile,
capacity or 60-second recovery budget changes. The dependency gate passes at
16 direct package versions and 97 total normal-edge packages; no package was
added. See [design](../../RECOVERY_SHA256.md) and [validation.json](validation.json).

The frozen binaries used here include the **uncommitted authenticated-history
integration** on top of `17f1c32`, as well as the dependency change. These are
measurements of that candidate working tree, not evidence that the history
feature is complete or that the recovery-fix commit contains that feature.
The report records binary and journal hashes to distinguish the tested artifacts.

On the same 17,288,960-byte history journal, Debug `info` improves from 84.055
to 57.481 seconds; Release `info` improves from 4.112 to 3.136 seconds. Complete
output is identical to the frozen old reader, and journal bytes are unchanged.
Debug history resimulation still exceeds 60 seconds and remains a failed gate.

| Frozen input | Debug info | Debug resimulation | Release info | Release resimulation |
| --- | ---: | ---: | ---: | ---: |
| Authenticated history, 17,288,960 bytes | 57.481 s | **60 s deadline exceeded** | 3.136 s | 2.968 s |
| Legacy, 37,015,009 bytes | 42.469 s | 42.722 s | 2.459 s | 2.465 s |
| Same legacy history in two segments | 43.330 s | 43.816 s | 2.497 s | 2.497 s |

All eleven completed cases match their reference output and preserve journal
hashes. The timed-out process also leaves journal bytes unchanged; no output
equivalence or completion time is attributed to it. See the
[deadline failure](debug-resimulation-deadline.log). Measurements are single
local elapsed runs on an ARM64 Mac16,12, 16 GiB, macOS 27.2, Rust 1.93.0, with
uncontrolled filesystem caches and no concurrent compilation or profiling.
They are not latency percentiles or Linux execution results.

Existing NIST/incremental vectors pass on the default and forced software
backends. Signature/HMAC vectors, default/all-feature Debug and all-feature
Release tests, 73 independent-process scenarios, Clippy, core/layer checks,
production lints and cargo-deny pass. Test groups overlap; the JSON records
individual counts and log hashes rather than an inflated unique-test total.

The new binaries also pass the small Debug continuous-service scenario and the
full **Release** 520-order history scenario. All 520 signed requests pass the
independent offline SDK oracle; restart takes 2.795 seconds, archived late debt
survives it, and verified receipts book exactly once. Cold CLI synchronization
and final offline resimulation pass. This closes the previously blocked Release
scenario after the harness drains stdout during shutdown. The large Debug
service was not rerun after its fixed-corpus resimulation gate failed.

A separate five-second Debug resimulation sample finds 3,046 of 3,618
main-thread samples below `automation_digest`; JSON construction and escaping
dominate the remaining work. That diagnostic process was stopped after sampling
and is not a timing run. Next work must preserve the exact version-1 digest
bytes while addressing this cost. The Debug history service gate, Linux
qualification and live placement qualification remain open.
