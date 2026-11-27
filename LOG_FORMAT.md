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
classify protects L.segment and later segments only. It cannot detect an earlier segment shortened exactly at a record boundary because it checks only L.segment's length against L.offset. The P9 chain check covers that gap.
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

Before either automatic cut, Writer::open backs up the cut bytes (ours).
If open creates backup/, fsync its parent directory first. Then copy the
cut bytes, fsync the backup file and fsync backup/ before truncating.
Refuse to open if backup fails. Rejected: truncating first would destroy the evidence.
Report each truncation as a P1 alarm. After any cut, live startup must
finish venue reconciliation (plan §§2.4 and 3.3 lookups) before any new placement.
Hold new placements while the venue has orders or fills whose ownership
the shortened journal cannot prove (ours). The operator must clear them.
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

## 4. Commit and the fsync-before-send token

The main loop alone assigns seq, writes and syncs (F32). Gather a round
in memory, issue one write for a nonempty round, then one fdatasync if it
contains facts. A short write is a failure, including a short group write.
Cap each encoded round at MAX_ROUND_BYTES = 4 MiB (ours). If the next
frame would exceed the cap, append returns RoundFull without buffering it.
The caller commits first. Rejected: unbounded rounds give zero tails no limit.
Only a successful write and fdatasync yield `Committed { writer, first_seq, last_seq }`.
Its inclusive range covers newly synced records. Its fields are private
and it has no public constructor, so only the writer can attest durability.

Writer::open creates each new file, writes SegmentStart, fdatasyncs the
file, then fsyncs its parent directory (ours). Complete all four steps
before the first Committed or SendPermit. This applies to every new M1c
segment and the fallback cancel file. A directory fsync failure poisons
the writer. Rejected: fdatasync alone cannot persist a new directory entry.

Hold the S4 lock on `dir/LOCK` for the writer's life. In P9a-c, refuse more
than one segment with `MultiSegment` (test `open_refuses_multi_segment_until_chain`).
P9d checks the manifest and the `prev_segment_sha256` chain before classify (F13).
Only `OpenBound::Unknown(OperatorAck)` admits Unknown (F10). A live restart passes
`OpenBound::Known(L)` from the last recorded L or `OpenBound::Fresh` for a new empty
directory. `Writer::open` never supplies an ack or substitutes Unknown for a missing L.
Before any automatic cut, copy the whole segment to `backup/<segment-file-name>` (ours).
Return `BackupExists` if the name exists. Fsync the backup file, then the `backup/`
directory. Record the backup's SHA-256, then truncate. Return `Cut` so the caller raises P1 (d8b).

Only `Writer::outbox<T>(&self) -> Outbox<T>` constructs an outbox (ours).
The writer issues each request type's outbox only once. Writer::id() is
crate-private. Rejected: Outbox::new(WriterId) plus a public id() allows
a second outbox for the same writer.
Writer IDs come from a process-wide counter (ours).
Generic append accepts only non-request kinds. For Prepared or Cancel,
append_prepared or append_cancel takes one owned request buffer and operation-specific typed meta.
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

The signer/engine builder supplies typed PreparedMeta with required unsigned_fields,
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

One sync covers all preceding writes on the fd. Only a fact round or a
due input/run flush calls fdatasync. A diagnostic may reach disk with either.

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

Reserve 260–511 for inputs.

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
| Signed order | Prepared unsigned fields, order_hash and sha256(signature). Omit the signature. |
| owner in a body | Replace this API key ID with owner_ref, the first 8 hex digits (ours) of SHA-256 of the ID. |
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
target. Each segment begins with SegmentStart carrying format_ver,
schema_ver, run_id, first_seq and prev_segment_sha256. SegmentStart and
RunStart also carry release_sha and config_sha to identify the producing run.

Create every new segment under §4. fdatasync the segment file holding its SegmentStart, then
fsync its parent directory before issuing its first Committed or SendPermit.
A recorded L offset must lie within that synced prefix.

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

