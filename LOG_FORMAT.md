# Engine journal format

## 1. Status and scope

Format version 1 (ours) has magic `PMJ1`. M0 implements a single-segment
journal in pm-codec and pm-journal. The codec works on bytes. The writer
owns the file and the proof that a batch reached disk.
M1c adds segments, manifest, checkpoints, `check --fix`, `cat` and
pm-sim-storage. Their disk contracts belong here so M1c can read M0 bytes.

The sources are plan v6.1 §§2.2, 2.3 and 4.3, and the round-six review.
References such as L541 use plan numbering (file line minus two).
[Plan](docs/RUST_REBUILD_PLAN.md) · [Review](docs/reviews/plan_review_r6_final.md) · [Workspace design](DESIGN.md)

## 2. Record layout

All integers are little-endian. Offsets and widths are in bytes (ours).
There is no padding between the 44-byte header and the payload or between records.

| Offset | Width | Field | Meaning |
|---:|---:|---|---|
| 0 | 4 | magic | ASCII `PMJ1` |
| 4 | 4 | len | Payload byte count, maximum 1 MiB (ours) |
| 8 | 4 | crc32c | Checksum from offset 4 through record end, including len |
| 12 | 8 | seq | Sequence number, strictly +1 across segments |
| 20 | 2 | kind | Registry number from §6 |
| 22 | 2 | schema_ver | Payload schema version |
| 24 | 4 | run_id | Run that wrote this record |
| 28 | 8 | utc_ns | UTC time in nanoseconds |
| 36 | 8 | mono_ns | Monotonic time in nanoseconds |
| 44 | len | payload | UTF-8, tab-separated key=value fields |

The plan says the CRC covers offset 4 to the record end, and the CRC field
itself lies inside that range. We resolve this (ours): compute the CRC with
bytes 8..12 taken as four zero bytes. Rejected: skipping the field, which is
equally safe but leaves two disjoint ranges for every reader to slice.
Feed bytes 4..8, the four zeros, then bytes 12..44+len. The reader uses
the same zeros and compares the result with the stored CRC. Cover len
because a flipped length can otherwise move the next record boundary.
Use CRC32C (Castagnoli), reflected polynomial 0x82F63B78, initial state
0xFFFFFFFF, final XOR 0xFFFFFFFF. CRC32C("123456789") = 0xE3069283.

Keys match `[a-z0-9_]+`. Split fields on literal tabs and split each field
at its first equals sign. In a value encode tab as `\t`, newline as `\n`
and backslash as `\\`. A value may contain a literal equals sign since the
first one has already terminated the key. Unescape in one pass so a literal
backslash followed by `n` survives a round trip. Text keeps a payload
readable like an AOF without giving up byte-exact framing.

## 3. Corruption verdict

Apply these four rules (ours, F41, L528–L534) to the ordered segments.
Offsets are local to a segment. The reader never joins halves across files.

1. Decode from the start. Advance `last_good` only for valid magic, bounded
   len, correct CRC and the expected seq. Call the first record start that
   fails D. A complete CRC-valid frame at D with an unexpected seq gives
   `MidCorruption(SeqGap)`, even at EOF. It can never be `TornTail`.
   Rule 2 starts at D+1 and never examines D itself. EOF on a record boundary after successful traversal is `Clean`
   subject to the durable lower bound below.
2. Scan forward one byte at a time from D+1 through every remaining segment.
   Any complete candidate with valid magic, len ≤ 1 MiB, correct CRC and
   `seq > last_good.seq` proves `MidCorruption` at D. Before the first
   good record use `seq >= expected_first_seq` for this scan. Skipping by
   the damaged len could hide the surviving record.
3. Return `TornTail` only if D is in the last segment, the scan found
   nothing and EOF minus D is at most one possible record. The limit is
   44 + len if the header at D is complete and len ≤ 1 MiB, otherwise 44.
   Apply the checks below before granting the cut at D.
4. Every other failure is `MidCorruption`. Refuse live startup and leave
   the bytes intact because this journal has no local replica.

The caller supplies Fresh for a never-written journal (refuse the first nonempty
segment at offset zero), Known(L) for a recorded bound, or UnknownOperatorAcked
when the operator acknowledges that the bound is unavailable. With an unknown
bound a nonzero torn tail can still qualify for truncation.
L is the exclusive end of the last fsynced
prefix recorded in the newest checkpoint or manifest (M1c). M0 takes L
from the caller. Compare positions as (segment, offset).
A checkpoint or manifest records L = (n, offset) only after the segment file holding its SegmentStart has been fdatasynced and its parent directory fsynced, and offset lies within that synced prefix; never record L inside a segment whose start is not yet durable.
classify protects L.segment and later segments only. It cannot, from L alone, verify the original length of an earlier segment shortened exactly at a record boundary. The P9 chain check covers that gap.
The caller verifies sealed earlier segments against the §9 chain and manifest before calling classify, and passes the real, un-compacted segment list.
L is a stale lower bound. Checkpoints run every 10 minutes or 100,000 records.
D >= L does not prove that bytes after L were never synced.

Check L before returning Clean, TornTail or ZeroTail. If any of D,
`truncate_at` or `Clean.end` lies before known L, return
`MidCorruption(DurableDamage)`. Refuse startup and keep the bytes.
This catches a synced file shortened exactly at a record boundary.

Before decoding each segment, Fresh rejects nonempty bytes with FreshNotEmpty. At the first bad start D, check SeqGap (CRC-valid frame with unexpected seq), DurableDamage (D before known L), LaterValidRecord (any later candidate in this or any later segment), then NotLastSegment.
For an all-zero tail, check ZeroTailUnproven (L unknown) before TailTooLong (over MAX_ROUND_BYTES). For a nonzero tail, return TailTooLong if it exceeds its record limit.
DurableDamage arises only at D before L or at a clean segment end: when L.segment ends short of L.offset, even when a later segment exists, or when the final end precedes L.

Apply the F50/F77 exception before rule 3. An all-zero suffix in the
last segment qualifies as `ZeroTail` only if the scan found nothing,
L is known, D >= L and the suffix fits in MAX_ROUND_BYTES (4 MiB).
Otherwise refuse and leave the decision to the operator.
Rejected (ours): an exact durable end in a side mark file fsynced every
round. It doubles fsyncs per round on the latency path. Revisit if M0
latency measurements allow.

A non-zero TornTail spans at most 44 + 1 MiB bytes. It can cover more than one record only if the damaged len happens to describe a longer record and no later frame survives. A single flipped bit or byte cannot do this. A contiguous overwrite of adjacent small records could, so the cut is backed up and raised as P1.
ZeroTail is bounded by bytes (MAX_ROUND_BYTES = 4 MiB). It may cover
several already-synced records or rounds. R5 still fdatasyncs money-path
records before send. The residual risk is post-sync tail damage after a
stale L with no later valid record. This is enough: the money path still
fsyncs before send, a later valid record turns the same damage into
MidCorruption, the cut is backed up and fsynced, and placements stay held.

Before either cut, back up the whole segment (ours). Ensure backup/ exists (mkdir if absent).
Always fsync the journal directory on the first cut, on retry and on reuse, before writing any backup file and before set_len. Follow section 9 for the full order.
Refuse to open if backup fails. Rejected: truncating first would destroy the evidence.
Report each truncation as a P1 alarm. After any cut, live startup must
finish venue reconciliation (plan §§2.4 and 3.3 lookups) before any new placement.
Hold new placements while the venue has orders or fills whose ownership
the shortened journal cannot prove (ours). The operator must clear them.

#34 exposes a durable placement hold after any auto-cut of a torn or all-zero
tail. A follow-up after this PR will take the hold as an input to D2's permit
check and refuse to issue a `SendPermit` while it is set. Only a journaled
operator release will clear the hold. Reconcile GETs bypass the check and are
unaffected.

F63 (a0) may need a cut HttpExchange. pm-ctl must decode backup/ to
recover that proof. Rejected: resuming with unresolved venue activity.

For a nonzero over-long tail, refuse. `pm-ctl check` reports D and tail
length so the operator can assess the loss and run `check --fix` after backup.
For accidental `PMJ1` in a payload, the approximate false-accept probability
given a candidate magic is 2^-32 times the probability its seq passes the scan.

FP33 uses the same rules for a half-written group commit. Keep the complete
prefix. An incomplete final record within the bound qualifies as torn.
A later valid record proves middle damage. No request in that failed
batch could have obtained a permit, even if some complete records survived.

RecordedSync stays Clone + Copy. In M1c open_live checks the segment index, the SHA-256 of the genesis SegmentStart frame and the SHA-256 of the last frame ending at L under LOCK. This distinguishes copies that share a genesis but diverge by L. See `recorded_sync_bound_to_directory` in section 11.

## 4. Commit and the fsync-before-send token

The main loop alone assigns seq, writes and syncs (F32). Gather a round
in memory, issue one write for a nonempty round, then one fdatasync if it
contains facts. A short write is a failure, including a short group write.
Cap each encoded round at MAX_ROUND_BYTES = 4 MiB (ours). If the next
frame would exceed the cap, append returns RoundFull without buffering it.
The caller commits first. Rejected: unbounded rounds give zero tails no limit.
Only a successful write and fdatasync yield `Committed { writer, first_seq, last_seq }`.
Its inclusive range covers newly synced records. Its fields are private
and it has no constructor, so only the writer can attest durability.

Create every new segment, including genesis, as `<seg-name>.tmp` with create_new
(ours). Write SegmentStart, fdatasync the file, publish with std::fs::hard_link(tmp, final),
fsync the journal directory, remove the tmp and fsync the directory again before the first Committed or SendPermit.
The journal filesystem must support hard links (ours). A link error other than AlreadyExists
returns Io and poisons the writer with no proof. A directory fsync failure poisons an existing writer. Inside open_live it returns Io because no writer exists to poison.
After create() succeeds, failure in the final OpenOptions::open leaves a valid genesis. The next Fresh open returns FreshNotEmpty. No history is rewritten. The fallback cancel file also requires
file and parent directory sync. A crash before the link leaves only the tmp. Between
link and removal both names exist and the final is complete. Under LOCK keep a surviving
final, remove stale temporaries and fsync the directory. A zero-length or partial
final-named SegmentStart cannot arise from this order. Refuse it with NonGenesisSegment untouched.

Hold dir/LOCK for the writer's life. For Known and acknowledged opens, accept segment names seg-<20 digits>.pmj.
Alongside them allow only LOCK, backup/, application-owned evidence/ and
seg-<20 digits>.pmj.tmp (ours). Both directory entries must be real directories;
symlinks and regular files with those names are refused. Return
UnknownEntry(String) for other entries without touching them. M1c adds orphan/.
Use `backup/<segment-file-name>.cut-<truncate_at>.<generation>` as the final name (ours).
From P9b2, a final basename matches exactly `^seg-[0-9]{20}\.pmj\.cut-(0|[1-9][0-9]*)\.[1-9][0-9]*$`.
Both truncate_at and generation must parse as u64. A noncanonical or overflowing number returns UnknownEntry untouched.
Allow only finals and their companions in backup/: `<final>.tmp`, `<final>.note`,
`<final>.note.tmp`, `<final>.ack`, `<final>.ack.tmp` and `<final>.ack.bad-<k>`. Return UnknownEntry untouched for any other name.
Known opens validate names under LOCK. P9a2 allows backup/ by name and leaves it untouched.
MultiSegment and NonGenesisSegment precede tmp cleanup and touch nothing.
After validating genesis, Known and KnownOnDisk remove segment temporaries and fsync the changed directory before examining the tail. This cleanup also applies when KnownOnDisk refuses mid-file damage or a bad CRC, or cuts a qualifying EOF suffix.
P9b2 validates regular files in backup/ before genesis validation and removes backup temporaries before classify. Fsync each directory changed by cleanup. The quarantine index k is a canonical positive u64.
P9a1: LOCK, tmp-then-link segment create, orphan tmp discard, the kind table, append, commit, poison, synced_point, RecordedSync and LiveBound. open_live(Fresh) uses the empty-directory allow-list below.
After LOCK and before cleanup, list the directory once. Only LOCK and seg-00000000000000000001.pmj.tmp may exist. Any other entry returns Refused{FreshNotEmpty} untouched.
P9a2: WriterId and the Committed issuer field (`Committed.writer`) land before the P10 release check. Writer::new is infallible. It takes a WriterId from a process-wide atomic counter with fetch_add. P9a2 also adds OperatorAck, OperatorAck::new, OpenError::{EmptyOperatorNote, BadOperatorNote} and the paired OperatorAck doctests. Reopen adds classify and Known, TailNeedsRecovery, segment fdatasync and directory fsync, the genesis-only check, UnknownEntry, MultiSegment, the tmp-link window and reopen tests.
P9b1 (this PR) adds `open_acknowledged`, whole-segment backup and cut, and a durable `.note` before truncation. Under LOCK, each publish replaces its own stale tmp, syncs the new tmp, publishes with `hard_link`, fsyncs backup/, removes the tmp and fsyncs backup/ again. On EEXIST, verify the existing evidence or return `BackupExists`. For open_acknowledged, generation is fixed at 1, so a second cut at the same offset collides and returns `BackupExists` for different evidence. The Antirez F3/F4/F6 merge gates are `known_refused_passthrough_seqgap_tailtoolong`, `open_genesis_payload_run_id_mismatch` and `known_offset_boundary_refuses_past_end`. Mutation s09b stays equivalent.

