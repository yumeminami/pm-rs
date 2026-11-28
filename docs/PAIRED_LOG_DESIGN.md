# Paired paper log rotation

Design, 2026-11-29. Scope: remove the paired owner's cumulative journal and input
identity limits without changing strategy, cash, positions or fill semantics.
This is one prerequisite for a long paper run, not a claim of sustained trading
qualification. The order, execution and market registries remain bounded.

## Requirements

- Preserve existing single-segment journals, record bytes and state digests.
- Rotate on actual encoded bytes, not the previous payload-plus-1024 estimate.
- Keep all committed inputs available for offline recovery, resimulation and
  exact retry checks. Never reset the account or accept an old event as new.
- Bound memory used for journal reads and the hot input fingerprint cache.
- A killed rotation must recover a committed prefix. An I/O error poisons the
  writer; it must not expose an input or continue appending after uncertainty.
- Missing, altered, reordered or nonregular segment files must fail closed.

## Mechanism

An opt-in `SegmentedWriter` wraps the existing synchronous writer. It exposes
single-record durable commits, no Prepared/Cancel/SendPermit API. The original
live-order writer and its recovery contracts remain unchanged. Paired paper is
the first caller; this does not implement live segmented outbox recovery.
The fact-log caller may also explicitly seal at an owner boundary, before the
byte limit, using the same empty-round and durable-publication contract.

Segments remain PMJ1 files named by a consecutive ordinal. Their records have a
continuous journal sequence, including each SegmentStart. Each start contains
the preceding segment's SHA-256 and its own first sequence. A segment is at most
64 MiB; there are at most 4096 segments (256 GiB upper bound, no disk quota claim).
Reads allocate at most one bounded segment, plus decoded application state.

The first segment has the existing layout and no manifest until rotation. A
bounded, checksummed text manifest records each sealed segment's byte count,
last sequence and SHA-256. The active segment is the next ordinal. Rotation:

1. Require an empty buffered round; sync the current file, hash its bytes.
2. Write/sync the next SegmentStart to a temporary file, hard-link it to its
   final name without replacement, sync the directory, unlink the temporary.
3. Write/sync a complete temporary manifest, rename it, sync the directory.
4. Switch the writer only after these operations succeed; then commit the input.

The directory lock is held throughout, including migration and recovery. A
single extra final segment is admissible only if it consists of exactly the
expected SegmentStart and links to the validated current prefix. It cannot
contain application records: the writer never appends them before manifest
publication. Recovery durably adopts this empty orphan. Other extra files or
missing published files are errors. Recognized unpublished temporary files can
be removed after validation. This narrower orphan rule avoids silently losing
facts by moving them away.

Every sealed segment is checked against the manifest and every frame/sequence
is checked. The chain tail must also contain only complete valid frames. For
multi-segment logs, damaged tails are preserved and refused, not auto-truncated.
Existing single-segment auto-cut/placement-hold behavior is retained. Generic
`check --fix` does not yet repair this opt-in chain format.

The owner caches at most 4096 input fingerprints, normally the most recent ones.
An older retry loads its aligned 4096-input block from the immutable log, so
consecutive retries reuse one scan. A mismatch or absent old sequence is rejected.
This can block for an archive scan but is outside normal sequential feed intake.
Replay retains the same bounded cache. INFO reports actual bytes, segment count
and cache limit; these operational
statistics are not included in the semantic state digest.

## Alternatives and costs

Raising the old caps only postpones the stop and grows memory. Deleting old input
identities would weaken idempotence. Resetting per window loses portfolio state.
A snapshot/compaction scheme is deferred: matcher state, unresolved positions,
terminal execution identities and result-conflict checks need a separate safe
retention design. Full recovery still replays the entire log, with no 2-second
recovery promise. Sealing hashes a bounded file synchronously and can delay the
owner; existing source-age fences remain in force. No new dependency is needed.

## Validation

Measure the previous stop point with the same clock-input workload. Cross both
the old 64 MiB actual-byte boundary and 100,000 input boundary in a real engine,
then compare recovered/resimulated state and old/new retry behavior. Verify
legacy state hashes remain unchanged. Exercise partial rotation at durable
publication boundaries, manifest/segment damage, missing/extra files, writer
poisoning and directory ownership. Run relevant debug/release and stream gates.
Report workload and elapsed time separately from any real-time stability claim.
