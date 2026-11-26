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
   fails D. EOF on a record boundary after successful traversal is `Clean`.
2. Scan forward one byte at a time from D+1 through every remaining segment.
   Any complete candidate with valid magic, len ≤ 1 MiB, correct CRC and
   `seq > last_good.seq` proves `MidCorruption` at D. Before the first
   good record use `seq >= expected_first_seq` for this scan. Skipping by
   the damaged len could hide the surviving record.
3. Return `TornTail` only if D is in the last segment, the scan found
   nothing and EOF minus D is at most one possible record. The limit is
   44 + len if the header at D is complete and len ≤ 1 MiB, otherwise 44.
   Truncate at D and warn because the prefix is still readable.
4. Every other failure is `MidCorruption`. Refuse live startup and leave
   the bytes intact because this journal has no local replica.

Apply the F50/F77 exception before granting an ordinary tail truncation.
If [D, EOF) in the final segment is all zero and the scan found nothing,
its length is immaterial. Grant `ZeroTail` only when D is at or after the
last fsynced position in the newest checkpoint or manifest. The position
is the exclusive end of durable bytes, compared as (segment, offset).
An earlier D means durable bytes were erased. Refuse and keep them.
With no known position, refuse a zero tail because the comparison is impossible.
M0 takes this position from its caller. Tests supply it explicitly.
Forge wires checkpoint/manifest positions at M1c.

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
Only a successful write and fdatasync yield `Committed { first_seq, last_seq }`.
Its inclusive range covers newly synced records. Its fields are private
and it has no public constructor, so only the writer can attest durability.

The engine's `Outbox::release(&Committed, ...)` consumes queued requests
whose seq lies in that range and returns a typed permit for each one.
Queued requests belong to that writer. Remove each released entry so a
second release cannot send it twice. Only release can mint `SendPermit<T>`.
The pure core emits records. pm-journal owns both tokens. pm-types owns
the PlaceOrder and CancelOrder markers (F52a). At M2 pm-venue consumes a
place permit in `submit_order` and a cancel permit in `cancel`.

| Crash boundary | Durable evidence | Recovery action and reason |
|---|---|---|
| Before intent or risk commit | None from this round | Nothing to apply. |
| Risk committed, before B | RiskDecision alone | Release the reservation. Signing could not send. |
| B through request in flight | Prepared, no reply | Enter Unknown and query. The same prefix covers both outcomes. |
| Venue processed, before C | Prepared, no reply | Reconcile by lookup. Resending could duplicate the order. |
| After C, before apply | HttpExchange and OrderUpdate | Apply the recorded reply once. |

Point B commits Prepared. Point C commits the reply or timeout. F40 removed
point A, the pre-signing OrderBuilt sync, because every crash before B has
the same send outcome. The durable RiskDecision already accounts for exposure.

Every write or sync error poisons the writer. Never retry on the same fd because
a later success cannot establish what the failed sync saved. Enter the
plan §2.4 stop procedure, including on side-file, checkpoint or manifest
failure. Halt new placements, issue risk-reducing cancels via the fallback
path and exit nonzero. Heartbeats and reads need no permit because they
cannot open a position. Normal cancel still needs its committed Cancel.

Use dev-only trybuild, at least three counterexamples per guarantee (ours).
Test external permit construction by struct literal, a nonexistent public
constructor and struct update. Test venue calls by omitting a place permit,
omitting a cancel permit and passing a place permit to cancel. Compile
these against the real M2 signatures so the call sites enforce R5.

## 5. Record classes and fsync

| Class | Plan §2.3 records | Flush rule and reason |
|---|---|---|
| Fact | Intent, RiskDecision, Prepared, HttpExchange, OrderUpdate, Decision, Trade, Cancel, Control, Checkpoint, Redeem, Recovery, Reconcile | fdatasync at round end because recovery applies these facts. |
| Input | MarketMeta, MktEvent, ClockSample, FeedGap | Sync with facts or on the main loop's 1 s flush (ours) to bound input loss. |
| Run | HeartbeatSent, HeartbeatAck, Alarm | Same as input so operational history follows the run. |
| Diagnostic | LatencySample | Never forces a sync because recovery does not depend on timing samples. |

One sync covers all preceding writes on the fd. Only a fact round or a
due input/run flush calls fdatasync. A diagnostic may reach disk with either.

## 6. Format v1 kind registry

Kind numbers fixed at first implementation; changing them bumps schema_ver.
The following u16 assignments and reserved ranges are ours. Keep one number
per kind so tools can identify a record without parsing its payload.

1. Intent
2. RiskDecision
3. Prepared
4. HttpExchange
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