Before check --fix truncates, copy the whole original segment to a new file
under the reserved name `backup/<segment-file-name>` (ours). Automatic cuts in
`Writer::open` follow the same rule. If the name exists, refuse the cut or repair
with `BackupExists`. Never overwrite. Fsync the backup file, then fsync the
`backup/` directory. Record the backup's SHA-256 before truncating. A collision,
backup failure or either fsync failure leaves the original segment intact and
prevents the cut or repair. FP29 interrupts after a successful backup. A retry
returns `BackupExists` and preserves the existing evidence.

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
pub struct WriterId(u64);
pub struct OperatorAck { note: String } // Private note. No Default impl.
impl OperatorAck {
    /// Reject an empty or whitespace-only note with EmptyOperatorNote.
    pub fn new(note: &str) -> Result<OperatorAck, OpenError>;
}
// No Default impl. Writer::open never invents Unknown.
pub enum OpenBound { Fresh, Known(SyncPoint), Unknown(OperatorAck) }
pub struct OpenReport { pub last_seq: Option<u64>, pub cut: Option<Cut> }
pub struct Cut { pub kind: CutKind, pub segment: usize, pub at: u64, pub len: u64,
                 pub backup: PathBuf, pub backup_sha256: [u8; 32] } // SHA-256 of the whole-segment backup
pub enum CutKind { Torn, Zero }
pub enum OpenError { Locked, Io(io::ErrorKind), Refused { segment: usize, offset: u64, reason: CorruptReason },
                     MultiSegment, // P9a-c. P9d replaces this refusal with the chain verifier.
                     BackupExists, // Reserved backup name already exists. Never overwrite.
                     BackupFailed(io::ErrorKind), EmptyOperatorNote }
/// Sole owner of the directory lock, file and sequence allocator.
pub struct Writer { .. }
impl Writer {
    /// On create, sync SegmentStart and its parent directory before issuing a proof.
    /// Back up the whole segment under section 9 before cutting. Refuse a colliding backup name.
    /// Report each cut as P1. Refuse MidCorruption untouched.
    /// In P9a-c, refuse a second segment with MultiSegment.
    pub fn open(dir: &Path, run_id: u32, bound: OpenBound) -> Result<(Writer, OpenReport), OpenError>;
    pub fn outbox<T>(&self) -> Outbox<T>;
    /// Buffer a non-request record. Reject Prepared and Cancel.
    pub fn append(&mut self, kind: u16, utc_ns: u64, mono_ns: u64,
                  payload: &[u8]) -> Result<u64 /*seq*/, JournalError>;
    pub fn append_prepared(&mut self, utc_ns: u64, mono_ns: u64, request: Vec<u8>,
                           meta: PreparedMeta) -> Result<Pending<PlaceOrder>, JournalError>;
    pub fn append_cancel(&mut self, utc_ns: u64, mono_ns: u64, request: Vec<u8>,
                         meta: CancelMeta) -> Result<Pending<CancelOrder>, JournalError>;
    /// None when the round has no fact and no flush is due.
    pub fn commit(&mut self) -> Result<Option<Committed>, JournalError>;
}
/// Fields are private. Live requires both digests. Paper leaves order_hash empty and omits sig_sha256.
pub struct PreparedMeta { .. }
impl PreparedMeta {
    pub fn live(unsigned_fields: Vec<(UnsignedField, String)>, order_hash: [u8; 32],
                sig_sha256: [u8; 32]) -> Result<PreparedMeta, JournalError>;
    pub fn paper(unsigned_fields: Vec<(UnsignedField, String)>) -> Result<PreparedMeta, JournalError>;
}
/// Duplicate fields return MalformedRequest. Reserved keys request_sha256, request_len,
/// signature and owner are unrepresentable.
pub enum UnsignedField { Salt, Maker, Signer, Taker, TokenId, MakerAmount, TakerAmount, Expiration,
                         Nonce, FeeRateBps, Side, SignatureType, OrderType, PostOnly }
/// Live cancel requires the target claim. The field is private.
pub struct CancelMeta { target: Target }
impl CancelMeta { pub fn new(target: Target) -> Result<CancelMeta, JournalError>; }
/// Render OrderHash as canonical lowercase 0x hex. Reject OrderId over 128 bytes (ours)
/// with MalformedRequest. Rejected: unbounded IDs permit unbounded target claims.
pub enum Target { OrderHash([u8; 32]), OrderId(String) }
/// Private range, issued after fdatasync.
pub struct Committed { writer: WriterId, first_seq: u64, last_seq: u64 }
impl Committed { pub fn first_seq(&self) -> u64; pub fn last_seq(&self) -> u64; }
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
pub enum JournalError { Poisoned, Io(io::ErrorKind), RoundFull, UnknownKind, WrongKind, MalformedRequest }