P9b2 adds backup name grammar and listing (UnknownEntry for invalid entries in backup/), whole-directory orphan backup tmp cleanup, ack validity, OpenReport.unacked_cuts, ack-aware generation, the pm-ctl ack action (.ack publication and .ack.bad-<k> quarantine), and the check_layers OperatorAck rule.
With no final segment Known refuses before any tmp removal and returns Refused{segment: 0, offset: 0, reason: DurableDamage}. A lost segment under a Known bound is lost durable evidence. The typed refusal prevents a Fresh fallback. P9a2 through P9c require no manifest and refuse
multiple segments with MultiSegment before classify. For a singleton, expected_first_seq
is the genesis constant 1. Require seg-00000000000000000001.pmj, a first record of
SegmentStart with first_seq and frame seq equal to that constant and all-zero
prev_segment_sha256. Otherwise return NonGenesisSegment untouched. Reopen continues
the last segment and never creates a second one. P9d checks the manifest and chain
before classify (F13).

Map LiveBound::Fresh -> Fresh and LiveBound::Known(r) -> Known(r as SyncPoint).
Map open_acknowledged -> UnknownOperatorAcked. MidCorruption{reason} surfaces as OpenError::Refused.
KnownOnDisk takes no argument. In M0 a new OS process given only the journal directory
uses KnownOnDisk to derive the append position from disk.
KnownOnDisk trusts complete CRC-valid frames present on disk: losing a whole durable record or restoring an older directory
copy can silently reissue sequence numbers and cause a lost Prepared to be re-prepared.
A short partial frame at EOF is not treated as durable (see below).
M1c closes this gap with a recorded L or an identity check.
The Writer holds LOCK for its life. Any second open returns Locked and touches nothing.
Under LOCK, KnownOnDisk uses the Known segment name grammar and the same UnknownEntry,
MultiSegment and NonGenesisSegment refusals. Either open may create an empty LOCK before refusal.
With no final segment, both return Refused{segment: 0, offset: 0, reason: DurableDamage}
before removing any tmp. Both clean up the orphan tmp only after finding a valid genesis.
Walk consecutive CRC-valid, sequence-contiguous frames in the sole genesis segment.
At the first failed frame boundary, check the entire suffix through EOF. A later
CRC-valid frame at any offset rules out a cut, even if its sequence is stale.

- **Zero** qualifies when every remaining byte is zero and the suffix is at most
  `MAX_ROUND_BYTES` (4 MiB). A longer zero suffix returns `TailTooLong`.
- **Torn** requires `Short`, a nonzero byte and the available prefix of `PMJ1`
  (all four magic bytes when available). A single `P` qualifies as Torn and a
  single zero qualifies as Zero. A single `0xff`, `P` followed by zeros, or a
  sub-44-byte zero run followed by nonzero bytes within a short header all refuse.