Facts use 1–16. Reserve 17–255 for additional facts and 0 as unassigned.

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
Persist each order's ever_seen bit (seen in any list, WS or trade) in the
checkpoint and digest. A later negative lookup cannot erase prior evidence.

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

Hash the original reply in memory for lookup evidence. A digest identifies
the input without leaking it. Scrub imported probe fixtures with pm-ctl scrub.
Forge implements redaction and Antirez owns the M1c canary across valid and
malformed replies, WS frames, persisted files, fixtures and pm-ctl output.

## 9. Segments, manifest and checkpoint (M1c)

Use /var/lib/pm/journal/ on the host so the STOP mount check has a stable
target. Each segment begins with SegmentStart carrying format_ver,
schema_ver, run_id, first_seq and prev_segment_sha256. SegmentStart and
RunStart also carry release_sha and config_sha to identify the producing run.

Rotate in this order (L540–L548). Each step establishes the next one's input.

1. fdatasync the old segment to finish its durable prefix.
2. Compute SHA-256 of that segment to link its exact contents.
3. Write the temporary manifest and fsync it to persist the new inventory.
4. Rename it over the manifest to publish the inventory atomically.
5. fsync the directory to persist the rename.

The manifest is authoritative. Admit an unlisted segment only if its seq
continues the chain. Move discontinuous segments to orphan/ for inspection.
Archive old segments compressed so the original history remains available.

Write Checkpoint{state, digest} every 10 minutes or 100,000 records (ours),
whichever comes first. Include the watch list, quarantine progress, pauses
and release conditions, reopening counts and remaining budgets, evidence
and alarm deduplication, ever_seen and pending delay state. Recompute the
digest on load. A torn checkpoint (FP26) or a CRC-valid digest mismatch
(FP27) falls back to the previous checkpoint with a warning. Replay forward.

Before check --fix truncates, copy the original segment into backup/,
fsync the backup and record its SHA. Refuse repair if backup fails. FP29
interrupts after backup so a retry must preserve evidence and reach the same result.

## 10. Interface signatures

Design notation only. Private fields confine the durability proof to its issuer.

```rust
// pm-codec
/// Framing constants used by readers and writers.
pub const MAGIC: [u8;4] = *b"PMJ1";
pub const HEADER_LEN: usize = 44;
pub const MAX_PAYLOAD: u32 = 1 << 20;
/// Start with the supplied internal state and return the final-XOR digest.
pub fn crc32c(init: u32, bytes: &[u8]) -> u32;
/// Decoded little-endian fields. HeaderFields omits the derived len and crc.
pub struct Header { pub len: u32, pub crc: u32, pub seq: u64, pub kind: u16,
    pub schema_ver: u16, pub run_id: u32, pub utc_ns: u64, pub mono_ns: u64 }
/// Append one framed payload to out.
pub fn encode_record(h: &HeaderFields, payload: &[u8], out: &mut Vec<u8>) -> Result<(), EncodeError>;
/// Borrow one complete record. Check bounds before slicing.
pub fn decode_at(buf: &[u8], off: usize) -> Result<RecordView<'_>, DecodeError>;
pub enum DecodeError { Short, BadMagic, LenTooBig, BadCrc }
/// Exclusive durable end, measured from the segment start.
pub struct SyncPoint { pub segment: usize, pub offset: u64 }
/// Inspect bytes without modifying them. Clean.end is the final segment offset.
pub fn classify(segments: &[&[u8]], expected_first_seq: u64, last_synced: Option<SyncPoint>) -> Verdict;
pub enum Verdict {
    Clean { last_seq: Option<u64>, end: u64 },
    TornTail { segment: usize, truncate_at: u64, tail_len: u64 },
    ZeroTail { segment: usize, truncate_at: u64, tail_len: u64 },
    MidCorruption { segment: usize, offset: u64, reason: CorruptReason },
}

// pm-journal
/// Sole file owner and sequence allocator.
pub struct Writer { .. }
impl Writer {
    /// Truncate TornTail/ZeroTail and warn in OpenReport. Refuse MidCorruption untouched.
    pub fn open(dir: &Path, run_id: u32, last_synced: Option<SyncPoint>) -> Result<(Writer, OpenReport), OpenError>;
    /// Buffer a record and return its seq for outbox correlation.
    pub fn append(&mut self, kind: u16, class: RecordClass, utc_ns: u64, mono_ns: u64,
                  payload: &[u8]) -> Result<u64 /*seq*/, JournalError>;
    /// None when the round has no fact and no flush is due.
    pub fn commit(&mut self) -> Result<Option<Committed>, JournalError>;
}
/// Private range, issued after fdatasync.
pub struct Committed { first_seq: u64, last_seq: u64 }
impl Committed { pub fn first_seq(&self) -> u64; pub fn last_seq(&self) -> u64; }
/// Release only queued requests covered by the proof.
pub struct Outbox<T> { .. }
impl<T> Outbox<T> { pub fn release(&mut self, c: &Committed) -> Vec<SendPermit<T>>; }
/// Single-use capability for the matching operation.
pub struct SendPermit<T> { seq: u64, _t: PhantomData<T> }
/// First failure reports Io. Later calls report Poisoned.
pub enum JournalError { Poisoned, Io(io::ErrorKind) }

// pm-types
/// Distinguish place and cancel at the send boundary.
pub enum PlaceOrder {}
pub enum CancelOrder {}
```