// pm-types
/// Distinguish place and cancel at the send boundary.
pub enum PlaceOrder {}
pub enum CancelOrder {}
```

The fault-inject Cargo feature hooks write, file sync and directory fsync for EIO and ENOSPC,
and write for short writes. Crash injection drops unsynced bytes and
leaves random tail garbage at the remembered sync boundary (plan §4.3).

## 11. Test plan

The dev-only R5 compile-fail fixtures are `permit_literal`, `permit_constructor`,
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
| `segment_create_dir_fsync_failure` | Fail parent fsync after syncing SegmentStart. Writer poisoned, no Committed, stub venue count 0. | M0/R5 |
| `sha256_cavp_short` | Assert every ShortMsg pair. | M0 m0-codec-sha256 |
| `sha256_cavp_long` | Assert every LongMsg pair. | M0 m0-codec-sha256 |
| `sha256_cavp_monte` | Assert every Monte Carlo result using the supplied seed and NIST iteration procedure. | M0 m0-codec-sha256 |
| `sha256_boundary_lengths` | Check every boundary and both large inputs in §4. | M0 m0-codec-sha256 |
| `sha256_incremental_every_split` | Compare update/finalize with the expected digest at every byte split through 1 KiB. For larger vectors use the block-boundary and first/last-block offsets above and fixed chunks of 1, 7, 63, 64, 65 and 4096 bytes. | M0 m0-codec-sha256 |
| `sha256_vs_oracle` | Compare with committed command-line oracle fixtures verified by CI, and with sha2 in-process from M1b. | M0 m0-codec-sha256 |
| `sha256_diff_python_hashlib` | Compare identical empty, short and long inputs against Python hashlib.sha256 in the external harness. | M0 m0-codec-sha256 |
| `append_prepared_record_matches_request` | Call `append_prepared`, queue the token, commit, and release the permit. Decode the committed Prepared record and assert its request_sha256 and request_len equal the lowercase hex SHA-256 and byte count of the permit bytes. | M0 runtime/R5 |
| `append_cancel_record_matches_request` | Call `append_cancel`, queue the token, commit, and release the permit. Decode the committed Cancel record and assert its request_sha256 and request_len equal the lowercase hex SHA-256 and byte count of the permit bytes. | M0 runtime/R5 |
| `append_prepared_records_signer_claim` | Append request B with a distinct order_hash claim C. Commit and decode Prepared. Assert order_hash equals C and recovery identifies the sent request by B's request_sha256. | M0 runtime/R5 |
| `append_cancel_records_target_claim` | Append a cancel request whose body targets B with a supplied target claim C distinct from B and no unsigned place fields. Commit and decode Cancel. Assert the recorded target equals the supplied C despite B in the body and recovery identifies the sent request by the cancel request_sha256. | M0 runtime/R5 |
| `presend_rejects_unsigned_field_mismatch` | Vary one unsigned field or the recorded signature digest. Each case produces zero socket writes, P0 and a closed gate. | M2 pm-venue |
| `presend_rejects_size_a_record_size_b_body` | Record size A with the correct digest and claim for a size B body. Assert zero socket writes, P0 and gate closed. | M2 pm-venue |
| `cancel_target_never_enters_provable_set` | With the gate open, name a foreign ID in both CancelMeta and the Cancel body. Assert pm-kill excludes it. | pm-kill |
| `gate_closed_survives_restart` | Crash after GateClosed fsync, before the manifest update. Restart with the stale manifest and verify pm-kill honours closure. Repeat after the manifest update. | Recovery / pm-kill |
| `kill_set_a_rejects_earlier_created_at` | With the gate open and only a matching Prepared hash, an earlier created_at produces zero cancels and P0. | pm-kill |
| `venue_refuses_claim_mismatch` | Exercise the §4 pre-write checks with a wrong digest, a wrong Prepared hash and a mismatching Cancel target. Assert zero socket writes, P0 and gate closed in each case. | M2 pm-venue |
| `recover_wrong_claim_does_not_void_live_order` | Seed Prepared C with request B accepted, resting or filled. Lose the reply and crash. Return NotFound for C and expose B via reconciliation. Assert no Void, P0, market paused, reservation kept and no unauthorised cancel. | M2 / fakevenue |
| `paper_prepared_has_no_claim` | Decode a paper Prepared: order_hash empty, sig_sha256 absent. Recover and assert zero venue lookups. | Paper journal recovery |
| `release_wrong_writer_refused` | A foreign Committed covers the queued seq. Return WrongWriter and leave the request queued. | M0/R5 |
| `prepared_commit_io_failure` | Inject each failure at B. | FP17h/R5 |
| `reply_commit_io_failure` | Inject each failure at C. | FP18h/R5 |
| `cancel_commit_io_failure` | Inject each failure at normal cancel commit. | FP19h/R5 |
| `input_flush_io_failure` | Fail the 1 s flush, poison and stop. | FP20/R5 |
| `side_file_io_failure` | A side-file write or sync error also stops the engine. | FP21/R5 |
| `writer_lock_refuses_second_open` | A second open returns Locked until the first writer drops. | M0/S4 |
| `append_failure_consumes_no_seq` | P9a covers RoundFull, UnknownKind and WrongKind. P9e extends the same test to MalformedRequest. The next successful append takes the expected seq. Commit and reopen without SeqGap. | M0/S5 |
| `open_unknown_requires_operator_ack` | An empty or whitespace-only note returns EmptyOperatorNote. Only OperatorAck::new with a note containing a non-whitespace character supplies the ack for Unknown. A live restart passing Fresh or Known never becomes Unknown. | F10 |
| `open_cut_backup_before_truncate` | For both cut kinds the synced backup equals the whole original segment. The reported Cut records the backup's SHA-256. The backup file fsync and the backup/ directory fsync complete before truncate. A backup write or fsync failure preserves the segment. | d8b |
| `open_cut_backup_name_collision_refused` | If `backup/<segment-file-name>` already exists, open returns BackupExists, does not overwrite, and leaves the segment untruncated. | d8b |
| `open_refuses_multi_segment_until_chain` | In P9a-c, two segments return MultiSegment before classify. Both stay intact. P9d replaces this refusal with the F13 chain and manifest check. | F13 |
| `append_prepared_reserved_meta_key_rejected` | Reserved keys cannot be supplied as UnsignedField. Duplicate allowed fields return MalformedRequest. | r5 |
| `append_cancel_target_too_long_rejected` | Accept a 128-byte OrderId. Reject 129 bytes with MalformedRequest. | r5 |
| `append_prepared_malformed_request_rejected` | Malformed request bytes return MalformedRequest without buffering a Prepared record or issuing Pending. | r5 |
| `seq_continues_across_reopen` | First append after reopen takes the successor of the last good seq. | R6/R8 |
| `rotation_crash_matrix` | Crash after old sync, SHA, temp sync and rename. Recover authoritative chain, admit only contiguous orphan candidates. | FP22–FP25/R7 |
| `checkpoint_fallback` | Tear checkpoint or alter state with valid CRC. Warn, use predecessor and reach baseline digest. | FP26/FP27/R6 |
| `reply_group_prefix_crash` | Keep HttpExchange without OrderUpdate. Recover ownership from orderID under (a0) and apply the reply once. | M1c/R6 |
| `recovery_is_idempotent` | Crash during recovery and repeat. Recovery facts leave the same state. | FP28/R6 |
| `repair_backup_first` | Crash before truncation, verify backup SHA and retry. Backup failure leaves original intact. | FP29/R7 |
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
known L permits a cut. Fill one encoded round exactly. Check that the
next append returns RoundFull and succeeds after commit.

For both automatic cuts, compare the backup bytes with the whole original segment.
A pre-existing reserved backup name must return BackupExists with the segment untruncated and the existing backup unchanged.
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

R8 binds the writer, reader and operator's tool to the same bytes. A PR
changing the format bumps the format/schema version as applicable and
updates the check tool and golden samples in that same PR. Review both
bytes and expected verdicts so a changed recovery decision is visible.
