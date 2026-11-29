# Preserve recovery bytes while enabling the existing SHA-256 backend

The authenticated-history capacity fixture exceeds its 60-second Debug restart
budget. A stopped, 17,288,960-byte journal reproduces this: the frozen Debug
reader takes 84.055 seconds and the frozen Release reader 4.112 seconds. Both
produce the same complete summary. These are single local elapsed measurements,
with filesystem cache state uncontrolled, not latency percentiles.

A separate five-second CPU sample of Debug recovery places approximately 95%
of samples below `automation_digest`, including roughly 45% in SHA-256 and 24%
in summary construction. History-cache replay is insignificant in this sample.
The current `sha2 =0.10.9`, without features, selects its software backend on
this ARM64 host. The existing signing dependency graph already includes
`sha2 =0.11.2`, whose default backend checks CPU capabilities at runtime and
retains a software fallback. Its Rust 1.88 minimum is below our Rust 1.93 pin.

## Contract and mechanism

Move the SHA-256 dependency to the already locked 0.11.2 release, with defaults
disabled and no extra features. Initially retaining the signer's 0.10.9 pin
passed the byte-vector tests but failed the existing dependency gate: 17 distinct
direct package versions against the limit of 16. Do not change that count rule
or its limit. Instead reuse the already locked HMAC 0.13.0 and its digest 0.11
interface in the signer, importing its separate `KeyInit` trait. HMAC's Rust 1.85
minimum is also below the toolchain pin. Re-run the HMAC and SDK byte oracles.
No signing protocol changes, new packages, runtime tasks, I/O, allocation
requirements or custom crypto are introduced. The library owns CPU detection
and the intrinsic safety boundary;
our wrapper remains safe Rust and works without `std` or `alloc`.

Every digest, summary byte, journal frame, reservation and financial transition
must remain identical. There is no journal migration, reduced hashing coverage,
relaxed capacity limit, changed compiler optimization level or recovery-budget
increase. The strict layer check must continue rejecting all other core SHA
versions, sources, features and overrides.

Rejected alternatives are cache redesign (unsupported by the sample), the old
crate's optional assembly/build dependency, handwritten intrinsics, and skipping
state validation. Reducing JSON construction may be a later measured change;
it is not needed to assess this bounded dependency substitution.

## Acceptance

Run the existing NIST and incremental boundary vectors on the default backend
and explicitly selected software backend. Re-run signer vectors, journal and
engine tests, layer selftests, Clippy and dependency checks. On copies of the
same stopped journal, compare complete `info` and `resim` output with the frozen
reader, and verify journal hashes remain unchanged. Measure without concurrent
compilation or profiling. Keep the old binary and corpus available as oracles.

Finally run both Debug and Release 520-order service fixtures through SIGKILL
recovery, cold late receipts, duplicate discovery, cold CLI synchronization and
offline replay. The harness must drain the final service summary while waiting
for shutdown; waiting on an undrained stdout pipe is not a service exit test.
Keep the 60-second readiness and offline-operation budget. Results belong in
`docs/evidence/authenticated-history`; Linux and live-venue qualification remain
separate open gates regardless of the local result.

## Observed result

The unchanged history journal now recovers in 57.481 seconds in Debug, with
exactly the frozen reader's output and unchanged journal bytes. Debug
resimulation still exceeds 60 seconds, so this substitution does not close the
history acceptance gate. A separate five-second sample of the new resimulation
path places 3,046 of 3,618 main-thread samples under `automation_digest`, with
JSON construction/escaping now the largest remaining component. It is a different
operation from the original recovery sample; their percentages are not an A/B
latency measurement. No cache design or format change is inferred from it.

Eleven of twelve fixed-corpus/profile/operation cases pass exact-output and
journal-integrity comparison. The failed case is recorded without an invented
completion time. See [measurements and remaining gate](evidence/recovery-sha256/validation.json).