The fault-inject Cargo feature hooks write and sync for EIO and ENOSPC,
and write for short writes. Crash injection drops unsynced bytes and
leaves random tail garbage at the remembered sync boundary (plan §4.3).

## 11. Test plan

The dev-only R5 compile-fail fixtures are `permit_literal`, `permit_constructor`,
`permit_struct_update`, `submit_missing_permit`, `cancel_missing_permit` and
`cancel_with_place_permit`. Each must fail for the access or type error in §4.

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
| `truncate_last_record_every_offset` | Each cut strictly inside the final record yields TornTail at its start. Exact record boundaries are Clean. | FP2/R7 |
| `truncate_earlier_record_every_offset` | Cut each earlier record while retaining the later framed bytes. At every interior cut expect MidCorruption at the damaged record. | FP33/R7 |
| `byte_flip_matrix` | 50 records (ours), k in {1,25,49,50}, flip each byte of magic, len, crc, seq and payload. Only k=50 may be TornTail. Save verdicts as golden text. | R7/R8 |
| `group_commit_half_written` | TornTail with a bounded partial final record. A later valid record gives MidCorruption. | FP33/R7 |
| `magic_inside_payload` | Embedded PMJ1 failing CRC or seq cannot end the scan. | R7 |
| `zero_tail_after_last_fsynced` | Golden all-zero suffix starts at or beyond explicit sync point, yields ZeroTail. | F50/R7/R8 |
| `two_fsynced_records_zeroed` | Explicit sync point beyond two erased records yields MidCorruption. Reopen preserves every byte. | F77/R7 |
| `nonzero_overlong_tail_refused` | Golden suffix exceeds rule 3 limit. Report D and length, retain bytes. | F50/R7/R8 |
| `crash_drop_unsynced_plus_garbage` | Inject bounded torn garbage, reopen and compare recovered prefix with last committed bytes. | FP2/R5/R7 |
| `crash_before_round_write` | Reopen returns previous prefix, zero sends. | FP1/R5 |
| `crash_after_write_before_sync` | Drop unsynced write, trim and warn if a partial tail survives. | FP2/R5 |
| `prepared_commit_io_failure` | Inject each failure at B. | FP17h/R5 |
| `reply_commit_io_failure` | Inject each failure at C. | FP18h/R5 |
| `cancel_commit_io_failure` | Inject each failure at normal cancel commit. | FP19h/R5 |
| `input_flush_io_failure` | Fail the 1 s flush, poison and stop. | FP20/R5 |
| `side_file_io_failure` | A side-file write or sync error also stops the engine. | FP21/R5 |
| `seq_continues_across_reopen` | First append after reopen takes the successor of the last good seq. | R6/R8 |
| `rotation_crash_matrix` | Crash after old sync, SHA, temp sync and rename. Recover authoritative chain, admit only contiguous orphan candidates. | FP22–FP25/R7 |
| `checkpoint_fallback` | Tear checkpoint or alter state with valid CRC. Warn, use predecessor and reach baseline digest. | FP26/FP27/R6 |
| `recovery_is_idempotent` | Crash during recovery and repeat. Recovery facts leave the same state. | FP28/R6 |
| `repair_backup_first` | Crash before truncation, verify backup SHA and retry. Backup failure leaves original intact. | FP29/R7 |
| `redaction_canary_all_exits` | Search every §8 output for fake credentials after valid and malformed authenticated replies and WS subscription. | F76/R15 |
| `reparse` | Change the lookup parser. Recover the same Void from saved evidence. | F69/R6 |
| `decision_replay_clock_shift` | Recover at every transition with a shifted clock. Removing a Decision changes the digest. | FP38/R6 |
| `settlement_delay_replay` | Recover the Provisional alarm interval across MINED and RETRYING. | F78/R6 |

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
