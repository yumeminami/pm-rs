# Settled market and execution archival

## Required outcome

A cycle account must pass its current lifetime limits (128 markets, 256 tokens,
4096 executions) without reopening cash, forgetting identity, or weakening late
finality/result checks. Keep the resident limits. Only a paid market with no live
orders, no waiting orders and no stream binding can leave the working set. Both
inventories must already have been redeemed, with no provisional trade or hold.
Unresolved holdings remain resident and can still exhaust capacity. This is a
paper model; archival adds no live order or chain authority.

The immutable journal remains authoritative. Old version 1/2 records must recover
and resimulate byte-identical state hashes. The first archival record uses version
3, rejected by old readers. New execution IDs remain lifetime-monotonic even when
resident rows are removed. Cash, cash fees, other holdings, quote queues and risk
reservations do not reset. Realized PnL carries archived payouts forward exactly.

Historical identities include market ID, slug, condition, both instrument IDs and
every execution ID. Reusing any archived market identity is rejected. An exact
terminal Finality retry is a no-op; a conflicting retry is rejected without any
cash mutation. Previously paid conditions remain in the resolution polling cycle;
a changed/disappearing validated outcome still latches the account halt. Cached
metadata does not override fresh response validation or journal evidence.

## Chosen mechanism

Retire one eligible settled market at an input boundary when the resident registry
has at least 64 markets or 2048 executions. Choose the lowest eligible market ID.
Normal order retirement remains before decisions. A chosen market can force its
terminal orders through the existing monotonic matcher cutoff, provided that no
waiting order would be crossed; active unrelated orders remain intact. Record all
execution changes before dropping their rows. Then derive a canonical archive
capsule containing the market, tracked metadata/resolution/payout and terminal
execution rows. The version-3 record binds its ordinal, market ID and SHA-256.
Replay derives the same capsule from the verified resident state before removal.
The state digest includes archive counts, a capsule hash chain, carried PnL and
the last lifetime execution ID only after first archival.

The pure portfolio gets a narrow opt-in retirement operation for redeemed empty
instruments with terminal trades. It must validate before mutation and preserve
the complete shared cash asset. This operation does not itself provide lifetime
identity lookup: its caller must retain the retired identities in verified durable
history and check new registration/execution against that history. Existing callers
retain the old behavior. The paired owner is responsible for that boundary; tests
must exercise the owner, not infer durable deduplication from ledger unit tests.

## Derived, verified index

The owner maintains a derived index outside the cloned strategy state. Use 4096
shards selected by the first 12 bits of a namespaced SHA-256 key. Shards are append
sequences of fixed 64-byte entries (key hash, capsule hash), at most 4 MiB each.
The owner retains each shard's byte count and incremental SHA-256 state in memory,
reconstructed solely from successfully verified archival records. A lookup reads
one bounded shard, verifies its complete bytes against that in-memory digest, and
only then returns membership or absence. Missing/truncated/changed nonempty shards
are errors, never evidence of absence. Empty verified shards need no disk read.
The capsule is a bounded JSON file addressed by its verified hash, checked again
before parsing. A small fixed cache may retain already verified capsules.

Capsules are at most 4 MiB and 4096 execution rows. One archive produces at most
4102 index entries, including an ordinal lookup. Group appends by shard, verify
existing contents and duplicate keys before the durable archive commit. After the
record is synced, materialize the capsule/index and then publish the owner state.
A publication error poisons that owner and stops it; recovery replays the durable
record and rebuilds the cache. No cache fsync is required for correctness. Cache
files or manifests are never treated as financial authority after restart.
Read corruption also poisons the owner. Each prepared append binds the exact
store instance and revision, so a preparation cannot be reused by another owner.

Each owner lazily creates a private cache directory under the journal's `evidence`
directory while holding the existing journal lock. Old directories in this exact
cache namespace can be rebuilt, with strict marker/name/file checks; unknown
contents and symlinks fail closed. An interrupted marker may be absent or a
prefix of its fixed contents, but every entry must still have an exact permitted
flat filename and regular-file type. The cache uses only flat regular files and
fixed hex names, never provider text as paths. Normal drop removes its own cache.
The cache field drops before the journal writer, retaining exclusive ownership
during cleanup.
Interrupted runs leave disposable caches which the next exclusive owner validates
and removes before rebuilding. Unrelated evidence is untouched.

This needs a small incremental wrapper around the existing RustCrypto SHA-256 in
`pm-codec`, not a new cryptographic implementation or dependency. The wrapper checks
the cumulative SHA-256 bit-length bound. The index is bounded in RAM and per read;
it has an explicit finite disk bound, as does the existing journal. No new thread
or lock is added. Disk reads/writes can block the serial owner; measure this cost
with the stress fixture rather than claim a latency SLO.

## Historical reads and scheduling

Before an input is planned or replayed, the owner obtains the exact necessary
historical facts from the verified index: admission identity collisions, an
archived finality row, or an archived condition. Bind these facts to the input so
facts for a different event cannot be reused. The pure fold applies the same
checks to that bounded context. Offline replay rebuilds the index in journal
order, so a forged context in a log or mutable cache cannot qualify a transition.
No network request is made during recovery or resimulation.

The lifecycle worker continues alternating discovery and resolution. Within
resolution work, alternate unpaid expired resident conditions with the combined
paid group (resident conditions followed by archived ordinals), using independent
cursors. This prevents paid history from starving unsettled current holdings,
while still revisiting every paid condition. The revisit interval grows with paid
history; there is no bounded detection-time claim. Ordinal lookup avoids retaining
all historical conditions in RAM.
Expose resident and lifetime counts and archived PnL. Add explicit archive and
execution inspection commands so removed working-set rows remain inspectable.

## Alternatives and verification

Raising limits or keeping all tombstones in RAM retains the lifetime stop. Removing
paid markets from polling loses conflict detection. Resetting accounts destroys the
shared risk/return history. Trusting a persistent cache's own checksum cannot prove
its completeness. Scanning the whole trading journal for every late event blocks
normal processing as history grows. Merkle trees or a new database would add more
machinery than a bounded sharded index rebuilt from already verified history.

Tests must cover ledger atomic refusal of unpaid/unsettled removal; preservation
of cash/fees and unrelated holdings; index membership/absence, collisions,
missing/truncated/reordered/tampered files, wrong capsules, bounds, symlinks,
publication failure and rebuild; monotonic execution IDs; late identical and
conflicting finality; identity reuse across every namespace; archived outcome
conflicts; and fair polling of resident/archived conditions.

A real-process recorded-input stress run must exceed both 128 lifetime markets and
4096 fills on one account, with independently calculated money and counts. Compare
normal, recovery and resimulation, old-reader refusal, old-log continuation and a
SIGKILL after the archival commit but before cache/state publication. Preserve old
paired goldens and stream/cycle scenarios. Synthetic event time is not a wall-clock
soak. Real feed entitlement, real resolution transport, Linux execution and actual
fill calibration remain separate qualification requirements.
