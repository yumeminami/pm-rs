# Reuse verified historical order values

Design before implementation. The 4,128-receipt, 25,621,689-byte corpus exceeds
the unchanged 60-second Debug recovery gate. Release info takes 8.291 seconds;
the separately sampled Debug diagnostic completes in 100.541 seconds with the
same complete output. This diagnostic does not pass the acceptance deadline.

At 30 seconds, 3,358 of 3,614 sampled stacks are inside historical order open or
close. Entry JSON serialization accounts for 888 samples and deserialization
for 836; SHA-256 appears in 1,321, including 493 under verified shard reads.
The later sample shows the same pattern. Target redundant value conversions;
preserve every verified shard lookup, receipt check and financial transaction.

## Contract

Keep every existing capsule byte, digest domain, journal event, rejection and
owner publication order. No optimization-level or deadline change. Continue
looking up the current key through Store.get before considering a decoded hit.
That method validates the complete shard against the journal-derived owner
length/hash and returns the current immutable value. A stale key or corrupt
index must still stop the owner even when a parsed value is remembered.

The serial history owner may retain at most eight decoded order values and
4 MiB of their encoded bytes. A hit compares the complete returned bytes, not
the order ID, pointer, revision or an unverified disk checksum. Reuse the parsed
Entry and its previously computed digest only for byte equality. Otherwise use
the original serde parse and SHA-256, then evict oldest values to meet both
bounds. Values above the cache budget use the ordinary path. Existing store and
Entry bounds continue to limit each decoded value. Return an owned clone; the
usual restore validation against the account still runs on every open.

After successful publication, also remember the just-encoded Entry using the
immutable bytes and digest from its Prepared value. That preparation still
computes SHA-256 and verifies the expected previous index before publication.
This avoids decoding our own serialization on the next lookup. A remembered
publication still grants no hit until Store.get has verified current membership
and the complete returned bytes compare equal.

On close, capture the complete Entry with the original strategy metadata and
compare it to the opened Entry. All mutable compared fields are integral,
string, enum or collections of those; the JSON strategy metadata is copied
unchanged from the lease. Equality therefore means the canonical serialization
would be unchanged. An unchanged entry needs no serialization or publication.
For a changed entry, encode once, compute its existing digest once for state
revision, then pass those same bytes to Store.replace. Store still independently
hashes the bytes and checks the expected previous value before publication.
Do not infer equality from receipt counts or risk revision alone.

The cache is neither authority nor persisted account state. It creates no
thread, lock, unsafe code or dependency. A parse error poisons the owner as
before. Cold fallback and cache eviction must retain the exact original result.
This does not bound lifetime journal replay or remove per-order history limits.

## Validation

Check complete-byte hits, same-key changed contents, eviction and byte bounds,
and warm-cache index corruption. Preserve existing owner transaction, late-fill,
duplicate, changed-finality, interruption and independent summary tests. Compare
the complete info and resimulation output against the fixed pre-change binary,
on identical copied journals with immutable hashes and no concurrent compilation
or profiling. Repeat the service acceptance in both profiles before claiming
the 60-second gate is closed.

## First measured result

The unchanged owner corpus now completes Debug info in 52.612 s and resimulation
in 52.084 s with exact reference output. The 32,011,192-byte service corpus still
exceeds the Debug deadline. Its separate 75.142-second diagnostic places most
late-phase samples in repeated discovery-page order resolution. The
[measurements and retained failure](evidence/recovery-history-values/README.md)
remain explicit; the complete service gate is not yet closed.