- A sequence gap returns `SeqGap`. Other damage, including a complete-length
  frame with a partially zeroed payload and bad CRC, returns `DurableDamage`.
  etcd's `isTornEntry` recognizes a zero-filled sector in the last entry. Here
  only a zero suffix starting at a frame boundary qualifies as Zero. Refusing
  the complete bad-CRC frame is deliberate. etcd Repair handles unexpected EOF
  in the final segment. SQLite recovery checks complete frames and ignores an
  incomplete final frame. [etcd isTornEntry](https://github.com/etcd-io/etcd/blob/v3.5.17/server/wal/decoder.go) · [etcd Repair](https://github.com/etcd-io/etcd/blob/v3.5.17/server/wal/repair.go) · [SQLite WAL format](https://sqlite.org/fileformat2.html#walformat)

A damaged length field on an acknowledged record can look short. Before any
backup or truncation, decode the typed Prepared and Cancel records in the kept
prefix and reject duplicate Prepared intent IDs. The four durable steps use `backup::cut`.

1. Publish, fsync and verify a copy of the **whole pre-cut segment**.
2. Publish and fsync the `auto:` note with P1, offset, byte count, kind and last sequence kept.
3. Truncate at the frame boundary, fdatasync the segment and fsync the journal directory.
4. Emit the P1 warning with those four fields and report the cut and placement hold.

A retry under an outstanding hold reuses byte-identical evidence. Different
bytes at the same offset get a new whole-segment backup named
`<original>.again-<counter>`. Its immutable `.extra` note extends the original
hold. Each backup has a durable `.inventory` of complete dropped Prepared
intent IDs and order hashes. A damaged length is recoverable when the complete
payload and original frame CRC agree. A short fragment contributes no intent.
Publish the backup, its inventory, and the note or addendum before truncating.
Each publication uses a synced temporary, a hard link and directory fsync.

KnownOnDisk re-emits the P1 on recovery. Known and acknowledged opens also report
the outstanding hold. All three load the inventory into the writer's duplicate
intent check, including after release. With the writer closed,
`reconcile_held_orders` takes LOCK and asks `VenueReconcile` for a GET by hash.
Tests supply an in-memory venue. Adopted and Terminal require idempotent durable
OMS adoption before publishing the definitive receipt. Inconclusive is recorded
and may be retried. Missing or inconclusive receipts cause release to return
`UnknownHeld`. An empty inventory needs no GET. An operator acknowledgment
releases the current maximum-offset hold, including its addenda, with one synced
`.release`. Query again for smaller outstanding holds. A tear after release
starts a new generation.

D2 must have `Outbox::release` consult `query_placement_hold` under writer
ownership before minting a SendPermit. `OpenReport.placement_hold` is a report
from open time. GETs remain available while placements are held.

Rejected: inferring UnknownOperatorAcked on live restart. LiveBound has no such variant.
Without a recorded L, a new process cannot prove a complete frame with a bad CRC is cuttable. A bad-CRC
fsynced last record could otherwise look like TornTail.
Mid-file damage, sequence gaps and other corruption return
OpenError::Refused with the original bytes and mtimes intact.
Before M1c open_live with a recorded L refuses TornTail or ZeroTail with OpenError::TailNeedsRecovery
and leaves the segment untouched.
open_acknowledged maps to UnknownOperatorAcked, which classify refuses as ZeroTailUnproven.
From M1c a classifier-based ZeroTail cut requires Known L, from pm-ctl check --fix with a recorded L
or open_live with a RecordedSync. KnownOnDisk uses the separate auto-cut rule above.
OpenError carries no unacked_cuts. Fresh on an intact nonempty directory yields FreshNotEmpty.
M1c adds the manifest/checkpoint reader that constructs RecordedSync for cross-process live restart.
Slice A keeps open_acknowledged pm-ctl only, with zero production callers. Repair, backup and ack behaviour stay frozen.
A new pm-ctl process uses open_acknowledged to report unacked cuts after restart.
On clean reopen, open_live fdatasyncs the segment and fsyncs the journal directory before returning.
Only then does synced_point() start at Clean.end and the new process may append. Bytes read from the page cache lack durability proof until then.
The M1c manifest and checkpoint writers live in pm-journal and read RecordedSync through pub(crate) fields.
There is no public accessor. M0 uses RecordedSync only in the process that obtained it (ours).
Rejected for now: a directory identity check. RecordedSync stays Clone + Copy. In M1c open_live checks the segment index, the SHA-256 of the genesis SegmentStart frame and the SHA-256 of the last frame ending at L under LOCK. This distinguishes copies that share a genesis but diverge by L.
See `recorded_sync_bound_to_directory` in LOG_FORMAT section 11.
Report the final path and digest in Cut. From P9b2, every open reports unacknowledged
backups in OpenReport.unacked_cuts so the caller can include the .note text in each P1 alarm and hold placements.

Generic `Writer::append` rejects Prepared (3) and Cancel (8) with WrongKind and consumes no seq.
Only `append_prepared`, `append_private_prepared` and `append_cancel` write these kinds.
Each takes a typed, owned input and returns its seq. Payloads use tab-separated key=value fields.
Encode opaque byte values as lowercase hex so tabs and arbitrary bytes round-trip.
Legacy Prepared (engine formats 1–3) keeps the full caller-supplied signed V2 POST bytes in `signed_order` as lowercase hex.
Slice D will build `signed_order`, `orderType` and `expiration` from one Intent.
Its test `prepared_fields_must_match_signed_bytes` will check their agreement.
The public GTC, expiring and FOK envelope variants share a digest and signature,
so checking those values alone cannot establish agreement.
The separate fields use `pm_types::UnixSeconds`, `pm_types::OrderType` and `pm_types::IntentId`.
Encode `expiration` as decimal u64 from `UnixSeconds::seconds()`.
Encode `order_type` as ASCII `Gtd`, `Fak` or `Fok`. Encode `intent_id` as decimal u64 from `IntentId::get()`.
Encode `order_hash` and `sig_sha256` (each `[u8; 32]`) as lowercase hex. The latter hashes only the signature bytes.
Expiration is outside the V2 EIP-712 hash. Slice B neither parses signed_order nor recomputes order_hash. Golden-vector hash recomputation follows in pm-sign.
Cancel uses one target key: `order_hash` (lowercase 0x hex) or `order_id` (hex of the UTF-8 bytes).
The optional `request` holds the exact cancel DELETE body. Omit the key for None. An empty value is allowed.

On reopen, decode every Prepared and Cancel in the kept prefix before writing a backup,
creating a cut note or truncating the segment. A malformed typed payload or a second durable
Prepared for the same IntentId or order_hash returns `OpenError::Io(InvalidData)`. Cancels add no intent IDs.

As in `Intent::new`, `Gtd` requires positive expiration. `Fak` and `Fok` require zero.
`Prepared::new` returns `JournalError::MalformedRequest` for a mismatch, empty `signed_order`,
or an encoded payload over `MAX_PAYLOAD`. Decode applies the same checks and error.
Decode rejects empty decimal fields and leading zeros in `expiration` and `intent_id`.
It also rejects a non-decimal ID, a value that does not fit u64, or zero (rejected by `IntentId::new`).
It rejects unknown order types and odd-length, uppercase or non-hex values in hex fields.
Cancel rejects an empty OrderId, invalid UTF-8 or more than 128 bytes in OrderId, or an encoded payload over MAX_PAYLOAD.
Each failed typed append leaves the round and next seq unchanged.
Fresh starts with an empty `BTreeSet<IntentId>`. Known, KnownOnDisk and acknowledged opens load it
from durable kind-3 records in the sole segment. Include unsynced appends in the set.
The writer also indexes buffered and durable order hashes. A repeated `IntentId` returns DuplicateIntent and a repeated order_hash returns DuplicateHash. Cancel targets may repeat.
After commit, drop and KnownOnDisk or Known reopen, decode_prepared and decode_cancel return
the original owned fields, including the full signed bytes. Replay never sends.

Engine formats 4–6 use `PrivatePrepared` and `append_private_prepared`. Kind 3
starts with `private=1`, followed by these canonical tab-separated fields:
`request_sha256`, `request_len`, `expiration`, `order_type`, `intent_id`,
`order_hash`, `sig_sha256`. Hashes are lowercase 64-digit hex and nonzero;
request length is 1..=65,536. The writer computes request digest/length from the
owned bytes and writes only this public receipt. It moves the same bytes into
Pending for the existing durability/one-use permit flow. Intent (kind 1), risk
reservation (kind 2), and immutable account opening (kind 515) supply the unsigned
fields. The format-4 opening also binds canonical CLOB origin and full SHA-256 of
the API owner. The engine checks the public order digest on replay, without
loading a signing key or claiming to verify a signature that is no longer stored.
Legacy and private receipts share the durable intent/hash uniqueness index.
A format-4 account refuses legacy full-body Prepared records and vice versa.

Format-4 HttpExchange (kind 4) contains a validated response projection plus an
`auth` object: operation, order hash, provider and owner hashes, timestamp,
request sequence/digest/length, response digest/length and coarse class. POST
binds its Prepared sequence and DELETE its Cancel sequence; GET uses sequence
zero and SHA-256 of an empty body, with the path determined by the order hash.
Replay refuses missing or mismatched binding before deriving OrderUpdate.
Transport failures and unparseable/error replies never persist their raw body.
The response owner is a full SHA-256 string; unknown fields are discarded.
Neither API authentication headers nor raw order signatures enter this format.

P10 (slice D, later) adds the send boundary described below.
Only `Writer::outbox<T>(&self) -> Outbox<T>` constructs an outbox (ours).
Multiple Outbox handles share one queue per writer and request type. Releasing a
Committed range consumes its queued entries and mints one permit set across all handles.
Writer IDs come from a process-wide counter (ours).
The writer records request_sha256 (lowercase hex SHA-256 of the exact outbound bytes)
and request_len (byte count) from the owned request buffer. Meta cannot override either
field. The writer moves the same buffer into Pending.request and returns the corresponding
Pending<T> (ours). Its fields and constructor
are private. It implements neither Clone nor Copy. Only this token names a
queueable request. Its writer, seq, kind and bytes come from that append.
Prepared records pm-sign's EIP-712 order_hash (§2.2). Cancel records the caller's target
(order_hash or orderID). For an orphan with owner present and unknown to the OMS, class 2 requires
an id matching a venue-reply orderID (a0), or a Prepared order_hash (a) while the hash gate is open.
The same proofs authorise pm-kill cancel-by-id. Venue-reply orderIDs remain
valid after the gate closes. A Cancel target records intent and never enters
the provable set.
For set (a), pm-kill requires created_at >= the matching Prepared time, as for
class 2. An earlier created_at means no cancel and P0. M1b vectors plus M2 probes
establish the gate. F81(c) re-verifies it on every live order POST and on replay by comparing
the reply orderID with the Prepared claim. Before releasing any further send after closure, commit and
fsync GateClosed (fact 17), then persist hash_gate_closed in the manifest.
On restart pm-kill reads the last GateClosed record and the manifest field.
Either indication of closure keeps the gate closed. Closure persists across restarts and new runs until new
`hash_gate_evidence` and approval are recorded (plan gate E).
If pm-kill cannot read either the journal or the manifest, it treats the gate as closed and must not use set (a).
One failure closes the gate, demotes every claim
to non-authorising, stops new orders and raises P0. Recovery identifies the sent bytes by
request_sha256 + request_len, never by the claim. request_sha256 digests the outbound body,
not the signature. A digest of a body containing a signature does not expose it (R15).

If Prepared names C but the permit contains order B and the process crashes before a reply,
recovery can look up only C: the venue accepts hash queries, never request_sha256.
NotFound on C is only a candidate. Void requires all five conditions in plan §2.1:
the fence has passed, market cancellation is clean, the hash lookup meets the candidate
or off-book conditions, the full-window trade query is empty, and positions and balances reconcile.
B surfaces as an unknown ID (ownership class 3). Raise P0, pause the market and keep the
reservation. The 10 s heartbeat expiry and GTD are the backstops. pm-kill's provable set
contains C, so it cancels nothing real and reports unprovable orders. This path must never
Void and release the reservation or authorise a cancel of B.

The separate `m0-codec-sha256` PR lands after P6b and before P9. Treat the in-tree
digest as crypto code. pm-codec uses `#![no_std]` + alloc from the start. Limit the
implementation to 120 code lines excluding tests and fixtures. Use no unsafe code
and allow no indexing or arithmetic panics (use chunks_exact, iterators, `wrapping_*`
and rotate_right). Provide incremental update/finalize for segment hashing. Prefer
updating the digest as records are appended to avoid a whole-segment reread on the main loop.

Copy the full official NIST CAVP SHA256ShortMsg.rsp, SHA256LongMsg.rsp and SHA256Monte.rsp
(Monte Carlo) from the NIST archive into fixtures as hex text with the archive URL and
copy date. Preserve the originals without regeneration and assert every pair. The three
FIPS 180-4 examples alone are insufficient. Cover 0, 1, 55, 56, 57, 63, 64, 65, 119,
120 and 128 bytes, 1 MiB (journal maximum payload), and one million 'a' bytes.
For messages up to 1 KiB, check update/finalize at every byte split. For larger
messages, test in-range splits at each block boundary −1/0/+1 and at offsets
55/56/63/64/65 from the starts of the first and last blocks. Also feed each
large message in fixed chunks of 1, 7, 63, 64, 65 and 4096 bytes.

Require two dev/test-only differentials on identical inputs: Python hashlib.sha256
(including empty, short and long buffers), and committed sha256sum/openssl dgst
fixtures regenerated and compared by a CI script like `scripts/check_*.sh`. From M1b,
also compare in-process against sha2 as a dev-dependency outside the R2 release count,
like trybuild. Keep the oracle tooling out of release builds. Run external tools in
the harness or CI only: pm-codec tests must never spawn a process (`std::process::Command` is banned).

In the later send path, the signer/engine builder supplies typed PreparedMeta with required unsigned_fields,
order_hash and sig_sha256 (digest only, never a raw signature). CancelMeta requires
the supplied target. Paper and resimulate use the same append path, leave order_hash
empty and omit sig_sha256. Recovery of a paper journal never performs a venue lookup.
pm-journal hashes raw request bytes via pm-codec and does no Keccak, EIP-712 or JSON parsing.
Dropping a Pending without queueing leaves the Prepared or Cancel durable once committed but never sent; recovery treats “Prepared, no reply” as Unknown.
Outbox<T>::queue consumes Pending<T> by value. A foreign token returns
QueueError::WrongWriter. Rejected: queue(seq, Vec<u8>) let any bytes sit
under any seq. Committed carries its issuer's private
WriterId field. `release(&Committed)` checks the issuer before touching
the queue. A mismatch returns ReleaseError::WrongWriter. Release never panics.
Rejected: a seq range alone can match records from another writer.
For each queued seq in range, release moves the bytes into a typed permit.
Remove each released entry so a
second release cannot send it twice. Only release can mint `SendPermit<T>`.
The pure core emits records. pm-journal owns Pending, Committed and SendPermit. pm-types owns
the PlaceOrder and CancelOrder markers (F52a). At M2 pm-venue consumes a
place permit in `submit_order` and a cancel permit in `cancel`.
SendPermit implements neither Clone nor Copy. Its `into_request(self)`
consumes it and returns its seq, committed request_sha256, claim and owned bytes. pm-venue sends only those
bytes. P10 carries the recorded digest and claim through Pending into SendPermit.
Before the socket write (S7, M2), pm-venue checks SHA-256 of the permit bytes
against request_sha256 and decodes the body once. For place it compares every
decoded recovery field (including price, size, side, token and expiration) with
unsigned_fields, the salt with OrderKey, and SHA-256 of the body's signature
with sig_sha256. It recomputes the EIP-712 order_hash with pm-sign from the
decoded order and compares it with the Prepared claim. For Cancel it compares
the body's target ID with the recorded target as strings, without Keccak. Any mismatch
means no send, gate closed, new orders stopped and P0. Rejected (ours): a caller-supplied payload at append or a second request argument could bind the record to one order and send another.

| Crash boundary | Durable evidence | Recovery action and reason |
|---|---|---|
| Before intent or risk commit | None from this round | Nothing to apply. |
| Risk committed, before B | RiskDecision alone | Release the reservation. Signing could not send. |
| B through request in flight | Prepared, no reply | Enter Unknown and query. The same prefix covers both outcomes. |
| Venue processed, before C | Prepared, no reply | Reconcile by lookup. Resending could duplicate the order. |
| After C, partial group | HttpExchange without OrderUpdate | Apply the recorded reply once; its orderID proves ownership under (a0). |
| GateClosed fsynced, before manifest update | GateClosed, stale manifest | Restore the closed gate. pm-kill drops set (a); reply orderIDs (a0) remain valid. |
| After C, before apply | HttpExchange and OrderUpdate | Apply the recorded reply once. |

Point B commits Prepared. Point C commits the reply or timeout. F40 removed
point A, the pre-signing OrderBuilt sync, because every crash before B has
the same send outcome. The durable RiskDecision already accounts for exposure.

Every write or sync error poisons the writer. Never retry on the same fd because
a later success cannot establish what the failed sync saved. Enter the
plan §2.4 stop procedure, including on side-file, checkpoint or manifest
failure. Halt new placements, issue risk-reducing cancels via the fallback
path and exit nonzero. Heartbeats and reads need no permit because they
cannot open a position. R5 covers all state-changing requests: place, cancel and
fallback cancel. Append and fdatasync each fallback Cancel before sending
(ours). Recovery must see which cancels were attempted. Rejected: sending
a risk-reducing cancel without its durable record.
Keep the fallback file in the journal directory on the same filesystem (ours).
A full journal filesystem can fail its fdatasync with ENOSPC. If that sync
fails, the engine fails closed and sends no risk-reducing cancel. The
out-of-band pm-kill keeps cancelling when the disk is full (DESIGN.md §9,
F86c). Rejected: relying on a second on-disk path for emergency cancels.

Use dev-only trybuild, at least three counterexamples per guarantee (ours).
Test external permit construction by struct literal, a nonexistent public
constructor and struct update. Test venue calls by omitting a place permit,
omitting a cancel permit and passing a place permit to cancel. Compile
these against the real M2 signatures so the call sites enforce R5.

## 5. Record classes and fsync

| Class | Plan §2.3 records | Flush rule and reason |
|---|---|---|
| Fact | Intent, RiskDecision, Prepared, HttpExchange, OrderUpdate, Decision, Trade, Cancel, Control, Checkpoint, Redeem, Recovery, Reconcile, OrderLookup, SettlementDelayStart, SettlementDelayEnd, GateClosed (fsync before further sends) | fdatasync at round end because recovery applies these facts. |
| Input | MarketMeta, MktEvent, ClockSample, FeedGap | Sync with facts or on the main loop's 1 s flush (ours) to bound input loss. |
| Run | RunStart, HeartbeatSent, HeartbeatAck, Alarm | Same as input so operational history follows the run. |
| Diagnostic | LatencySample | Never forces a sync because recovery does not depend on timing samples. |
| Fact-like | SegmentStart | Sync on segment creation under §4. |

One table in pm-journal maps kind to class (ours). Append rejects kind 0
and every unassigned kind with JournalError::UnknownKind. Rejected:
caller-supplied classes could suppress a required fact sync.

One sync covers all preceding writes on the fd. Before the main loop arrives, commit fdatasyncs any round with a Fact, Input or Run record.
Only a Diagnostic-only round skips the sync. The main loop adds 1 s coalescing.
Then only a fact round or a due input/run flush calls fdatasync. A diagnostic may reach disk with either.

## 6. Format v1 kind registry

Kind numbers fixed at first implementation; changing them bumps schema_ver.
The following u16 assignments and reserved ranges are ours. Keep one number
per kind so tools can identify a record without parsing its payload.

1. Intent
2. RiskDecision
3. Prepared
4. HttpExchange (order POST replies carry the Prepared seq and request_sha256 to bind the reply to the committed bytes and cross-check orderID against the claim on replay)
5. OrderUpdate
6. Decision
7. Trade
8. Cancel
9. Control
10. Checkpoint
11. Redeem
12. Recovery
13. Reconcile
14. OrderLookup
15. SettlementDelayStart
16. SettlementDelayEnd
17. GateClosed

Facts use 1–17. Reserve 18–255 for additional facts and 0 as unassigned.

256. MarketMeta
257. MktEvent
258. ClockSample
259. FeedGap
260. CaptureBatch (independent recorder, schema in `docs/RECORDER_DESIGN.md`)

Reserve 261–511 for inputs.

512. HeartbeatSent
513. HeartbeatAck
514. Alarm
515. RunStart

Reserve 516–767 for run records.

768. LatencySample

Reserve 769–1023 for diagnostics.

1024. SegmentStart

Reserve 1025–65535 for future allocation. SegmentStart frames a segment.
Its seq participates in the same continuity check as an ordinary fact.

## 7. Decision and supporting evidence

The loop records each time- or evidence-driven transition as a Decision fact
at the instant it decides (F44, L498–L504). The payload has these fields.

| Field | Meaning |
|---|---|
| kind | EnterQuarantine, FencePassed, Void, Reopen, Pause, Resume, Escalate, WatchAdd, WatchRemove or ReopenBudgetExhausted |
| order_key or market | Scope of the transition |
| cause | Reason for changing state |
| evidence_ids | Identifiers of the observations used |
| decided_at_ns | Decision time from the selected pm-clock bound |
| bound | upper or lower, written on every Decision (F85(1)) |

Use upper by default. FencePassed uses lower because even the earliest
possible time must have cleared the fence. Apply the same rule to safety
checks that require proof a threshold has passed. [Clock bounds](DESIGN.md)

Every direct lookup writes an OrderLookup fact with its evidence ID,
order key, normalized result (Found, NotFoundCandidate or Unknown),
SHA-256 of the raw reply when present, and parser version (F69(2/3)).
Keep the normalized order observation for Found. A Void Decision cites
the evidence IDs of both direct lookups so its proof survives parser changes.
Set ever_seen on any observation of the order key, including a POST reply carrying an orderID (a0), a Found direct lookup, or a list, WS or trade observation.
Persist each order's bit in the checkpoint and digest. A later negative lookup cannot erase prior evidence.

SettlementDelayStart and SettlementDelayEnd each carry trade key and time
(F78(2)). Keep the start of an outstanding delay across recovery. MINED
and RETRYING share Provisional, so changes between them cannot restart the
10-minute (ours) alarm. The recorded interval makes the alarm replayable.

Recover applies recorded decisions without reading a clock, consuming
ClockSample or rerunning a parser. Restore fences, next query times and
query counts. Evaluate overdue work with the current clock in the first
live round and record new decisions there. Forge owns the M2 evidence
producers. Antirez owns the M2 `reparse` golden test.

## 8. Redaction before persistence

R15/F76 replaces §2.1's instruction to store raw bytes verbatim in the
side file (plan text updated in this PR: L323 in 2.1 and the reply-body line
in 2.3). Redact before every persistence exit, including journal
HttpExchange, raw side file, crash reports and probe excerpts. Redacting
a displayed copy cannot remove credentials already written to disk.

| Material | Persisted representation |
|---|---|
| Request headers | Allow only content-type, content-length, user-agent. |
| Reply headers | Allow only content-type, content-length, date, cf-ray. |
| POLY_* auth headers | Drop all of them. |
| Private WS subscription | Remove the entire auth object, including apiKey, secret and passphrase. |
| Signed order | Formats 4–6 store unsigned intent fields and request/order/signature hashes only (§4). Legacy formats 1–3 retain full signed_order solely for the old mock path. |
| owner in a body | Formats 4–6 bind the full SHA-256 of the ID; short references are for display only. Never persist the owner key. |
| Parsed reply | Field-redact before retaining up to 64 KiB (ours). Store only SHA-256 for the excess. |
| Unparseable authenticated reply | Store only length, SHA-256 and a coarse class of the first bytes. Never copy a prefix into the class. |

Allowlist known body fields per endpoint before persistence (ours).
Store only a SHA-256 digest for each unrecognised field. Apply the
representations above to allowed fields. Rejected: a denylist would
persist new credential fields until someone recognised their names.

Hash the original reply in memory for lookup evidence. A digest identifies
the input without leaking it. Scrub imported probe fixtures with pm-ctl scrub.
Forge implements redaction and Antirez owns the M1c canary across valid and
malformed replies, WS frames, persisted files, fixtures and pm-ctl output.

## 9. Segments, manifest and checkpoint (M1c)

Use /var/lib/pm/journal/ on the host so the STOP mount check has a stable
target. In P9a1 each segment begins with SegmentStart carrying only format_ver,
schema_ver, run_id, first_seq and prev_segment_sha256. SegmentStart adds release_sha and config_sha
when open takes them as parameters (M1c). P9a1 genesis has utc_ns = mono_ns = 0 because open_live has no clock parameter.
A reader must not treat zero timestamps in SegmentStart as corruption. M1c adds the clock with release_sha and config_sha. RunStart also carries both to identify the producing run.
Decision for review (ours): M0 journals are disposable. An M1c reader refuses (Refused, nothing touched) a genesis SegmentStart that lacks release_sha or config_sha; there is no migration and a P9a1-era directory is never opened by M1c code.
Rejected: accepting a missing field for format_ver=1, because R11/R16 need the pinned release and genesis is never rewritten.

Create every new segment under section 4. Use create_new for the tmp, write SegmentStart,
fdatasync it, hard_link the tmp to the final name, fsync the journal directory, remove the tmp and fsync the directory again before the first proof.
Checkpoint and manifest writers record L only from Writer::synced_point() (ours).
Its offset lies within the synced prefix.

Rotate in this order (L540–L548). Each step establishes the next one's input.

1. fdatasync the old segment to finish its durable prefix.
2. Compute SHA-256 of that segment to link its exact contents.
3. Write the temporary manifest and fsync it to persist the new inventory.
4. Rename it over the manifest to publish the inventory atomically.
5. fsync the directory to persist the rename.

The manifest field hash_gate_closed persists closure alongside GateClosed (§4).
The manifest is authoritative for segment inventory. Admit an unlisted segment only if its seq
continues the chain and prev_segment_sha256 matches the previous segment.
If two segments compete to continue the chain, refuse admission (ours).
Rejected: seq alone cannot distinguish competing histories.
Move discontinuous segments to orphan/ for inspection.
Archive old segments compressed so the original history remains available.

Write Checkpoint{state, digest} every 10 minutes or 100,000 records (ours),
whichever comes first. Include the watch list, quarantine progress, pauses
and release conditions, reopening counts and remaining budgets, evidence
and alarm deduplication, ever_seen and pending delay state. Recompute the
digest on load. A torn checkpoint (FP26) or a CRC-valid digest mismatch
(FP27) falls back to the previous checkpoint with a warning. Replay forward.

`pm-ctl check --fix` and automatic cuts follow section 4 under the same LOCK.
Read the whole segment once under LOCK. Hash and back up exactly the classified bytes.
In P9b2, for this segment and truncate_at, take the highest existing decimal generation.
Start at 1 if none exists. Advance by one if that generation has a valid .ack.
Otherwise retry the same generation. An old ack never covers a new cut.
Ensure backup/ exists (mkdir if absent). Always fsync the journal directory on the first cut,
on retry and on reuse, before writing any backup file and before set_len.
Rejected: fsync only after a new mkdir. A crash between mkdir and fsync would skip the sync on retry.

Publish the backup image, note sidecar and ack by the same rule (ours).
Create `<name>.tmp` with create_new, write the bytes and fsync the file.
Publish with std::fs::hard_link(tmp, name) without replacement. Fsync backup/,
remove the tmp and fsync backup/ again. A partial final name cannot arise.
Rejected: rename silently replaces an existing final name on POSIX.
Always write the tmp and attempt the link. Only hard_link returning AlreadyExists detects a collision.
Rejected: an exists() pre-check races with publication.
On AlreadyExists, re-read the final backup. Reuse it only if length and SHA-256 match the classified bytes.
For a note or ack, reuse only byte-identical content. On a match remove our tmp and fsync backup/.
On a mismatch return OpenError::BackupExists { path } with the colliding path. Nothing is replaced or truncated.
For a note mismatch, Display prints `{path}: holds a different note; retry with the original note (the exact text stored there)`. Other collisions print `{path}: exists with different bytes`.
That retry reuses the existing note and completes the cut.
Any other link failure returns BackupFailed with the segment untouched.

Re-read the published backup and verify length and SHA-256 against the classified bytes.
On mismatch return BackupExists before truncate. After verification, open_acknowledged publishes
the cut-time OperatorAck note as `<final>.note` before set_len.
The note and ack both contain UTF-8 `backup_sha256=<64 lowercase hex>\tnote=<note>\n`.
Call set_len(at), fdatasync the segment and fsync the journal directory before reporting Cut,
appending or issuing Committed. The later pm-ctl ack action publishes its acknowledgement
note as `<final>.ack` with the same rule.
The pm-ctl ack action takes the same LOCK, so it cannot write an ack while a live engine holds it; an in-process ack never clears a hold, and the engine learns of an ack only after a restart.
An ack counts only if readable, newline-terminated and parseable, with the SHA-256 of that
final backup and a nonblank note. A missing, empty, short, unreadable or mismatched ack counts as unacked.
An invalid ack leaves the P1 alarm active and placements held. Under LOCK the ack action may first
rename it to `<final>.ack.bad-<k>`, preserving its bytes. Use the first unused decimal k starting at 1.
Fsync backup/, then publish a valid ack with the same rule.
Rejected: letting hard_link replace an invalid ack. The publish rule never replaces a final name.
From P9b2, OpenReport.unacked_cuts lists all final names without a valid ack.
The caller includes the .note text in each P1 alarm and holds placements.

## 10. Interface signatures

P9-D tightened the pm-journal open, error and meta sketches. P10 defines `Digest` and `Claim<T>`.
Design notation only. Private fields confine the durability proof to its issuer.

```rust
// pm-codec
/// Framing constants used by readers and writers.
pub const MAGIC: [u8;4] = *b"PMJ1";
pub const HEADER_LEN: usize = 44;
pub const MAX_PAYLOAD: u32 = 1 << 20;
pub const MAX_ROUND_BYTES: u64 = 4 << 20;
/// Pass 0 for a new digest or the previous return value to continue; returns the final-XOR digest.
pub fn crc32c(init: u32, bytes: &[u8]) -> u32;
/// Decoded little-endian fields. HeaderFields omits the derived len and crc.
pub struct Header { pub len: u32, pub crc: u32, pub seq: u64, pub kind: u16,
    pub schema_ver: u16, pub run_id: u32, pub utc_ns: u64, pub mono_ns: u64 }
/// Append one framed payload to out.
pub fn encode_record(h: &HeaderFields, payload: &[u8], out: &mut Vec<u8>) -> Result<(), EncodeError>;
/// Return Some(declared little-endian length) if all 44 header bytes are present at off
/// and the length is at most MAX_PAYLOAD. Otherwise return None. Payload bytes are optional.
pub fn header_len_at(buf: &[u8], off: usize) -> Option<u32>;
/// Borrow one complete record. Check bounds before slicing.
/// Check order is Short (header), BadMagic, LenTooBig, Short (payload), then BadCrc.
pub fn decode_at(buf: &[u8], off: usize) -> Result<RecordView<'_>, DecodeError>;
pub enum DecodeError { Short, BadMagic, LenTooBig, BadCrc }
/// Recorded lower bound on the exclusive durable end, measured from the segment start.
pub struct SyncPoint { pub segment: usize, pub offset: u64 }
/// Caller's knowledge of the durable end of the journal.
pub enum DurableBound { Fresh, Known(SyncPoint), UnknownOperatorAcked }
/// Inspect bytes without modifying them. Clean.end is the final segment offset.
pub fn classify(segments: &[&[u8]], expected_first_seq: u64, bound: DurableBound) -> Verdict;
pub enum Verdict {
    Clean { last_seq: Option<u64>, end: u64 },
    TornTail { segment: usize, truncate_at: u64, tail_len: u64 },
    ZeroTail { segment: usize, truncate_at: u64, tail_len: u64 },
    MidCorruption { segment: usize, offset: u64, reason: CorruptReason },
}

pub enum CorruptReason {
    FreshNotEmpty, LaterValidRecord, SeqGap, DurableDamage, NotLastSegment, TailTooLong, ZeroTailUnproven,
}

// pm-journal
// pm-journal reuses pm_codec::MAX_ROUND_BYTES.
// P9a1 shipped without WriterId and Committed.writer. P9a2 adds both.
pub struct WriterId(u64);
// P9a2. #[non_exhaustive], private note, consumed by value.
// No Clone, Copy, Default, From, FromStr or Deserialize (no serde).
pub struct OperatorAck { note: String }
impl OperatorAck {
    /// Reject an empty or whitespace-only note with EmptyOperatorNote.
    /// Otherwise reject any char::is_control character or a note longer than 512 bytes with BadOperatorNote.
    pub fn new(note: &str) -> Result<OperatorAck, OpenError>;
}
#[derive(Clone, Copy)]
pub struct RecordedSync { .. } // Private fields, no constructor.
pub enum LiveBound { Fresh, Known(RecordedSync), KnownOnDisk }
pub struct DroppedTorn { pub at: u64, pub len: u64 }
/// KnownOnDisk also reports an outstanding auto-cut after restart.
pub struct OpenReport { pub placement_hold: Option<PlacementHold>, pub dropped_torn: Option<DroppedTorn>, pub last_seq: Option<u64>, pub cut: Option<Cut> }
/// backup is the final path: backup/<segment-file-name>.cut-<truncate_at>.<generation>.
pub struct Cut { pub kind: CutKind, pub segment: usize, pub at: u64, pub len: u64,
                 pub backup: PathBuf, pub backup_sha256: [u8; 32] } // SHA-256 of the whole-segment backup
pub enum CutKind { Torn, Zero }
pub enum OpenError { Locked, Io(io::ErrorKind), Refused { segment: usize, offset: u64, reason: CorruptReason },
                     MultiSegment, // P9a2 through P9c. P9d replaces this refusal with the chain verifier.
                     TailNeedsRecovery { kind: CutKind, segment: usize, at: u64, len: u64 }, // Live open before M1c
                     NonGenesisSegment, UnknownEntry(String),
                     BackupExists { path: PathBuf }, // final backup, .note or .ack that collided
                     BackupFailed(io::ErrorKind), EmptyOperatorNote, BadOperatorNote }
/// Sole owner of the directory lock, file and sequence allocator.
pub struct Writer { .. }
impl Writer {
    /// On create, sync SegmentStart and its parent directory before issuing a proof.
    /// KnownOnDisk derives the append position from consecutive CRC-valid frames.
    /// With no final segment it returns Refused{0,0,DurableDamage}.
    /// A damaged genesis frame returns NonGenesisSegment. After a valid genesis,
    /// it backs up and cuts qualifying Torn and Zero suffixes and reports the placement hold.
    /// Oversized zero tails, complete-frame CRC errors and mid-file damage return Refused.
    /// Before M1c a recoverable suffix after a recorded L returns TailNeedsRecovery.
    /// From P9a2 through P9c, refuse a second segment with MultiSegment.
    pub fn open_live(dir: &Path, run_id: u32, bound: LiveBound) -> Result<(Writer, OpenReport), OpenError>;
    /// pm-ctl only. Use the section 9 publish rule for the backup and, after verification, the .note sidecar before set_len.
    pub fn open_acknowledged(dir: &Path, run_id: u32, ack: OperatorAck) -> Result<(Writer, OpenReport), OpenError>;
    /// Return the durable end (segment, offset). Advance only after successful fdatasync.
    /// Set the initial point to the end of SegmentStart only after directory fsync.
    /// On clean reopen start at Clean.end after segment fdatasync and journal-directory fsync.
    /// Return Poisoned after an I/O failure. Checkpoints and manifests take L only here.
    pub fn synced_point(&self) -> Result<RecordedSync, JournalError>;
    /// P10 (later).
    pub fn outbox<T>(&self) -> Outbox<T>;
    /// Buffer a non-request record. Reject Prepared and Cancel.
    pub fn append(&mut self, kind: u16, utc_ns: u64, mono_ns: u64,
                  payload: &[u8]) -> Result<u64 /*seq*/, JournalError>;
    pub fn append_prepared(&mut self, utc_ns: u64, mono_ns: u64, prepared: Prepared)
                           -> Result<u64 /*seq*/, JournalError>;
    pub fn append_cancel(&mut self, utc_ns: u64, mono_ns: u64, cancel: Cancel)
                         -> Result<u64 /*seq*/, JournalError>;
    /// None when the round has no fact and no flush is due.
    pub fn commit(&mut self) -> Result<Option<Committed>, JournalError>;
}
/// Slice B. See the payload checks in §4.
pub struct Prepared { .. }
impl Prepared {
    pub fn new(signed_order: Vec<u8>, expiration: pm_types::UnixSeconds, order_type: pm_types::OrderType,
               intent_id: pm_types::IntentId,
               order_hash: [u8; 32], sig_sha256: [u8; 32]) -> Result<Prepared, JournalError>;
}
pub enum Target { OrderHash([u8; 32]), OrderId(String) }
pub struct Cancel { .. }
impl Cancel { pub fn new(target: Target, request: Option<Vec<u8>>) -> Result<Cancel, JournalError>; }
pub fn decode_prepared(payload: &[u8]) -> Result<Prepared, JournalError>;
pub fn decode_cancel(payload: &[u8]) -> Result<Cancel, JournalError>;
/// Private range, issued after fdatasync.
pub struct Committed { writer: WriterId, first_seq: u64, last_seq: u64 }
impl Committed { pub fn first_seq(&self) -> u64; pub fn last_seq(&self) -> u64; }
/// P10 (later): Pending, Outbox, queue, release and SendPermit.
#[must_use]
pub struct Pending<T> { writer: WriterId, seq: u64, kind: u16, request: Vec<u8>, request_sha256: Digest, claim: Claim<T>, _t: PhantomData<T> }
/// Release only queued requests covered by the proof.
pub struct Outbox<T> { .. }
impl<T> Outbox<T> {
    pub fn queue(&mut self, p: Pending<T>) -> Result<(), QueueError>;
    pub fn release(&mut self, c: &Committed) -> Result<Vec<SendPermit<T>>, ReleaseError>;
}
pub enum QueueError { WrongWriter }
pub enum ReleaseError { WrongWriter }
/// Single-use capability for the matching operation.
pub struct SendPermit<T> { seq: u64, request: Vec<u8>, request_sha256: Digest, claim: Claim<T>, _t: PhantomData<T> }
impl<T> SendPermit<T> { pub fn into_request(self) -> (u64, Digest, Claim<T>, Vec<u8>); }
/// First I/O failure reports Io. Later calls report Poisoned.
pub enum JournalError { Poisoned, Io(io::ErrorKind), RoundFull, PayloadTooBig, // payload over MAX_PAYLOAD at append
                        SeqExhausted, // seq u64::MAX can be appended. Return SeqExhausted for the one after it.
                        UnknownKind, WrongKind, MalformedRequest, DuplicateIntent }

// pm-types (later)
/// Distinguish place and cancel at the send boundary.
pub enum PlaceOrder {}
pub enum CancelOrder {}
```

The fault-inject Cargo feature hooks write, file sync and directory fsync for EIO and ENOSPC,
and write for short writes. Crash injection drops unsynced bytes and
leaves random tail garbage at the remembered sync boundary (plan §4.3).

## 11. Test plan

The later dev-only R5 compile-fail fixtures are `permit_literal`, `permit_constructor`,
`permit_struct_update`, `submit_missing_permit`, `cancel_missing_permit` and
`cancel_with_place_permit`. Add `permit_clone` and `permit_reuse` to check single use.
Add `queue_raw_seq`, `queue_cancel_into_place_outbox` and `queue_token_twice`.
Each must fail for the access, type or move error in §4.
The compile-fail fixture `append_prepared_mismatched_request_rejected` attempts
to attach foreign bytes to a Prepared token. Neither Prepared nor Cancel
accepts a second request argument at append, and neither Pending nor SendPermit
has a public constructor from raw bytes.

These are required test names. Milestones: the codec and writer tests
(`crc32c_*` through `seq_continues_across_reopen`, except `side_file_io_failure`)
land in M0; `side_file_io_failure`, `rotation_crash_matrix`,
`checkpoint_fallback`, `recovery_is_idempotent`, `repair_backup_first` and
`redaction_canary_all_exits` land in M1c; `reparse`,
`decision_replay_clock_shift` and `settlement_delay_replay` land in M2. Use hex text fixtures under fixtures/pmj/
with a .hex suffix so git retains them. Avoid data/ and .log fixture names.
M0 exercises codec and writer. M1c repeats the file failures in a synthetic
journal client with real record classes, release and a counting stub venue.

| Exact test name | Required observation | Plan |
|---|---|---|
| `crc32c_known_vector` | Standard check value in §2. | R8 |
| `crc32c_table_vs_bitwise` | Table implementation agrees with an independent bitwise reference. | R7/R8 |
| `header_round_trip_and_offset_golden` | Compare independent hex bytes at every offset, then decode. | R8 |
| `len_over_1_mib_rejected` | LenTooBig before payload access. | R7/R8 |
| `flip_each_len_byte_bad_crc` | For each len byte compare the damaged checksum domain against stored CRC. Expect BadCrc on complete in-range frames. See below. | R7/R8 |
| `truncate_last_record_every_offset` | With L at the final record start, each cut strictly inside the final record yields TornTail at its start. Exact record boundaries are Clean. | FP2/R7 |
| `truncate_earlier_record_every_offset` | Cut each earlier record while retaining the later framed bytes. At every interior cut expect MidCorruption at the damaged record. | FP33/R7 |
| `byte_flip_matrix` | 50 records (ours), k in {1,25,49,50}, flip each byte of magic, len, crc, seq and payload. Only k=50 may be TornTail. Save verdicts as golden text. | R7/R8 |
| `group_commit_half_written` | TornTail with a bounded partial final record. A later valid record gives MidCorruption. | FP33/R7 |
| `magic_inside_payload` | Embedded PMJ1 failing CRC or seq cannot end the scan. | R7 |
| `torn_tail_before_durable_end_refused` | Bounded torn suffix starts before L. Return DurableDamage and keep the bytes. | M0/R7 |
| `valid_frame_seq_gap_at_eof_refused` | A CRC-valid final frame skips the expected seq. Return SeqGap and keep it. | M0/R7 |
| `clean_end_before_durable_end_refused` | Shorten at a frame boundary before L. Return DurableDamage and preserve the file. | M0/R7 |
| `zero_tail_longer_than_round_refused` | D >= known L, but the zero run exceeds 4 MiB by one byte. Refuse and keep it. | M0/R7 |
| `zero_tail_after_last_fsynced` | Golden all-zero suffix of at most 4 MiB starts at or beyond explicit sync point, yields ZeroTail. | F50/R7/R8 |
| `two_fsynced_records_zeroed` | Explicit sync point beyond two erased records yields MidCorruption. Reopen preserves every byte. | F77/R7 |
| `nonzero_overlong_tail_refused` | Golden suffix exceeds rule 3 limit. Report D and length, retain bytes. | F50/R7/R8 |
| `crash_drop_unsynced_plus_garbage` | Inject bounded torn garbage, reopen and compare recovered prefix with last committed bytes. | FP2/R5/R7 |
| `crash_before_round_write` | Reopen returns previous prefix, zero sends. | FP1/R5 |
| `crash_after_write_before_sync` | Drop unsynced write, trim and warn if a partial tail survives. | FP2/R5 |
| `segment_create_dir_fsync_failure` | Fail parent fsync after syncing SegmentStart. During open_live return Io. An existing writer is poisoned. No Committed, stub venue count 0. | M0/R5 |
| `sha256_cavp_short` | Assert every ShortMsg pair. | M0 m0-codec-sha256 |
| `sha256_cavp_long` | Assert every LongMsg pair. | M0 m0-codec-sha256 |
| `sha256_cavp_monte` | Assert every Monte Carlo result using the supplied seed and NIST iteration procedure. | M0 m0-codec-sha256 |
| `sha256_boundary_lengths` | Check every boundary and both large inputs in §4. | M0 m0-codec-sha256 |
| `sha256_incremental_every_split` | Compare update/finalize with the expected digest at every byte split through 1 KiB. For larger vectors use the block-boundary and first/last-block offsets above and fixed chunks of 1, 7, 63, 64, 65 and 4096 bytes. | M0 m0-codec-sha256 |
| `sha256_vs_oracle` | Compare with committed command-line oracle fixtures verified by CI, and with sha2 in-process from M1b. | M0 m0-codec-sha256 |
| `sha256_diff_python_hashlib` | Compare identical empty, short and long inputs against Python hashlib.sha256 in the external harness. | M0 m0-codec-sha256 |
| `generic_append_still_rejects_prepared_and_cancel` | append(3) and append(8) still return WrongKind, consume no seq, and leave the file unchanged. A later typed append still gets the next seq. | slice B |
| `append_prepared_persists_signed_bytes_and_separate_fields` | Use a V2 golden vector's public signed outbound bytes, a `UnixSeconds` expiration, an `OrderType`, a chosen nonzero `IntentId`, order_hash=digest and sig_sha256=SHA-256 of the signature bytes only. Append, commit, decode and assert every field including the full signed bytes. Never read throwaway keys from the evidence pack. | slice B |
| `append_cancel_round_trips_target_and_request` | append_cancel with an OrderHash and with a 128-byte OrderId; reject 129-byte OrderId with MalformedRequest. Commit and decode. OrderHash renders as lowercase 0x hex on the payload. | slice B |
| `append_prepared_rejects_duplicate_intent` | Two append_prepared calls with the same `IntentId`: the second returns DuplicateIntent, consumes no seq, and the first record is the only Prepared. Also after commit, drop, and KnownOnDisk reopen, a further append_prepared with that `IntentId` is refused the same way (the intent set is recovered from disk). A different `IntentId` succeeds. | slice B |
| `replay_decodes_typed_owned_prepared_and_cancel` | After commit, drop, and KnownOnDisk reopen, walk the durable bytes, decode_prepared / decode_cancel, and assert the owned values equal the originals (field-by-field, including the full signed bytes). Replay does not send. | slice B |
| `typed_append_malformed_consumes_no_seq` | Try empty `signed_order`, Gtd with zero expiration, Fak or Fok with positive expiration, and a signed_order too long to fit MAX_PAYLOAD. Reject zero intent IDs, noncanonical decimals, invalid hex, unknown order types, and duplicate or unknown keys on decode. Each returns MalformedRequest, consumes no seq, and buffers no record. | slice B |
| `duplicate_durable_intent_refuses_reopen` | Two CRC-valid Prepared frames for intent 9 cause InvalidData and leave the directory unchanged. | slice B |
| `malformed_durable_prepared_refuses_reopen`, `malformed_durable_cancel_refuses_reopen` | KnownOnDisk refuses an undecodable typed frame without modifying the segment. | slice B |
| `invalid_prepared_refuses_acknowledged_cut` | An invalid kept Prepared followed by a torn tail causes InvalidData before backup or truncation. | slice B |
| `order_type_boundaries_survive_reopen` | Round-trip matching GTD, FOK and FAK envelopes, including both GTD limits. Decode twice and compare the ordered fields. | slice B |
| `round_full_leaves_intent_available` | Retry the refused intent after commit and verify an earlier intent still returns DuplicateIntent. | slice B |
| `reopen_recovers_every_prepared_intent` | Recover all three intents across a committed round containing a Cancel. | slice B |
| `cancel_rejects_malformed_targets_and_fields` | Reject empty, ambiguous and malformed targets, duplicate and unknown keys, and trailing junk. | slice B |
| `failed_io_poisons_typed_appends` | A failed commit poisons both typed append methods and subsequent commits. | slice B |
| `prepared_fields_must_match_signed_bytes` | Verify that the caller derives the signed bytes and separate fields from one Intent. | slice D (later) |
| `append_prepared_record_matches_request` | Call `append_prepared`, queue the token, commit, and release the permit. Decode the committed Prepared record and assert its request_sha256 and request_len equal the lowercase hex SHA-256 and byte count of the permit bytes. | M0 runtime/R5 (later) |
| `append_cancel_record_matches_request` | Call `append_cancel`, queue the token, commit, and release the permit. Decode the committed Cancel record and assert its request_sha256 and request_len equal the lowercase hex SHA-256 and byte count of the permit bytes. | M0 runtime/R5 (later) |
| `append_prepared_records_signer_claim` | Append request B with a distinct order_hash claim C. Commit and decode Prepared. Assert order_hash equals C and recovery identifies the sent request by B's request_sha256. | M0 runtime/R5 (later) |
| `append_cancel_records_target_claim` | Append a cancel request whose body targets B with a supplied target claim C distinct from B and no unsigned place fields. Commit and decode Cancel. Assert the recorded target equals the supplied C despite B in the body and recovery identifies the sent request by the cancel request_sha256. | M0 runtime/R5 (later) |
| `presend_rejects_unsigned_field_mismatch` | Vary one unsigned field or the recorded signature digest. Each case produces zero socket writes, P0 and a closed gate. | M2 pm-venue |
| `presend_rejects_size_a_record_size_b_body` | Record size A with the correct digest and claim for a size B body. Assert zero socket writes, P0 and gate closed. | M2 pm-venue |
| `cancel_target_never_enters_provable_set` | With the gate open, name a foreign ID in both CancelMeta and the Cancel body. Assert pm-kill excludes it. | pm-kill |
| `gate_closed_survives_restart` | Crash after GateClosed fsync, before the manifest update. Restart with the stale manifest and verify pm-kill honours closure. Repeat after the manifest update. | Recovery / pm-kill |
| `kill_set_a_rejects_earlier_created_at` | With the gate open and only a matching Prepared hash, an earlier created_at produces zero cancels and P0. | pm-kill |
| `venue_refuses_claim_mismatch` | Exercise the §4 pre-write checks with a wrong digest, a wrong Prepared hash and a mismatching Cancel target. Assert zero socket writes, P0 and gate closed in each case. | M2 pm-venue |
| `recover_wrong_claim_does_not_void_live_order` | Seed Prepared C with request B accepted, resting or filled. Lose the reply and crash. Return NotFound for C and expose B via reconciliation. Assert no Void, P0, market paused, reservation kept and no unauthorised cancel. | M2 / fakevenue |
| `paper_prepared_has_no_claim` | Decode a paper Prepared: order_hash empty, sig_sha256 absent. Recover and assert zero venue lookups. | Paper journal recovery |
| `release_wrong_writer_refused` | A foreign Committed covers the queued seq. Return WrongWriter and leave the request queued. | P10/R5 |
| `prepared_commit_io_failure` | Inject each failure at B. | FP17h/R5 |
| `reply_commit_io_failure` | Inject each failure at C. | FP18h/R5 |
| `cancel_commit_io_failure` | Inject each failure at normal cancel commit. | FP19h/R5 |
| `input_flush_io_failure` | Fail the 1 s flush, poison and stop. | FP20/R5 |
| `side_file_io_failure` | A side-file write or sync error also stops the engine. | FP21/R5 |
| `writer_lock_refuses_second_open` | With a torn tail and the first writer holding LOCK, the second open returns Locked before reading. Compare snapshots of segment bytes, length, mtime and directory listing before and after. All unchanged. No backup/ or cut. Repeat with a clean segment and a recorded bound; open succeeds after the first Writer drops. | P9a1/S4 (Locked and release), P9a2/S4 (torn tail and recorded-bound reopen) |
| `segment_start_carries_release_and_config` | Open takes release_sha and config_sha and writes them in SegmentStart. The reader asserts both. | M1c |
| `open_fresh_refuses_nonempty_dir` | After LOCK and before cleanup, list the directory once. Only LOCK and seg-00000000000000000001.pmj.tmp may exist. Any other entry returns Refused{FreshNotEmpty} untouched. Test a final segment, backup/ and junk.txt with the orphan tmp present. Compare names, bytes and mtimes before and after. Open creates LOCK. The orphan tmp stays in place on refusal. Fresh keeps this refusal in P9a2. UnknownEntry covers entries examined under LOCK in the Known directory scan and the LOCK type check (symlink, directory or other non-regular LOCK), which also applies to Fresh. | P9a1 |
| `failed_io_poisons_writer` | Fail write on a read-only handle. On a /dev/null handle write succeeds and fdatasync fails with EINVAL. Neither yields Committed or advances synced. Poisoned is sticky for append, commit and synced_point. | P9a1 |
| `kind_table_boundaries` | 0 UnknownKind, 1 ok, 2 ok, 3 WrongKind, 8 WrongKind, 17 ok, 18 UnknownKind, 255 UnknownKind, 256 ok, 259 ok, 260 UnknownKind, 511 UnknownKind, 512 ok, 515 ok, 516 UnknownKind, 767 UnknownKind, 768 ok, 769 UnknownKind, 1023 UnknownKind, 1024 WrongKind, 1025 UnknownKind, 65535 UnknownKind. A Fact, Input or Run round yields a Committed proof. A Diagnostic-only round yields none. A failed append consumes no seq. | P9a1 |
| `seq_exhausted_at_u64_max` | Append with seq u64::MAX succeeds. The next append returns SeqExhausted and consumes nothing. | P9a1 |
| `append_failure_consumes_no_seq` | P9a1 covers PayloadTooBig (payload over MAX_PAYLOAD), RoundFull, UnknownKind and WrongKind. An exact fit at MAX_ROUND_BYTES passes. With MAX_ROUND_BYTES - 43 bytes buffered, a 44-byte empty-payload frame goes one byte over and fails with RoundFull. Slice B covers MalformedRequest separately. The next successful append takes the expected seq. Commit and reopen without SeqGap. | P9a1/S5 (append and commit), P9a2/S5 (reopen) |
| `operator_ack_rejects_blank_note` | OperatorAck::new returns EmptyOperatorNote for empty and whitespace-only notes. Otherwise any char::is_control character (NUL, ESC, DEL, C1, CR, LF or tab) or a note longer than 512 bytes returns BadOperatorNote. Test `"x\0"`, `"x\u{1b}"`, `"x\u{7f}"` and `"x\u{85}"`. A 512-byte printable note passes. A 513-byte note fails. | P9a2/F10 |
| `open_cut_backup_matches_original` | Exercise Torn through open_acknowledged and Zero at the internal cut step with a known-bound verdict. Final backup bytes equal the whole original segment. Cut reports its SHA-256 and final name. | P9b1/d8b |
| `open_cut_backup_failure_preserves_segment` | Inject failure at backup write, tmp fsync, hard_link, tmp removal, backup/ fsync, journal-directory fsync and note publish. Inject a verification mismatch. Each pre-truncate failure leaves the segment byte-for-byte unchanged, with no Committed. Only a failure after set_len (segment fdatasync or post-truncate journal-directory fsync) may reopen as Clean. Then unacked_cuts still lists the cut. | P9c/d8b |
| `open_cut_backup_verified_before_truncate` | Pre-place a final backup with the correct length but different bytes. Verify refusal with the segment untouched. | P9b1/A3 |
| `open_cut_backup_corrupted_after_link_refused` | Use a P9c hook to corrupt a newly published backup between hard_link and the re-read. Verify BackupExists before truncate. No probabilistic test in CI; mutant b05 (re-read removed) is a known survivor until this row lands. | P9c |
| `open_cut_backup_alias_refused` | hard_link returns AlreadyExists on a final or .note that is a hard link or symlink to the live segment (not a regular file with nlink 1). Verify BackupExists, and the segment bytes are unchanged. | P9b1/F1 |
| `open_cut_backup_mismatch_refused` | hard_link returns AlreadyExists. Re-read the final. Different bytes return BackupExists. The final and segment stay unchanged. | P9b2 |
| `open_note_mismatch_names_sidecar` | Crash after a durable `<final>.note` and before set_len. Reopen with open_acknowledged and a different note: BackupExists whose path is `<final>.note`, segment byte-for-byte unchanged, nothing replaced. Retry with the exact stored text completes the cut. | P9b1/F1 |
| `open_noncanonical_backup_name_refused` | Place `...cut-05.1`, `...cut-5.01`, `...cut-5.0` and a generation above u64::MAX. Each returns UnknownEntry untouched and is never listed or compared as a generation. | P9b2/F1 |
| `open_cut_replaces_stale_publish_tmp` | Pre-place junk in the backup and note publish tmps. Acknowledged open completes the cut, preserves the original segment bytes in the backup and removes both tmps. | P9b1 |
| `open_cut_backup_reused_on_retry` | Crash after hard_link and before truncate. On retry hard_link returns AlreadyExists. Verify length and SHA-256, reuse the backup and complete the cut. | P9b2 |
| `open_second_cut_distinct_backup_name` | Cut the same segment at a later offset. Both final names have generation suffix 1 at their respective offsets. Both original images survive. | P9b2/F1 |
| `open_ack_partial_file_still_unacked` | Place an empty, a truncated (no trailing newline), a wrong-SHA and an unreadable `<final>.ack`. Each reopen still lists the cut in unacked_cuts. | P9b2/A4 |
| `open_invalid_ack_quarantined_then_acked` | Plant an invalid `<final>.ack` (corrupt bytes). open_acknowledged still lists the cut as unacked. The ack action quarantines the file as `<final>.ack.bad-1` with its bytes preserved, then publishes a valid ack. The next open lists no unacked cut and does not report `.ack.bad-1` as a final. | P9b2/F4 |
| `open_cut_backup_link_eexist_verified` | Pre-place the final with the same bytes: open reuses it after verifying length and SHA-256 and completes the cut. Pre-place it with equal length but different bytes: BackupExists, segment byte-for-byte unchanged, existing final unchanged. | P9b1/F1 |
| `publish_dir_fsync_after_link_and_unlink` | Trace tmp sync_data before hard_link, directory fsync, tmp removal, directory fsync for a segment create, a backup, a note and an ack. A copy instead of hard_link must fail the trace. In open, trace directory fsync after orphan tmp removal and for every directory changed by cleanup. A failure of either fsync before set_len leaves the segment byte-for-byte unchanged; an existing writer is poisoned with no proof. During open_live return Io. | P9c trace (P9a1 implements segment create, P9b1 implements backup/note, P9b2 implements ack) |
| `open_reopen_fsync_trace` | Trace the Known reopen: after segment-tmp cleanup the journal directory is fsynced before classify; on a clean tail the segment is fdatasynced and the journal directory fsynced before the writer or its synced_point is returned. Skipping either fsync must fail the trace. P9a2 pins the behaviour but not the syscalls (no fault hooks before P9c). | P9c |
| `open_discards_orphan_backup_tmp` | Leave `<final>.tmp`, `<final>.note.tmp` and `<final>.ack.tmp` from a crash before hard_link. Reopen removes all three under LOCK and fsyncs backup/; the segment and any complete finals are unchanged. | P9b2/F1 |
| `open_same_offset_cut_after_ack_new_generation` | Cut at t, ack it, recreate the same bytes and damage at t, cut again. The second cut publishes generation 2 and is listed in unacked_cuts despite the generation-1 ack. | P9b2/F4 |
| `open_cut_fsyncs_after_truncate` | Trace set_len, fdatasync file, then fsync journal directory before Cut. | P9c/F2 |
| `open_backup_dir_entry_synced` | Trace mkdir backup/, then journal-directory fsync before backup file fsync. Crash after mkdir and before that directory fsync. The retry sees backup/ and still fsyncs the journal directory before writing the backup and before set_len. Also trace a retry with an existing backup/ and a matching final. On reuse the journal-directory fsync precedes set_len. | P9c/F3 |
| `open_cut_raises_p1_and_holds_placements` | Cut and unacked_cuts identify the backup. The caller harness raises P1 with the operator note and holds placements. | P9b2/d8b |
| `restart_after_truncate_still_raises_p1` | Crash after truncate and before the alarm. A new pm-ctl process reopens with open_acknowledged. Its OpenReport.unacked_cuts lists the cut. The .note survives and the caller raises P1 with its text. | P9b2/R14 |
| `open_unacked_cut_reported_every_open` | Reopen twice. With .note, an invalid .ack, .ack.bad-1 and a .tmp companion present before each open, assert exactly `[final]` every time. After operator ack, verify the note in .ack and reopen with an empty list. | P9b2/F4 |
| `known_without_segment_refuses_durable_damage` | Remove the final segment. Known returns Refused{segment: 0, offset: 0, reason: DurableDamage}. An orphan tmp is preserved. KnownOnDisk uses the same refusal (see `known_on_disk_refuses_crc_and_missing_segment`). | P9a2 |
| `known_on_disk_second_process_reopens_and_appends` | In `tests/process.rs`, the parent commits “parent” at seq 2 and drops the Writer. The child reopens with KnownOnDisk, checks last_seq and synced_point, commits “child” at seq 3 and exits 42. The parent checks the exit code, reopens at last_seq 3, decodes both payloads in order and appends at seq 4. | slice A |
| `known_on_disk_refuses_crc_and_missing_segment` | After a valid genesis, a complete final frame with a bad CRC gives DurableDamage and preserve the segment bytes without a cut or backup. If an orphan segment tmp exists, open removes it and fsyncs the directory before examining the tail. With no final segment, open returns Refused{segment: 0, offset: 0, reason: DurableDamage} before tmp cleanup. Either path may create LOCK. | torn-tail follow-up |
| `known_on_disk_drops_partial_frame` | A short header or payload at EOF is dropped with a warning. Open removes the orphan segment tmp, the whole-segment backup and reported hold identify the suffix, the synced prefix survives byte-for-byte, and append resumes at the next sequence. | torn-tail follow-up |
| `known_on_disk_refuses_short_or_zero_region_before_valid_frame` | A later CRC-valid frame after a short region or a zero run prevents truncation. Open removes the orphan segment tmp and preserves the segment bytes on refusal. | torn-tail follow-up |
| `zero_tail_at_eof_recovers`, `disk_suffix_pins` | Back up and hold aligned zero suffixes. Pin single bytes, mixed zeros, oversized tails, invalid magic, oversized payload lengths and SeqGap. | r2 |
| `zero_then_valid_refuses`, `zero_in_middle_refuses` | Preserve later valid frames and complete frames with zeroed payload bytes. | r2 |
| `c07_synced_length_flip` | Preserve the damaged acknowledged frame in the whole-segment backup and hold placements at seq 2. | r2 |
| `c11_page_boundary_tears` | Force short writes across every 4 KiB boundary inside a 200 KiB frame and at header and EOF edges. Verify backup, hold and clean kept walk. | r2 |
| `placement_hold_survives_until_release` | Reopen reports the hold until a durable release. A repeated tear at the same offset establishes a fresh hold. | r2 |
| `crash_between_auto_cut_steps`, `placement_hold_survives_sigkill_after_truncate` | Kill after backup, note and truncate. Check durable evidence before retry, recovery warning and hold after another reopen. | r2 |
| `torn_kill` integration binary | Serialized SIGKILL and process reopen at 640 B, 200 KB and 3 MB per commit. Count drops and check every sequence, maximum observed ACK, decode end and synced offset. Five rounds per size run by default. The ignored full matrix runs 500/300/300 rounds. | torn-tail follow-up |
| `known_on_disk_lock_held_by_live_process_refused` | In `tests/process.rs`, the parent holds LOCK while the child opens the same directory with KnownOnDisk. The child checks for Locked and exits 42. The parent checks the exit code and verifies the directory snapshot is unchanged. | slice A |
| `known_cleans_segment_temporaries_before_tail_refusal` | With a valid genesis and a torn tail, Known removes both segment temporaries and fsyncs the directory before classify returns a tail verdict. Open returns TailNeedsRecovery. backup/evidence.tmp stays unchanged. | P9a2 |
| `open_p9a_refuses_tail_untouched` | Torn and Zero return TailNeedsRecovery with matching kind, segment, at and len. Bytes stay unchanged. No backup/ exists. | P9a2/F5 |
| `open_lone_nongenesis_segment_refused` | Vary filename first_seq, first record kind, SegmentStart.first_seq, frame seq and previous hash. Known returns NonGenesisSegment before tmp cleanup and touches nothing. | P9a2/F8 |
| `open_refuses_symlinked_lock` | Fresh and Known refuse a directory or symlink at LOCK with UnknownEntry("LOCK"), preserving the directory and dangling target. The P9b open_acknowledged path shares the same LOCK check. | P9a2/F7 |
| `known_offset_boundary_refuses_past_end` | In-crate: Known at end is OK; end+1, u64::MAX and segment 1 return Refused{segment 0, offset end, DurableDamage} with the segment bytes unchanged (Antirez F6, kills s01/s03). | P9b1 |
| `known_refused_passthrough_seqgap_tailtoolong` | Valid genesis plus a seq-99 frame returns Refused{SeqGap} with classify's segment and offset; a tail over MAX_ROUND_BYTES returns Refused{TailTooLong} (Antirez F3, kills s09, s09b stays equivalent). | P9b1 |
| `open_genesis_payload_run_id_mismatch` | Header run_id 7 with payload run_id=8 returns NonGenesisSegment untouched (Antirez F4, kills s10). | P9b1 |
| `open_unknown_entry_refused` | Known returns UnknownEntry for an unknown directory entry with its name. Directory contents stay unchanged. | P9a2/F8 |
| `open_segment_tmp_link_window` | Crash after link with both names present. Open keeps the complete final, removes the tmp and fsyncs the directory. | P9a2/F6 |
| `open_discards_orphan_segment_tmp` | Fresh only. After a crash before hard_link, Fresh removes the orphan tmp under LOCK and fsyncs the directory before creating genesis. Known preserves the tmp without a final segment (`known_without_segment_refuses_durable_damage`) and removes it with a valid final (`open_segment_tmp_link_window`). | P9a1/F6 |
| `synced_point_only_after_sync` | Initial point is the end of SegmentStart after directory fsync. A diagnostic-only round leaves it unchanged. A fact commit advances it. After poison it returns Poisoned. | P9a1/F7 |
| `poison_issues_no_further_io` | Inject Io on write or fdatasync. A hook whose write returns n < len also poisons. Every later append, commit and synced_point returns Poisoned. Hook counts show no further write or fdatasync, including on Drop with an unsynced buffer. | P9c |
| `synced_point_after_reopen_is_clean_end` | Reopen a clean segment with Known(r). synced_point equals Clean.end only after open's fdatasync and directory fsync; a following diagnostic-only round leaves it unchanged. | P9a2/F7 |
| `recorded_sync_literal` | Compile-fail: a RecordedSync literal fails on private fields (E0451). Calling RecordedSync::new fails because no constructor exists, public or private (E0599). Pair each snippet with a passing doctest using the same imports. | P9a1/F7 |
| `recorded_sync_default` | Compile-fail: call RecordedSync::default() (E0599). Pair with a passing doctest using the same imports. | P9a1/F7 |
| `recorded_sync_bound_to_directory` | RecordedSync binds the segment index, the SHA-256 of the genesis SegmentStart frame and the SHA-256 of the last frame ending at L. open_live compares them under LOCK. A mismatch returns a dedicated refusal, not Io(Unsupported), and touches nothing. Test a copy held across poison, a copy held across drop and reopen, and a copy from a foreign directory. Also copy one directory and append different records to the two copies. Under LOCK the other copy refuses the token with the dedicated refusal and touches nothing. The same-journal copy is accepted. No generation counter is needed while L stays in-process. Rejected: removing Copy, because a caller can keep an old point anyway. | M1c |
| `live_bound_default` | Compile-fail: call LiveBound::default() (E0599). Pair with a passing doctest using the same imports. | P9a1/F10 |
| `durable_bound_default` | Compile-fail: call pm_codec::DurableBound::default() from a pm-journal doctest (E0599). Pair with a passing doctest using the same imports. | P9a1/F10 |
| `operator_ack_literal`, `operator_ack_private_note`, `operator_ack_no_from` | Compile-fail: construct an OperatorAck literal (E0639), read its private note (E0616), or convert a string via Into (E0277). Pair each with a passing doctest using the same imports. | P9a2/F10 |
| `operator_ack_default` | Compile-fail: call OperatorAck::default() (E0599). Pair with a passing doctest using the same imports. | P9a2/F10 |
| `operator_ack_from_str` | Compile-fail: parse a string as OperatorAck (E0277). Pair with a passing doctest using the same imports. | P9a2/F10 |
| `operator_ack_clone` | Compile-fail: clone an owned OperatorAck (E0599). Pair with a passing doctest using the same imports. | P9a2/F10 |
| `live_open_rejects_unknown` | Two compile_fail snippets. LiveBound::UnknownOperatorAcked does not exist (E0599). open_live rejects a pm_codec::DurableBound argument (E0308). Pair each with a passing doctest using the same imports. | P9a1/F10 |
| `live_open_rejects_fabricated_known` | Compile-fail: pass LiveBound::Known(SyncPoint{..}) (E0308). Pair with a passing doctest using the same imports. | P9a1/F10 |
| `open_refuses_multi_segment_until_chain` | From P9a2 through P9c, two segments with a torn last segment return MultiSegment before tmp cleanup and touch nothing. Assert both files are byte-for-byte unchanged and no backup/ is created. P9d replaces this refusal with the F13 chain and manifest check. | P9a2/F13 |
| `append_prepared_reserved_meta_key_rejected` | Reserved keys cannot be supplied as UnsignedField. Duplicate allowed fields return MalformedRequest. | r5 (later) |
| `append_cancel_target_too_long_rejected` | Use multi-byte OrderIds: accept 128 UTF-8 bytes and reject 129 with MalformedRequest. Assert OrderHash renders as lowercase 0x hex. | r5 (later) |
| `append_prepared_malformed_request_rejected` | Malformed request bytes return MalformedRequest without buffering a Prepared record or issuing Pending. | r5 (later) |
| `seq_continues_across_reopen` | First append after reopen takes the successor of the last good seq. | R6/R8 |
| `rotation_crash_matrix` | Crash after old sync, SHA, temp sync and rename. Recover authoritative chain, admit only contiguous orphan candidates. | FP22–FP25/R7 |
| `checkpoint_fallback` | Tear checkpoint or alter state with valid CRC. Warn, use predecessor and reach baseline digest. | FP26/FP27/R6 |
| `reply_group_prefix_crash` | Keep HttpExchange without OrderUpdate. Recover ownership from orderID under (a0) and apply the reply once. | M1c/R6 |
| `recovery_is_idempotent` | Crash during recovery and repeat. Recovery facts leave the same state. | FP28/R6 |
| `repair_backup_first` | Crash after backup publication and before truncation. The retry re-reads the published backup and verifies its length and SHA-256 against the segment, reuses it and completes the cut. A mismatch refuses. A backup failure leaves the original intact. | FP29/R7 |
| `redaction_canary_all_exits` | Search every §8 output for fake credentials after valid and malformed authenticated replies and WS subscription. | F76/R15 |
| `reparse` | Change the lookup parser. Recover the same Void from saved evidence. | F69/R6 |
| `decision_replay_clock_shift` | Recover at every transition with a shifted clock. Removing a Decision changes the digest. | FP38/R6 |
| `settlement_delay_replay` | Recover the Provisional alarm interval across MINED and RETRYING. | F78/R6 |

Exercise the durable lower bound at both sides of a segment boundary.
Keep L in a later segment than Clean.end in one shortened-file case.
Use an intact final frame with a skipped seq and one with a repeated seq.
Neither case needs a later valid frame to prove damage.

Test zero runs of exactly MAX_ROUND_BYTES and one byte more, starting at L.
Repeat the short zero run with unknown L. Only the bounded case with
known L classifies as ZeroTail. Before M1c a recorded-bound open returns TailNeedsRecovery for it. Fill one encoded round exactly. Check that the
next append returns RoundFull and succeeds after commit.

For Torn via open_acknowledged and Zero at the internal cut step with a known-bound verdict, compare the backup bytes with the whole original segment.
A pre-existing final backup with a different SHA-256 must return BackupExists with the segment untruncated and the existing backup unchanged.
Inject a backup write, file fsync or directory fsync failure before the cut.
Each failure must preserve the original segment. On success check the P1
alarm and hold new placements until startup venue reconciliation completes.

Exercise the create ordering on the initial segment, rotation and fallback
file. Fail parent directory fsync after file fdatasync succeeds.
For fallback cancel, also fail the per-request fdatasync and count sends.

Queue two different requests. Try the foreign proof before the local release.
Commit just the first request locally. Consume its permit
and compare the bytes with the first queued request. A foreign proof with
the same range must leave both entries available to their own writer.

A flip in the high byte of an initially valid len always exceeds the cap.
Assert LenTooBig at decode and test BadCrc independently at the checksum
layer for that byte. For other bytes supply enough trailing bytes for the
changed length, since a short buffer must yield Short before CRC comparison.

For FP17h–FP19h run EIO, ENOSPC and short write at each named commit.
Assert no Committed, poisoned writer on next use, stub venue count zero,
stop procedure entered, risk-reducing cancels in the fallback file and
nonzero exit. These harness counts start at the injected round. M2 tests
the real OMS and venue, where point C follows an actual request.

## 12. Golden samples rule

The integration engine adds a balance payload to kind 13 (Reconcile)
for format-4/5 accounts. It is `engine_json={"balance":{...},"decision":{...}}`.
The `balance.event` tag is `Bind`, `Round`, `Tick` or `Resume`; the binding's
`version` is 1 for CTF. Existing execution payloads (`body`, `sha256`, optional `receipt`)
retain their original untagged meaning and cannot be combined with a balance
payload. Both representations reject unknown top-level fields.

Bind commits provider origin IDs and a digest of endpoint/transport policy,
without URLs. Round commits explicit observation time, duration, bounded selected
RPC values and original response length/SHA-256, plus the comparison and resulting
funds state. No raw provider message, unknown JSON field or URL credential is
persisted. A failed attempt has a fixed fault class and cannot count as a healthy
read. Replay recomputes the entire derived decision from earlier receipts and the
recorded time; neither RPC nor the current clock participates. A Round whose frame
never reached the durable bound has no effect. Tick makes expiry/pause durable;
Resume additionally records a bounded operator approval reference. Receipt block
anchors are rebuilt from the existing raw execution evidence, so old execution
decisions retain their bytes and semantics. The fixture `fixtures/balances_v1.json`
pins Bind and two successful Round records and their expected decisions.

Kind 13 also accepts a separate version-1 authorization payload for format 4:
`engine_json={"authorization":{...},"decision":{...}}`. It cannot be combined
with execution or balance fields. Its events are `Bind`, `Begin`, `Round` and
`Tick`, and all structures deny unknown fields. Bind commits a distinct policy
digest and the existing balance-provider binding. Begin commits the exact
zero-amount challenge context and advances its generation while clearing all
previous permission results. Round must match that pending context, contains
only a challenge receipt (digest, signature length/SHA-256) and bounded selected
RPC response proofs, and consumes the pending generation. Tick records expiry
or clock rollback. Replay recomputes and compares the entire decision, using no
key, network or current clock. Full challenge signatures are intentionally
unavailable for offline cryptographic recovery.

The fixture `fixtures/authorizations_v1.json` pins all four events, independent
expected finite-allowance budgets and expiry. Its provider IDs/config/response
hashes are explicitly synthetic, while its EOA challenge comes from the pinned
Python client. Process tests kill after Begin, after read and after Round commit;
only a completed committed Round can supply a result. The new authorization
payload leaves existing account and balance versions unchanged.

Engine format 5 adds explicit session signing to the authenticated/redacted
format-4 path. Its Opening identity must include `wallet_signer:"session_key"`
and signature_type 3; the maker is the deposit wallet and signer is the session
EOA. Formats 1–4 require the default owner role. Owner role is omitted on
serialization, preserving old golden bytes. Format 5 requires a CLOB binding;
old binaries reject it and no in-place migration is provided. Kind 3 remains
the same public PreparedReceipt, never the inner or outer signature. Before
Pending, the journal structural check permits type-3 length 317 or 480; exact
signature and committed role are checked again at the typed send edge.

For session accounts, authorization Bind has version 2 and a distinct policy
digest. Begin/Round context includes `wallet_signer:"session_key"`; a challenge
receipt has signature_len 480. An owner policy/context or 317-byte receipt
cannot authorize a session account. Owner v1 payloads and the balance schema
remain unchanged. `fixtures/authorizations_session_v2.json` pins format-5
Opening, balance events and four authorization events/decisions. Its public
key-01 signature uses unmodified polymarket-client 0.20.1; provider proofs are
explicitly synthetic. `scripts/generate_session_fixture.py` reproduces it.

Kind 13 additionally accepts `engine_json={"clock":{...},"decision":{...}}`
for formats 4–5. The immutable time binding has version 1, committed CLOB origin,
provider ID and fixed-policy SHA-256. It cannot be combined with another kind-13
payload. Events are Bind, Begin, Round and Check; all structures deny unknown
fields. Begin increments generation and invalidates any old result before I/O.
Round consumes that generation, recording public selected seconds, local wall
send/receive nanoseconds, monotonic elapsed duration and bounded HTTP status,
length/SHA-256/fault. No raw error body or authentication material is stored.
Check records an explicit wall timestamp and elapsed duration for that sample;
clock jumps, expiry and generation mismatches cannot silently retain authority.

The decision contains last observation, pending state, generation, fault, bounds
and offset interval. Nanoseconds use u64; bounded offsets use i64 (the untagged
record deserializer must support their representation). Replay validates the
decision solely from these recorded facts. It does not read current time, fetch
HTTP, or recreate an Instant/send lease. `Checked` in offline info means a
recorded check, not authority to send now. Every new clock-bound placement must
obtain a fresh process-local lease. Seven independent golden decisions are in
`fixtures/clock_v1.json`, reproduced by `scripts/generate_clock_fixture.py`.
Old clock-free journals keep their bytes and behavior; old readers refuse a
clock payload, rather than ignoring a newly bound prerequisite.

Kind 13 also accepts `engine_json={"market":{...},"decision":{...}}` for
formats 4–5 with a clock binding. Version-1 metadata bindings commit source origin,
market ID, selected outcome, account instrument and fixed policy hash. Bind,
Begin, Round and Check events deny unknown fields. Begin increments generation
and binds the current clock generation before I/O, invalidating earlier success.
Round requires that generation, bounded HTTP evidence and a recorded clock point.
The decision contains normalized metadata, immutable condition/window/opposite-ID
anchor, a closure latch, parse-failure counter and a typed hold reason. Check can
include an order and an allowed/reason result bound to the complete input hash.
Reservation requires the same clock generation/point, input hash and pure policy.

Every HTTP response has an application-owned `evidence/<sha256>.bin` object,
including malformed and non-200 replies. Transport/bound failures with no body
do not. Write a create-new generation-specific temporary, sync its file, rename,
then sync the evidence directory before committing Round. Also sync the account
directory, including on reuse after an interrupted attempt; existing objects
must have matching regular-file type, length and hash and are synced before
reuse. Replay checks each referenced object and recomputes its parse projection
before applying the record. Missing/corrupt objects fail closed. The journal's
generic inventory only recognizes a real evidence directory; the application
owns its contents and validation. Orphans carry no send authority.

`fixtures/market_v1.json` contains 13 independent event/decision pairs and raw
objects, plus its historical clock prerequisites. The offline generator is
`scripts/generate_market_fixture.py`. Old unbound accounts retain their format;
old readers refuse new market records or the evidence directory. All metadata
clock facts are historical; replay never constructs an Instant or send permit.

ExchangeV3 identities retain account format 4/5 but require `protocol_version=3`
and the exact ExchangeV3 address. Old readers reject that identity. CTF identities
remain version 2 and serialize unchanged. Version here means the exchange's
signing domain, not Gamma's protocol version.

PositionManager balance bindings use version 2 with
`"positions":"position_manager"`; Round evidence carries the same explicit
ledger. The account, binding and evidence must agree. Missing ledger fields mean
CTF; CTF serializes without them and keeps balance binding version 1. Consequently
erasing the ledger from a version-2 binding fails validation. Authorization
binding versions still select owner/session policy (1/2), and their nested balance
binding and policy digest commit the position ledger and selected contracts.
V3 receipt execution IDs use `exchange-v3:137:0x<transaction>`; legacy CTF IDs
retain `ctf-v2:137:0x<transaction>`. Neither prefix can supply another account's
settlement. Market decisions retain `CollateralBudgetUnsupported` for V3
FAK/FOK BUY without an explicit budget. See [the V3 design](docs/EXCHANGE_V3.md) for admission limits and
[independent evidence](docs/evidence/v3/README.md) for compatibility checks.

Budget schema 1 adds `buy_budget: {version: 1, cash: decimal-string, tick:
decimal-string}` to an Input, mutually exclusive with nonempty `size`. Unknown
budget versions are invalid. Cash excludes the existing fee cap. Only authenticated
ExchangeV3 BUY FAK/FOK accounts can prepare it. Old Input readers reject the new
field; old share inputs serialize identically. Account formats 4/5 are unchanged.
The derived Intent contains both cash and the SDK-rounded signed minimum shares.
Budget execution decisions add `counters.gross_cash` in microcollateral, incremented
once per execution identity, never inferred from `matched` shares. The field is
absent for legacy orders, preserving old decision bytes. Replay recomputes it
from committed execution evidence; altering or omitting it fails comparison.
Budget `matched`/`gross`/`net` remain microshares and may exceed the signed minimum.
See [budget design and verification](docs/BUY_BUDGET.md).

Engine account format 6 adds authenticated portfolios. Opening (kind 515) includes
`portfolio: [{"token": decimal-string, "tick": decimal-string}, ...]` with 1–256
unique parsed instrument IDs. The first entry must equal Opening's primary token
and tick. The list is immutable and there is one opening cash balance, identity,
CLOB binding and execution account for the entire portfolio. Format 6 accepts
the existing owner/session signer policies, uses PrivatePrepared and the redacted
authenticated response format, and never persists order signatures or API keys.
Formats 1–5 omit `portfolio`; adding it to those versions is invalid.

Format-6 kind-13 balance, authorization, market and optional book-feed payloads
include `instrument: [u8; 32]` alongside their event and decision. This is the
unsigned 256-bit instrument's big-endian byte representation. Replay requires a
registered scope and recomputes the decision against that instrument's evidence.
Balance cuts and debts aggregate cash across all instruments while selecting
shares only for the scoped instrument. Clock and runtime records remain account
wide. Raw market bodies retain content addressing; replay verifies each Round
against its scoped binding even when two outcomes share the same body.

Format-6 authorization decisions also retain `shared`, the last successful
completion's context, observation time and reading. A token's Begin or failed
challenge clears its current permission but preserves this shared allowance and
operator-approval restriction. Every instrument's budget applies all retained
restrictions; successful evidence alone replaces them. Old formats omit the
field. Replay recomputes it and rejects erased or modified retained evidence.
All bound balance trackers also constrain the shared cash budget, so choosing
another token cannot bypass a lower balance or a held reconciliation.

Formats 1–5 omit the scope and preserve their previous serialization. Replay
rejects a missing format-6 scope or a scope attached to an older account. Older
executables refuse format 6 rather than reconstructing a partial account. PMJ1
framing and kind/schema numbers are unchanged; the account Opening version gates
this payload contract. See [portfolio design](docs/MULTI_INSTRUMENT_ACCOUNT.md),
[bounded and tampered replay tests](crates/pm-engine/src/portfolio_tests.rs) and
[signed process/compatibility evidence](docs/evidence/multi-instrument/README.md).

R8 binds the writer, reader and operator's tool to the same bytes. A PR
changing the format bumps the format/schema version as applicable and
updates the check tool and golden samples in that same PR. Review both
bytes and expected verdicts so a changed recovery decision is visible.

### Recorded authenticated strategy decisions

With `auto-strategy`, a format-6 account may enroll an exact paired market set.
Kind 13 then accepts a distinct `automation_version: 1` payload with `event`,
`decisions`, `before` and `after`. It cannot be combined with execution, balance,
authorization, clock, book or market payload fields. Recovery applies its source
input and concrete ordered operations, verifies both digests, and never runs
policy or constructs a client. Explicit `auto-resimulate` additionally verifies
policy output against the same prior account data. Readers without this feature
reject the payload; PMJ1 framing and previous account records are unchanged.

WVM Shadow and WVM pilot also support kind 13 with `wvm_plan_version: 2`,
`event`, and `decisions`. The owner folds the source event and reserves each
unsigned candidate in lane order. On recovery the reader runs the V2 policy
against that exact predecessor and compares all decisions before publishing
the new account. The optional delayed kind-13 `wvm_audit_sequence` record
carries V1-format before/after SHA-256 hashes for that specific strategy
sequence. The owner has at most four pending audits. Recovery verifies each
arriving pair against its own immutable transition. A process crash can leave
the final compact plans without a trailing audit. Resimulation still verifies
their decisions. A proposal may share a journal commit with its subsequent
Prepared. Transport can consume the permit only after the money round is
durable. Older binaries reject journals containing V2 plans.

A recorded Place creates an unsigned common-account hold. It is not a Prepared,
exchange hash or send permit. The later existing private Prepared must match its
input exactly, belong to an active dispatchable strategy order, and upgrade that
same hold. Waiting-taker reservations cannot be upgraded or receive exchange
execution facts. Local cancellation can release an unsigned hold; sent orders
retain the existing evidence-based release rules. These records contain no
signatures, keys, credentials or send authority. See `docs/STRATEGY_DISPATCH.md`.

Continuous automation adds an event input `kind: "stream"` with a `source`
variant `start`, `links`, `reference` or `market`. Start binds the paused runtime
session, reference-provider fingerprint, symbols and both outcome books. Links
record connection generations/fences. Reference delivery records sanitized
validated facts, local sequence, receipt time and queue age; market delivery
records the existing bounded public `StreamEvent` and queue age. Full tracker
state contributes to the automation digests. Accounts without stream enrollment
omit this optional state and retain previous record digests. Readers predating
these source variants refuse the new records without rewriting them. Runtime
control commits precede the corresponding automation restart/pause/resume; either
pause gate blocks placement after a crash between the two commits. No source
record carries a send permit or authenticates a replayed connection.


Authenticated rollover adds `input.kind: "cycle"`, with a `start` policy or
`reply` containing the original bounded `LifecycleReply`, receipt milliseconds
and monotonic queue age. Discovery is restricted to current/next policy windows.
The optional cycle state is omitted for old accounts, preserving their digests.
New instrument registrations are derived within the same automation transaction;
format-6 opening remains immutable and its original instruments remain registered.
A rejected discovery records its fault without admitting either outcome; identity
conflicts latch the cycle hold. Public resolution never credits this account.

A stream `books` event must equal the cycle's eligible binding set at that exact
recorded time. Matching trackers retain identity/generation; removed projections
are cleared and added trackers require snapshots. Restart fences cycle session
readiness as well as stream state. Older readers refuse these new variants.
`auto-cycle-init` validates all pure records before writing opening, enrollment,
cycle policy and initial discoveries under one durable commit. No partial
bootstrap publishes a send capability. Replayed metadata is data only; a running
service still obtains a fresh exchange clock lease and new discoveries.

Only cycle-enrolled strategies use the actual market end plus 60 seconds as GTD
wire expiry. Strategy quote deadlines retain their cancellation meaning. The
shared market window check restricts new maker sends by 125 seconds, and the venue
repeats the same intent/metadata check at actual writes. Legacy recorded-input
experiments retain their prior terms and exact replay behavior.
