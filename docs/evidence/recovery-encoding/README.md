# Bounded recovery encodings: exact fixed-corpus parity

Recovery reuses serde_json encodings only after comparing the complete current
order-input tuple or order-summary projection. Both caches remain local to the
recovery owner. They do not enter snapshots, persist data, skip account hashes
or replace policy resimulation. Each retains at most 512 rows and 4 MiB of
encoded bytes, with uncached fallback on bounds. See
[design and invariants](../../RECOVERY_ENCODING_CACHE.md).

On the retained history that exceeded the original Debug budget, SHA-256 alone
took 57.481 seconds for info and exceeded 60 seconds for resimulation. Caching
only input tuples completed resimulation in 57.534 seconds. The final pair of
caches produces the following results, with the same compiler profiles and
60-second deadlines:

| Frozen input | Debug info | Debug resimulation | Release info | Release resimulation |
| --- | ---: | ---: | ---: | ---: |
| Authenticated history, 17,288,960 bytes | 45.738 s | 50.738 s | 2.848 s | 2.684 s |
| Legacy, 37,015,009 bytes | 40.931 s | 41.438 s | 2.456 s | 2.512 s |
| Same legacy history in two segments | 41.819 s | 42.220 s | 2.465 s | 2.486 s |

All 12 cases match the complete frozen-reference output and preserve journal
hashes. These are single local elapsed measurements on an ARM64 Mac16,12,
16 GiB, macOS 27.2, Rust 1.93.0, with uncontrolled filesystem caches and no
concurrent compilation or profiling. They are not latency percentiles or Linux
measurements; the legacy cases show little improvement. The improvement targets
the measured resident-order serialization cost of authenticated history.

Both complete 520-order service runs pass as well. Debug restart takes 43.837
seconds and Release restart 2.540 seconds; both preserve 816,384 micro-units of
archived debt until verified receipts, then book cash 9,196,000, fees 4,000 and
inventory 1,000,000 per asset exactly once. Cold CLI synchronization and final
offline resimulation pass. The separate small Debug scenario verifies disconnect,
cancellation, reconnection and pause. All peers are synthetic loopback services.

The final configuration checks pass: 248 all-feature Debug library/binary tests,
248 all-feature Release tests, 145 default Debug tests, 73 independent-process
scenarios, all-feature/default Clippy, engine production lints in both profiles,
core/layer and design checks. The 128-test automatic-strategy suite also passes.
Groups overlap and must not be added into a unique-test total. The default
x86_64 Linux dependency graph remains 16 direct versions and 97 total packages;
this graph inspection is not a Linux execution result or a complete release graph.

New tests cover same-ID input changes (including escaped Unicode), signedness,
absent/zero risk ceilings, changed holds/hash/discovery state, oversized-value
fallback, removal and failed-preview retries. During unit tests, every cached
digest is also compared with the original uncached path, and summaries retain
their older JSON-builder oracle.

[validation.json](validation.json) records exact input/binary hashes, commands'
operation names, timings and check counts; [fixed-corpus.log](fixed-corpus.log)
retains the run output. Full-service qualification is tracked separately in
[authenticated-history acceptance](../authenticated-history/README.md). Passing
these retained inputs does not establish bounded lifetime replay, 72-hour
operation, Linux readiness or live venue qualification.
