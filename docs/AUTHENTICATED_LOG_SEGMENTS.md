# Authenticated order-log segments

Design, 2026-11-29. Baseline: `02d1354`. Authenticated recovery now has bounded
raw buffers, but the account still writes one indefinitely growing PMJ file.
The paper fact log already has crash-tested segment/manifest publication. Its
API and recovery deliberately reject Prepared/Cancel and do not restore their
uniqueness index. Replacing the authenticated writer with that API is invalid.

## Behavioral requirements

- Keep the same WriterId, typed Pending, Outbox and Committed/SendPermit rules
  across rotation. No replayed record or segment header can create a permit.
- Preserve existing single-segment histories without rewriting their bytes.
  Old readers must refuse published order chains without modifying them.
- Never split a buffered round across files or auto-commit application facts.
  Failed append validation must not rotate or consume a sequence. A failed
  publication poisons the writer and cannot release a new send permit.
- Reconstruct Prepared IDs/hashes globally across every retained segment and
  held-order backup; keep private receipts and Cancel payload validation.
- Verify every frame, continuous sequence, linked segment header, manifest
  checksum and sealed-file hash. Keep read buffers independent of total history.
- Preserve last-segment auto-repair: back up its complete damaged file, publish
  inventory and hold evidence durably, then truncate only an eligible suffix.
  Never repair a sealed segment, an ambiguous orphan, a CRC-invalid complete
  frame, a sequence gap or damage hiding a later valid frame.
- Keep cancellation/reconciliation and hold evidence usable across rotation.
  A format change cannot release an outstanding placement hold.

## Storage and ownership

Factor the existing segment publication state into a private chain owned by
Writer. The fact-only SegmentedWriter remains a wrapper with its existing API
and format; it cannot expose typed append or outbox methods. A new explicit
segmented-live opener returns the ordinary Writer configured for order logs.
Its public typed append and commit implementations remain the authority source.
The original single-file opener retains its existing contract.

Fact and order chains use distinct canonical manifest names and prefixes. PMJ1
frame bytes and application payload versions do not change. Each SegmentStart
uses the next global sequence and SHA-256 of the preceding complete segment.
Sealed manifests retain length, last sequence and hash. Exactly one unpublished
empty next SegmentStart may be adopted after validating its complete prefix.
Other extra, missing, nonregular, changed or mislinked files refuse recovery.

At the first append of an empty round, an order writer reserves room for the
existing MAX_ROUND_BYTES (4 MiB) bound. If fewer than 4 MiB remain in the 64 MiB
active file, rotate before assigning the application's sequence. Validate the
candidate append and sequence capacity before publication. Later appends stay
in that same file and retain the existing round limit. Rotation performs the
same sync/link/manifest/sync sequence as the fact writer, holds LOCK throughout,
and consumes only an internal SegmentStart sequence. Outbox queues and the
process-local writer issuer do not change. Commit proofs cover application
rounds; recovered queues are empty.

There are at most 4096 files. An existing first legacy segment may already exceed
64 MiB: validate it by streaming, retain it intact and rotate before the next
new round. Only that first legacy file has this size exception. Read-only opens
do not migrate a clean single-file account. This is a compatibility provision,
not a disk quota; total recovery time remains proportional to retained history.

The engine retains journal ownership while reading a sequential, bounded view
of the files. Only one file is open for replay at a time. Sealed lengths/hashes
are rechecked during reading, CRCs still pass through FrameReader, and SegmentStart
invalidates the adjacent-automation digest marker just like any other frame.
The account is not published and interrupted derived decisions are not appended
until the complete fold succeeds. Journal statistics belong to a separate
operator view, outside the version-1 semantic summary/digest.

## Tail repair and held orders

Scope backup filenames and Cut.segment to the actual active segment. Retain the
existing note/inventory bytes and recognize legacy segment-1 evidence. Choose
outstanding holds by (segment, offset); release/reconciliation remains explicit.
Prepared identities from every retained backup extend the same global index.
First validate all sealed files, links, directory entries and the active prefix,
then repair only the published active tail. A predecessor of an orphan is never
cut, since that would invalidate the orphan's link. Fact-chain repair behavior
remains unchanged. Last-segment cuts do not rewrite any manifest seal.

All publication and recovery I/O is synchronous. Rotation can delay the owner;
existing clock, market, STOP and socket-write gates still decide whether a
durably prepared request may actually be sent. No new thread, dependency,
unsafe code, live qualification or automatic resend is introduced.

## Alternatives, verification and remaining work

A wrapper that exposes mutable Writer access could bypass rotation capacity.
Rotating in the middle of append sequences would split a money round. Reusing
the fact opener without a global index would permit duplicate historical
Prepared identities. Deleting history or adding snapshots requires a separate
money/evidence retention design and is not a substitute for these invariants.

Verify real byte-limit rotation, multi-record round boundaries, unchanged writer
identity, wrong-proof rejection, exact once-only permits, cross-segment duplicate
rejection, private receipts and cancellation. Kill rotation at every durable
publication boundary and verify that restart never resubmits. Exercise active
tail repair, immutable sealed damage, orphan ambiguity and holds surviving
additional rotations. Compare engine money/state/replay before and after seals,
including authenticated placement and cancellation around a boundary. Check old
reader refusal and fact-log compatibility. Run Debug/Release, feature/lint gates
and retained-history memory/compatibility measurements.

Order/market retirement, historical index growth, checkpoints and bounded
startup time remain separate work. Existing limitations of reconciliation for
unsupported damaged payloads remain fail-closed. Long-running/Linux/live-funds
qualification and realistic paper execution are still required.
[Measured results and remaining failed gates](evidence/order-segments/README.md).

## Operator commands

Stop the service before using these offline commands; the writer lock rejects
another owner. No credentials or network access are needed:

```sh
pm-engine journal-info /path/to/account
pm-engine journal-rotate /path/to/account
pm-engine info /path/to/account
pm-engine auto-resimulate /path/to/account
```

The first two return `version`, `segments`, `bytes` and `placement_hold` outside
the semantic account summary. As with `info`, opening can finish a previously
interrupted derived decision or perform eligible last-tail recovery. An explicit
rotation seals an empty round and publishes a linked next file. Keep every sealed
file, the active file, manifest, backup and evidence directories together. Do not
delete a sealed file or truncate a manifest to make an older binary accept it.
For an offline backup, stop the owner and copy the whole account directory.

64 MiB is a new-file bound, not a disk or startup-time quota. The first file of
an old account may exceed it and is preserved intact; the next append rotates.
4096 segments is a hard refusal boundary. Rotation adds synchronous hashing and
fsync work to the owner; measurements here do not establish a maximum trading
pause. Account retirement, history deletion and checkpoints are not implemented
by this change. Automatic placement remains held after any cut until the existing
reconciliation and operator release requirements are met.
