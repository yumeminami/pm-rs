# Reuse exact order encodings during authenticated recovery

The SHA-256 change preserves bytes and improves the retained 17,288,960-byte
history journal's Debug `info` from 84.055 to 57.481 seconds. Debug resimulation
still exceeds 60 seconds. Its separate CPU sample places 3,046 of 3,618 samples
under `automation_digest`, with JSON construction and escaping dominant. This
change targets repeated order-input encoding inside that existing digest; it
does not infer that history-cache I/O or account snapshots need redesign.

## Contract

Keep the complete version-1 digest preimage, including its JSON-encoded summary
string, policy state and ordered `(Input, unsigned, ceiling)` tuples. Keep every
before/after comparison and policy resimulation. No journal migration, hash
change, optimization-level change, resident-limit change or deadline increase.

Memoize only the serialized tuple, using serde_json's existing `RawValue`
support. Each hit compares the complete derived-Eq `Input`, unsigned flag and
current risk ceiling. The order ID selects a candidate; it is never sufficient
to authorize reuse. A change to any input field or either financial/lifecycle
projection re-encodes the tuple. Other state, summary, money, holds and policy
decisions are computed normally. serde_json still produces all JSON bytes.

One recovery invocation owns the cache on its stack and lends it mutably during
replay. It is not part of Account, OrderData, snapshots or the journal. No shared
mutable cache, thread, lock, unsafe code or invalidation hook is introduced.
The adjacent-record verified-predecessor token retains its separate rules;
encoding reuse across unrelated frames must not retain a stale account digest.

Prune nonresident keys at each use. Cache at most 512 tuples and 4 MiB of encoded
bytes, with at most 8 KiB per tuple; cloned Input strings are bounded by those
encoded sizes. If any bound would be exceeded, clear the cache and use the
original full digest path. That fallback adds no rejection to the old account
contract. An encoding error propagates before account publication. Cache state
can survive a rejected preview because every subsequent use compares values.

## Validation

Compare cached and original digests under tests, including same-ID field
mutations, signedness/ceiling changes, removal and oversize fallback. Retain the
old uncached implementation as the oracle and for non-recovery callers. Run the
existing false-predecessor, forged-result, wrong-policy and crash/replay tests.
Then compare full `info` and resimulation output on the same three frozen
journals with the existing binaries, checking journal hashes and the unchanged
60-second deadline without concurrent builds or profiling. Run the full Debug
and Release 520-order service scenarios before qualifying history acceptance.

The tuple-only experiment completes the previously timed-out Debug resimulation
in 57.534 seconds, with exact output and unchanged journal bytes. That leaves
only 2.466 seconds of headroom. The previous sample also identifies order-summary
serialization as material. Extend the same mechanism to each complete OrderView:
derive equality on the exact serialized projection and compare every field
before reusing its serde_json bytes. Dynamic money, holds, state, hash, discovery
cursor/error and omissions remain part of that comparison. The complete account
summary, its enclosing JSON string and digest still recompute on every use.

This second cache has the same 512-row, 8 KiB/value and 4 MiB encoded-byte bounds.
Together they retain at most 8 MiB of encodings plus bounded keys and map overhead.
It is owned by the same recovery context; neither cache enters account snapshots.
The plain summary path remains the reference, including the older JSON-builder
oracle in tests. Neither optimization proves bounded lifetime replay or closes
sustained-operation, Linux or live-venue qualification.

## Result

The final pair of caches completes the same history's Debug info in 45.738
seconds and resimulation in 50.738 seconds. All 12 frozen-input/profile/operation
cases preserve complete output and journal bytes under the unchanged 60-second
deadline. Both full 520-order service scenarios also pass, including restart,
archived late debt, exactly-once receipts, cold CLI synchronization and offline
resimulation. See [measurement details](evidence/recovery-encoding/README.md).
