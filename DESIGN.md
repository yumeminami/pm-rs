# Rust rebuild design

## 1. Purpose and status

M0 design PR P2 sets the boundaries for the Rust rebuild. This PR contains
design text only. The authority is plan v6.1 and its final round-six review.
L-numbers below are plan lines, two less than physical file lines.

Under R16 each implementation PR cites this PR after approval, attaches its
own evidence and leaves enough information for the reviewer to rerun the tests.
A design decision settles what to build. A passing test settles whether it works.

Sources: [plan](docs/RUST_REBUILD_PLAN.md) and [final review](docs/reviews/plan_review_r6_final.md).

## 2. Workspace layout

The Cargo workspace lives at the repository root (this repository is
dedicated to the Rust rebuild). Each package lives in `crates/<name>/`. CI
scripts live in `scripts/`. The workflow `.github/workflows/ci.yml` calls
`scripts/ci.sh`
so a developer can reproduce the CI run on the host.

Plan 2.0.1 defines the following inventory. Only the three rows marked M0
enter the workspace in M0. Later packages appear with their implementation.

| Layer or role | Crate | Responsibility | Arrival |
|---|---|---|---|
| Pure core | pm-types | Fixed-point price, size, order keys and time | M0 |
| Pure core | pm-config | Parse and validate directive/value text, reject unknown directives | Later |
| Pure core | pm-clock | Compute clock-offset intervals from whole-second readings and round trips | Later |
| Pure core | pm-strategy | Compute strategy output from explicit inputs | Strategy pack |
| Pure core | pm-oms | Apply order state transitions | Slice D (design) |
| Pure core | pm-risk | Decide risk from explicit state | Slice D (design) |
| Pure core | pm-ledger | Account for provisional and confirmed fills | Slice D (design) |
| Pure core | pm-sim | Conservative and optimistic matching calibrated against fills | Later |
| Pure core | pm-codec | Encode and decode journal payloads by hand | M0 |
| Pure core | pm-reconcile | Compare account observations with local state | Later |
| Pure signing | pm-sign | EIP-712 hashes, secp256k1, Poly1271 wrapping and L2 HMAC | Later |
| Std I/O | pm-journal | Segments, manifest, checkpoints, check and commit tokens | M0 |
| Std I/O | pm-config-load | Read and hash configuration, pass text to pm-config | Later |
| Edge | pm-feeds | WS/HTTP input, normalization, gap detection, Gamma MarketMeta and redacted private user channel | Later |
| Edge | pm-venue | HTTP transport, timeouts, endpoint allowlist and calls to pm-sign | Later |
| Edge | pm-control | Unix control socket | Later |
| Program | pm-engine | paper, live, recover-check and resimulate modes | Later |
| Program | pm-ctl | Operator commands | Later |
| Program | pm-kill | Independent emergency stop | Later |
| Program | pm-recorder | Record market input | Later |
| Program | pm-paper-pack | Run and journal isolated strategy paper accounts | Strategy pack |
| Test | pm-mock-exchange | Localhost CLOB-shaped mock exchange; independent EIP-712 V2 hash; durable state file | M0 |
| Test | pm-fakevenue | Reviewer's independent exchange model | Later |
| Test | pm-sigcheck | Signature oracle using Python 1.0.2 vectors and the official SDK | Later |

This repository has its own root `.gitignore` (added with the skeleton). It
ignores `target/`, environment files, key material and `wallets.db`. We still avoid the names
that the original Python repository ignores (directories journal/, data/, logs/,
output/, control/ or capture/, and files matching *.log, *.gz or *.db) for
modules and fixtures. Why: fixtures and code may be copied between the two
repositories, and a silently ignored file is a bad way to lose a golden sample.
Use distinct names such as the crate name pm-journal. Avoid negation rules
because each new exception would make fixture discovery depend on its path.
Check: `git check-ignore -v <path>` must print nothing for every fixture.

## 3. Four layers and their checks

Dependencies point inward. Programs compose the layers. Test packages may
exercise the product without becoming release dependencies (plan 2.0.1, 4.2).

- Pure core depends only on pure core and one no_std dependency in pm-codec,
  sha2 (crates.io pin `=0.10.9`, default-features = false, no extra features). All inputs, including time, arrive as
  values so replay can reproduce the result.
- Pure signing may use pure core and k256, sha3, sha2 and hmac. The caller
  supplies bytes and keys so signing needs no I/O or async runtime.
- Std I/O may depend on core. It uses only std for I/O and starts no threads.
  For example, pm-journal calls pm-codec so storage cannot enter the decoder.
- Edge packages own network I/O with tokio. They translate venue records into
  core inputs so transport choices cannot change the state machine.

pm-types and pm-codec use `#![no_std]` with `extern crate alloc`. The compiler
rejects std filesystem, network, process, thread, environment, I/O and clock
APIs in these crates. Use alloc's BTreeMap and Vec for deterministic iteration.
Keep hashbrown and rand out of the pure-core dependency graph.
Core Clippy configurations deny f32 and f64, and both crates deny float arithmetic.

### PMJ1 framing in pm-codec (P7)

The `crc` module builds the CRC32C table at compile time. Start
`crc32c(init, &[u8])` with zero and pass its result to continue. The
`frame` module defines `MAGIC`, `HEADER_LEN`, and `MAX_PAYLOAD`.
`encode_record(&HeaderFields, &[u8], &mut Vec<u8>) -> Result<(), EncodeError>`
appends one record or returns `EncodeError::PayloadTooBig` before appending.
`decode_at(&[u8], usize) -> Result<RecordView<'_>, DecodeError>` returns
a decoded `Header` and borrowed payload. It checks header bounds (`Short`),
magic (`BadMagic`), the length cap (`LenTooBig`), payload bounds (`Short`),
then the checksum (`BadCrc`). The CRC covers the length through the end of
the payload, treating the CRC field as four zero bytes. R4 requires checked
access to external bytes without indexing, unwrap or expect. The crate stays
alloc-only with no I/O or clock. Classification (P8) and the writer (P9)
follow in separate PRs.

### Corruption classification in pm-codec (P8)

`classify(segments: &[&[u8]], expected_first_seq: u64, bound: DurableBound) -> Verdict`
reads caller-supplied bytes and never reads or writes files. It orders
`SyncPoint { segment, offset }` by segment, then by local byte offset.
Fresh requires every segment to be empty. Known(L) protects the synced prefix.
UnknownOperatorAcked permits torn tails when the operator acknowledges the missing bound.
A checkpoint or manifest records L = (n, offset) only after the segment file holding its SegmentStart has been fdatasynced and its parent directory fsynced, and offset lies within that synced prefix; never record L inside a segment whose start is not yet durable.
Before decoding each segment, Fresh rejects nonempty bytes with FreshNotEmpty. At the first bad start D, check SeqGap (CRC-valid frame with unexpected seq), DurableDamage (D before known L), LaterValidRecord (any later candidate in this or any later segment), then NotLastSegment.
For an all-zero tail, check ZeroTailUnproven (L unknown) before TailTooLong (over MAX_ROUND_BYTES). For a nonzero tail, return TailTooLong if it exceeds its record limit.
DurableDamage arises only at D before L or at a clean segment end: when L.segment ends short of L.offset, even when a later segment exists, or when the final end precedes L.
Otherwise a traversal ending on a record boundary is `Clean`.

From D+1 scan each byte through the remaining segments. A complete valid
frame with seq >= expected gives `LaterValidRecord`. Skipping by a damaged
length could hide that frame. Worst-case cost is O(bytes × record size).
Without a candidate, refuse damage outside the final segment (`NotLastSegment`).
An all-zero tail requires known L (`ZeroTailUnproven`) and at most
`MAX_ROUND_BYTES` for `ZeroTail`. A nonzero tail qualifies as `TornTail` up to
44 + len bytes for a complete header with bounded len, otherwise 44 bytes.
A non-zero TornTail spans at most 44 + 1 MiB bytes. It can cover more than one record only if the damaged len happens to describe a longer record and no later frame survives. A single flipped bit or byte cannot do this. A contiguous overwrite of adjacent small records could, so the cut is backed up and raised as P1.
Overlong tails give `TailTooLong`. pm-codec owns `MAX_ROUND_BYTES` (4 MiB,
u64) for classification. The P9 pm-journal writer must reuse it because
pm-codec cannot depend on pm-journal.


Pure signing bans I/O, threads and clocks because signatures must be reproducible.
Std I/O bans std::net and std::thread. Confine std::fs to this layer so file
access can be audited in one place. Apply `#![forbid(unsafe_code)]` everywhere
through inherited `[workspace.lints]` so each workspace crate enforces R4.

CI first rejects tracked paths under `target/`. In a temporary workspace,
scripts/check_layer_probes.sh checks the current three crates against filesystem, process,
thread, environment, network, random hashing, clock and float probes. Each
rejection must match an error line. Clippy checks float types and arithmetic,
and scripts/check_core_purity.sh scans core source for float literals, explicit
UNIX_EPOCH references, and `extern crate` declarations other than `alloc`. It also
rejects `include!`, `include_str!`, `include_bytes!`, and `#[path]` / `#![path]`
in core `src/`. Tests may use std. Controls accept clean
code, BTreeMap in pm-codec and filesystem reads in pm-journal.
Mutation controls verify that removing the unsafe rules permits unsafe code,
restoring std in pm-codec permits HashMap, and removing the pm-journal Clippy
configuration permits HashMap in that layer.

`scripts/layers.txt` classifies every workspace member using one strict parser.
Purity and production obtain core source directories from
`scripts/check_layers.sh --print-core`. `scripts/check_layers.sh` checks
declared Cargo metadata dependencies, including optional and target-specific
edges. Core may depend only on core and the allowlisted no_std sha2 in pm-codec
(crates.io pin `=0.10.9`, default-features = false, no extra features). Signing may use core and third-party
k256, sha3, sha2 and hmac. Standard I/O may use core and standard I/O. Core,
signing and standard I/O may also use trybuild and sha2 as dev-dependencies.
Edge may use third parties and all workspace layers except program and test.
Program and test may compose freely. The layer self-test checks a good
workspace and rejects individual mutations with rule-specific diagnostics.

Before hand-writing a primitive, look for a mature crate and record the decision in DEPS.md.
The allowlist checks k256, sha3, sha2, hmac and trybuild by name. Before the
first sign crate, verify their source (registry plus checksum) and make
`dep_count.sh` count any non-member path package as third-party (d13-f3).

Core crates live at `crates/<name>` and require exactly one lib target at
`src/lib.rs`. Core forbids bin, example, proc-macro, cdylib, dylib, staticlib
and build-script targets. The purity scanner requires a real `#![no_std]`
crate attribute by matching its tokens at depth zero. Core libraries have no
`[build-dependencies]` or `[features]` (d12-f6). Core crates may declare `[[test]]` and `[[bench]]` targets with `harness = false` outside `src/`; those targets are not part of the library artifact and are allowed. Core tests that use std live
in `tests/` because Cargo compiles them separately from the library. The purity
scan rejects `extern crate std` even inside a `#[cfg(test)]` module under `src/`.
The scan rejects a first-line `#!` unless `[` follows after rustc’s Pattern_White_Space, because rustc discards a shebang line and its apparent attributes, intentionally covering both a real shebang containing `#![no_std]` and the valid-Rust false positive `#! /* c */ [no_std]`.
The lexical scan skips macro expansion and misses an assembled `extern crate std` such as `macro_rules! imp { ($k:ident) => { $k crate std as host; } } imp!(extern);`, so d13-r4-macro requires rustc-level enforcement before the first core crate that defines macros or before P9, whichever comes first.

`check_production.py` checks both dev and release profiles (d12-f8). Core
crates have no features, so feature-gated code cannot be enabled. Dead cfg code such as `cfg(any())` and `cfg(windows)`
is never compiled on the Linux host and stays unscanned by the production
checker, like `#[cfg(test)]` code in `src/`. Until a
`-Z` or Miri/fuzz layer exists, the denylist accepts residual panic risks in
`BTreeMap`/`VecDeque` `Index`, `RefCell`, `char::from_digit`, the radix in
`from_str_radix`, `String::{remove, insert, insert_str, split_off, drain, replace_range}`,
`VecDeque::{swap, insert, remove}`, `wrapping_div_euclid`, `next_power_of_two`,
`ilog2`, `ilog10`, `isqrt`, `div_ceil`, `next_multiple_of` and `select_nth_unstable*`.
Until a `check_production.py` source rule covers each API, reviewers keep
asking “new panicking std API?”.

`scripts/check_venue_words.sh` scans every source file in every core crate listed in
`scripts/layers.txt`, including strings and comments. It gets the source directories
from `scripts/check_layers.sh --print-core`. A missing source directory is an error.
The stdio layer `pm-journal` is outside this scan.
Exclude tests/ and fixtures because real venue samples belong there.
Split whole identifiers at snake_case and camelCase boundaries before matching.

- Match polymarket, clob and pusd case-insensitively, and the word sequences
  condition_id, asset_id and token_id.
- Match gamma only when followed immediately by api, market, client or response.
  This catches GammaApi and leaves a strategy parameter named gamma usable.
- Match MATCHED, MINED, RETRYING, CONFIRMED and FAILED as whole uppercase
  words because these spellings carry venue settlement semantics.

On a hit, print file, line and word and exit 1. Under scripts/, an entry
in venue_words_allow.txt has the form file:line:word:reason:reviewer-approval-id.
Only the reviewer approves exceptions so each surviving match has an explanation.
Run the script self-test before scanning core. fixtures/venue_words_bad/ under
the script directory must fail with 1 and a clean fixture must pass with 0.

What we get / mechanical detection of common leaks.
What we pay / separate layer configs and reviewed exceptions.
Why enough / R3 review checks meaning, and recover and resimulate compare digests
across optimization levels, environments and edge thread counts.
Rejected alternative / treating a clean word scan as proof of portability.

### Journal writer in pm-journal (P9)

pm-journal owns all journal file I/O, fsync and locking in the stdio layer.
pm-codec stays pure. Callers supply `utc_ns` and `mono_ns`. The writer reads no clock.

`writer.rs` owns the writer, round buffer and commit. `open.rs` locks the
directory, lists segments, calls classify and backs up cuts. `kinds.rs`
holds the §5 kind table. `fault.rs` holds the test hooks (ours).
Std tests live in `crates/pm-journal/tests/`. They create temporary directories
only under `std::env::temp_dir()`. Avoid the ignored directory name `journal/`.

Open in this order:

1. Check LOCK with `symlink_metadata` before opening it. An existing LOCK must be a regular file. The journal directory is operator-owned, so the race between symlink_metadata and open is accepted. Closing that window requires O_NOFOLLOW and a libc dependency. Take `dir/LOCK` with `std::fs::File::try_lock` (S4). Hold it for the
   Writer's life so two writers cannot allocate the same seq.
   The caller creates the journal directory and fsyncs its parent before Fresh. A missing directory returns Io(NotFound) before open creates anything. A Known bound presupposes a journal. In an existing empty directory or one missing its segment, Known creates an empty LOCK if absent before refusing. This harmless side effect is accepted.
   LOCK is advisory. Every reader or repair tool, including pm-ctl check --fix, takes the same
   LOCK before reading. Never delete or recreate LOCK.
2. For Known and acknowledged opens, accept segment names of the form `seg-<first_seq as 20 decimal digits>.pmj` (ours).
   Allow only LOCK, backup/ and segment temporaries `seg-<20 digits>.pmj.tmp` alongside them.
   Refuse any other entry with `OpenError::UnknownEntry(String)` and touch nothing.
   Use `backup/<segment-file-name>.cut-<truncate_at>.<generation>` as the final name (ours).
   From P9b2, a final basename matches exactly `^seg-[0-9]{20}\.pmj\.cut-(0|[1-9][0-9]*)\.[1-9][0-9]*$`.
   Both truncate_at and generation must parse as u64. A noncanonical or overflowing number returns UnknownEntry untouched.
   Allow only finals and their companions in backup/: `<final>.tmp`, `<final>.note`,
   `<final>.note.tmp`, `<final>.ack`, `<final>.ack.tmp` and `<final>.ack.bad-<k>`. Return UnknownEntry untouched for any other name.
   Known opens validate names under LOCK. P9a2 allows backup/ by name and leaves it untouched.
   MultiSegment and NonGenesisSegment precede tmp cleanup and touch nothing.
   After validating genesis, Known and KnownOnDisk remove segment temporaries and fsync the changed directory before examining the tail. This cleanup also applies when KnownOnDisk refuses mid-file damage or a bad CRC, or cuts a qualifying EOF suffix.
   P9b2 validates regular files in backup/ before genesis validation and removes backup temporaries before classify. Fsync each directory changed by cleanup. The quarantine index k is a canonical positive u64.
   The orphan/ directory arrives with M1c. More than one segment returns MultiSegment from P9a2 through P9c.
   With no final segment Known refuses before any tmp removal and returns Refused{segment: 0, offset: 0, reason: DurableDamage}. A lost segment under a Known bound is lost durable evidence. The typed refusal prevents a Fresh fallback. P9a-c requires no manifest. A sole segment
   must be seg-00000000000000000001.pmj with SegmentStart.first_seq and frame seq both 1
   and all-zero prev_segment_sha256. The filename and header must match expected_first_seq,
   the genesis constant 1 supplied to classify. Refuse other singletons with NonGenesisSegment,
   including zero-length or partial final-named SegmentStart files. Reopen continues the
   last segment and never creates a second one.
   Rejected: counting files alone admits a lone later segment.
   P9a-c has no rotation because it refuses multiple segments. There is no size cap until M1c rotation.
   P9d verifies the manifest and the `prev_segment_sha256` chain before classify
   (F13). A verified multi-segment directory may then open.
   Rejected: classify alone protects only L's segment and later.
3. Map the supplied bound to `DurableBound` and call classify. Its verdict
   distinguishes a recoverable suffix from damage that requires inspection.
4. Return `OpenError::Refused` on `MidCorruption{reason}`. Leave the bytes untouched for inspection.
5. Before M1c, open_live with a recorded L refuses TornTail and ZeroTail with TailNeedsRecovery { kind, segment, at, len }.
   Leave bytes unchanged without truncating or creating backup/.
   open_acknowledged maps to UnknownOperatorAcked, which classify refuses as ZeroTailUnproven.
   From M1c a classifier-based ZeroTail cut requires Known L, from pm-ctl check --fix with a recorded L
   or open_live with a RecordedSync. KnownOnDisk uses the separate auto-cut rule above.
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
   Rejected: refusing every existing name makes an interrupted cut a permanent refusal (FP29).
   Rejected: backing up only the suffix loses the pre-cut prefix.
   Rejected: a journal Cut record needs a new kind and leaves the window before the first commit.
6. For every new segment, including genesis, create `<seg-name>.tmp` with create_new (ours).
   Write SegmentStart, fdatasync the tmp, publish with std::fs::hard_link(tmp, final),
   fsync the journal directory, remove the tmp and fsync the directory again before the first proof.
   The journal filesystem must support hard links (ours). A link error other than AlreadyExists
   returns Io and poisons the writer with no proof. A directory fsync failure poisons an existing writer. Inside open_live it returns Io because no writer exists to poison.
   After create() succeeds, failure in the final OpenOptions::open leaves a valid genesis. The next Fresh open returns FreshNotEmpty. No history is rewritten. Before the link only the tmp exists. Between link
   and removal both names exist and the final is complete. Under LOCK keep a surviving
   final, remove stale temporaries and fsync the directory before issuing a proof.
   Rejected: creating under the final name leaves partial segments indistinguishable from damage.

Writer::open_live takes LiveBound::Fresh, LiveBound::Known(RecordedSync) or LiveBound::KnownOnDisk
(ours). RecordedSync has private fields and no constructor. Only Writer::synced_point
returns it before M1c. The point advances only after successful fdatasync and returns Poisoned
on a poisoned writer. pm-journal converts it internally to pm-codec's plain SyncPoint.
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
Fresh on an intact nonempty directory yields FreshNotEmpty. M1c adds the manifest/checkpoint
reader that constructs RecordedSync for cross-process live restart.
OpenError carries no unacked_cuts.
Slice A keeps open_acknowledged pm-ctl only, with zero production callers. Repair, backup and ack behaviour stay frozen.
A new pm-ctl process uses open_acknowledged to report unacked cuts after restart.
On clean reopen, open_live fdatasyncs the segment and fsyncs the journal directory before returning.
Only then does synced_point() start at Clean.end and the new process may append. Bytes read from the page cache lack durability proof until then.
The M1c manifest and checkpoint writers live in pm-journal and read RecordedSync through pub(crate) fields.
There is no public accessor. M0 uses RecordedSync only in the process that obtained it (ours).
Rejected for now: a directory identity check. RecordedSync stays Clone + Copy. In M1c open_live checks the segment index, the SHA-256 of the genesis SegmentStart frame and the SHA-256 of the last frame ending at L under LOCK. This distinguishes copies that share a genesis but diverge by L.
See `recorded_sync_bound_to_directory` in LOG_FORMAT section 11.
LiveBound and DurableBound have no Default impl.

Writer::open_acknowledged consumes OperatorAck by value and maps to UnknownOperatorAcked.
OperatorAck is #[non_exhaustive] with a private note and no Clone, Copy, Default, From,
FromStr or Deserialize (the std layer takes no serde). OperatorAck::new rejects an empty
or whitespace-only note with EmptyOperatorNote. Otherwise any char::is_control character or a note over 512 bytes returns BadOperatorNote. In P9b2 a check_layers.sh rule with a
self-test mutation allows only pm-ctl, pm-journal and its tests to name OperatorAck or
open_acknowledged.

Proposed DEPS.md entry (not added; Dali approval required): trybuild, dev-only, already planned for P10.
Until approved, ship the P9a fixtures named in LOG_FORMAT section 11 as rustdoc
`compile_fail` doctests, each paired with a positive doctest so an import error cannot
pass silently. Stable rustdoc does not pin the error code.
Rejected: inferring Unknown on a live restart would let a bad-CRC fsynced
last record be cut as a torn tail.

Append takes the record class from LOG_FORMAT §5. An unassigned kind returns
UnknownKind. Generic `Writer::append` rejects kinds 3 (Prepared) and 8 (Cancel) with WrongKind.
Seq increases by exactly one per successful append. A failed append consumes
no seq (S5). Return RoundFull if the encoded round would exceed pm-codec's MAX_ROUND_BYTES.

Only `append_prepared` and `append_cancel` write these kinds (slice B, ours).
Each takes a typed, owned input, buffers a tab-separated key=value payload and returns the new seq.
Prepared keeps the full caller-supplied signed V2 POST bytes in `signed_order` as lowercase hex.
Slice D will build `signed_order`, `orderType` and `expiration` from one Intent.
Its test `prepared_fields_must_match_signed_bytes` will check their agreement.
The public GTC, expiring and FOK envelope variants share a digest and signature,
so checking those values alone cannot establish agreement.
The separate fields use `pm_types::UnixSeconds`, `pm_types::OrderType` and `pm_types::IntentId`.
Encode `expiration` as decimal u64 from `UnixSeconds::seconds()`.
Encode `order_type` as ASCII `Gtd`, `Fak` or `Fok`. Encode `intent_id` as decimal u64 from `IntentId::get()`.
Store `order_hash` and `sig_sha256` as lowercase hex. Both are 32-byte digests.
The latter hashes only the signature bytes. Never add a separate raw signature field.
Expiration is outside the V2 EIP-712 hash (Helm: `v2_expiration_signed` is false).
Slice B preserves a golden vector's public fields bit-for-bit on replay. It does no parsing of the signed bytes.
Golden-vector hash recomputation follows when pm-sign exists.

Allow one Prepared per `IntentId` (ours). Fresh starts with an empty `BTreeSet<IntentId>`.
Known, KnownOnDisk and acknowledged opens load the set from durable kind-3 records in the sole segment.
Include buffered intents in the duplicate check. A repeat returns DuplicateIntent even in the same
unsynced round or in a new process after KnownOnDisk reopen. Cancel has no uniqueness constraint.
Cancel owns a Target, either OrderHash([u8; 32]) or OrderId (up to 128 UTF-8 bytes).
Its optional owned `request` holds the exact cancel POST body. Empty is allowed.

On reopen, decode every Prepared and Cancel in the kept prefix before writing a backup,
creating a cut note or truncating the segment. A malformed typed payload or a second durable
Prepared for the same IntentId returns `OpenError::Io(InvalidData)`. Cancels add no intent IDs.

As in `Intent::new`, `Gtd` requires positive expiration. `Fak` and `Fok` require zero.
`Prepared::new` returns `JournalError::MalformedRequest` for a mismatch, empty `signed_order`,
or an encoded payload over `MAX_PAYLOAD`. Decode applies the same checks and error.
Decode rejects empty decimal fields and leading zeros in `expiration` and `intent_id`.
It also rejects a non-decimal ID, a value that does not fit u64, or zero (rejected by `IntentId::new`).
It rejects unknown order types and odd-length, uppercase or non-hex values in hex fields.
Cancel rejects an empty OrderId, invalid UTF-8 or more than 128 bytes in OrderId, or an encoded payload over MAX_PAYLOAD.
Every failed typed append consumes no seq and leaves the round unchanged.
After commit, drop and KnownOnDisk or Known reopen, public `decode_prepared` and `decode_cancel`
reconstruct the same owned fields from the payload. Replay never sends.
Slice D2 implements the P10 send boundary (Writer::outbox, queue, release and
into_request) as specified in LOG_FORMAT.md. The record layout is unchanged.
Slice B does not cross-check the signed body against the separate fields. In D2,
the caller builds signed_order, order_type and expiration from one Intent.
A mismatch is rejected before a Pending or SendPermit can be issued
(`prepared_fields_must_match_signed_bytes`). Matching tokenId to InstrumentId and recomputing the order hash from the
stored bytes are deferred to pm-sign. The test's GTD happy path rewrites
`orderType` and `expiration` in the public FOK envelope until pm-sign can
supply a real signed GTD vector.
Paper Prepared with empty order_hash and omitted sig_sha256 stays later.
Rejected: embedding a full `Intent` or parsing Price, Qty or Side from `signed_order` in slice B.
Rejected: checking uniqueness only in-process. The check must survive reopen.
Rejected: replacing `signed_order` with digest-only metadata. Rebuilding after restart gives a new salt or timestamp (Antirez 4).

Commit a round due for sync with one write followed by fdatasync. Only then
issue Committed, which has no public constructor. The first I/O error returns
Io. Later calls return Poisoned. Never retry on the same fd.
After Poisoned, exit nonzero and recover on restart. Never reopen in-process because
page-cache contents after failed writeback are unreliable.

The `fault-inject` Cargo feature is off by default. Never enable it in release
builds or from a non-test crate. Hook write, fdatasync and directory fsync
for EIO and ENOSPC. Inject short writes at write. A simulated crash drops
unsynced bytes and adds random garbage at the sync boundary.
P9c lands enforcement before the feature exists. A check_layers.sh rule with a self-test
mutation allows only pm-journal to declare [features] and only fault-inject. No workspace
crate may enable it in a non-dev dependency. The release graph from `cargo tree -e features`
must exclude it. ci.sh adds `cargo clippy --all-features -p pm-journal -- -D warnings`
and `cargo test --all-features -p pm-journal` to compile, lint and test the gated code.
It extends the release coverage of #13 (d12-f6/f8, closed for core) to feature-gated std I/O code.
Rejected: a fault-injection trait would have only one implementation (R12).

- P9a was delivered as two PRs (P9a1 and P9a2) so each stayed reviewable. R12 guides review and imposes no gate.
  - P9a1: LOCK, tmp-then-link segment create, orphan tmp discard, the kind table, append, commit, poison, synced_point, RecordedSync and LiveBound. open_live(Fresh) uses the empty-directory allow-list below. Its paired compile-fail doctests cover RecordedSync and the bounds. Its in-crate poison test covers write and fdatasync failures. Fault hooks arrive in P9c. A recorded bound returns Io(Unsupported) until P9a2.
    After LOCK and before cleanup, list the directory once. Only LOCK and seg-00000000000000000001.pmj.tmp may exist. Any other entry returns Refused{FreshNotEmpty} untouched. This listing is the empty-directory check. In create(), hard_link EEXIST is the only race detector. It is unreachable under LOCK after the listing. Rejected: a separate exists() pre-check.
  - P9a2: WriterId and the Committed issuer field (`Committed.writer`) land before the P10 release check. Writer::new is infallible. It takes a WriterId from a process-wide atomic counter with fetch_add. P9a2 also adds OperatorAck, OperatorAck::new, OpenError::{EmptyOperatorNote, BadOperatorNote} and the paired OperatorAck doctests. Reopen adds classify and Known, TailNeedsRecovery, segment fdatasync and directory fsync, the genesis-only check, UnknownEntry, MultiSegment, the tmp-link window and reopen tests. P9b1 is the first OperatorAck consumer.
- P9b1 (this PR) adds `open_acknowledged`, whole-segment backup and cut, and a durable `.note` before truncation. Under LOCK, each publish replaces its own stale tmp, syncs the new tmp, publishes with `hard_link`, fsyncs backup/, removes the tmp and fsyncs backup/ again. On EEXIST, verify the existing evidence or return `BackupExists`. On a non-collision publish error, `<final>.tmp` may remain until the next publish under LOCK replaces it or P9b2’s whole-directory cleanup removes it. For open_acknowledged, generation is fixed at 1, so a second cut at the same offset collides and returns `BackupExists` for different evidence. The Antirez F3/F4/F6 merge gates are `known_refused_passthrough_seqgap_tailtoolong`, `open_genesis_payload_run_id_mismatch` and `known_offset_boundary_refuses_past_end`. Mutation s09b stays equivalent. Gate: P9b2 merges before any crate depends on pm-journal; until then open_acknowledged has no production caller and an acked cut is reported only by OpenReport.cut.
- P9b2 adds backup name grammar and listing (UnknownEntry for invalid entries in backup/), whole-directory orphan backup tmp cleanup, ack validity, OpenReport.unacked_cuts, ack-aware generation, the pm-ctl ack action (.ack publication and .ack.bad-<k> quarantine), and the check_layers OperatorAck rule.
- P9c adds fault-inject enforcement, the --all-features CI checks, fault hooks and trace tests for cut ordering, failures and poison. open_reopen_fsync_trace checks sync ordering during Known reopen. poison_issues_no_further_io pins the no-further-I/O promise.
- P9d verifies the manifest and segment chain with incremental SHA-256.
- Slice B lands typed Prepared and Cancel appends before SendPermit (P10 / slice D, ours).

### Fixed-point types in pm-types (slice C)

pm-types owns the values that slices D, E and F persist and compare. It also owns
the empty `PlaceOrder` and `CancelOrder` markers promised by LOG_FORMAT.md (F52a).
The crate uses `#![no_std]`. It permits `extern crate alloc` and prefers stack
buffers. It has no third-party dependencies.

Units follow plan §2.5 (ours). `Price` counts pips in a u32 at 1e-4 (0.44 is
4400). Valid prices span 1..=9999 pips, or [0.0001, 0.9999]. `Price::new`
accepts raw pips. `Price::from_decimal_str`, `Intent::new` and `notional` each
reject pips outside this interval with `TypesError::OutOfRange`. Tick-specific
bounds stay in the venue layer. `Qty` counts positive share sizes in i64 micros at 1e-6 (5 is 5_000_000).
`Micros` counts signed cash in i64 micros at 1e-6. Arithmetic uses i128
intermediates. Workspace release overflow checks stay on.

Venue decimals enter through `from_decimal_str` and leave through `write_decimal`.
Later crates use the parsed values. For price and size, accept ASCII digits with
at most one point and at least one integer digit. Reject empty input, a lone or
leading point, multiple points, signs, exponents, whitespace and storage overflow.
Beyond four fractional digits for price or six for size, accept only zeros (ours).
Write into the caller's buffer and return the written str slice. A short buffer
returns an error. Parsing the output recovers every accepted value. Use no plus
sign or leading integer zeros. Keep one zero for a zero integer part. Drop
trailing fractional zeros and an empty point. Valid prices render as `0.0001`, `0.9999` or
`0.44`, for example. The demo size renders as `5`.

Notional is `pips * qty_micros / 10_000` in i128. Reject a nonzero remainder
(ours) or a quotient outside i64. Five shares at 0.44 cost 2_200_000 micros.
At 0.39 they cost 1_950_000 micros.

`RunId` and `IntentId` wrap nonzero u64 values. An `OrderKey` pairs a run with
a nonzero local counter (ours). One intent ID identifies exactly one `Intent`
and later exactly one `Prepared`. Later crates sign and persist it.
`InstrumentId` stores a venue-neutral unsigned integer in 32 big-endian bytes.
Adoption compares instrument, side, price and size. Parse instrument IDs as
unsigned decimal integers and write them without leading zeros. Reject zero
in every constructor and reject values above 2^256 − 1.

`UnixSeconds` counts whole seconds in a caller-supplied u64. The crate never
reads a clock or names `UNIX_EPOCH`. An intent requires an in-range price and a
positive size. `Gtd` requires positive expiration. `Fak` and `Fok` require zero
for their unused expiration (ours). The plan gates GTC on `allow_gtc`; slice C
adds no such option.

Fields are private. The signatures below show constructors, getters and decimal
conversion. Each small value derives Clone, Copy, Debug, Eq, PartialEq, Ord and
PartialOrd. TypesError needs only Clone, Copy, Debug, Eq and PartialEq. Return
one error variant per rejection class. Library code never panics, calls unwrap
or expect, or indexes external input.

```rust
pub struct Price(u32);
pub struct Qty(i64);
pub struct Micros(i64);
pub struct UnixSeconds(u64);
pub struct InstrumentId([u8; 32]);
pub struct IntentId(u64);
pub struct RunId(u64);
pub struct OrderKey(RunId, u64);
pub enum Side { Buy, Sell }
pub enum OrderType { Gtd, Fak, Fok }
pub struct Intent { /* private fields as in new */ }
pub enum PlaceOrder {}
pub enum CancelOrder {}
pub enum TypesError { Format, Precision, Overflow, OutOfRange, Zero, BadExpiration, BufferTooSmall }

// Associated signatures. Each method listed here is public.
impl Price { fn new(pips: u32) -> Self; fn pips(self) -> u32; }
impl Qty { fn new(micros: i64) -> Result<Self, TypesError>; fn micros(self) -> i64; }
impl Micros { fn new(micros: i64) -> Self; fn micros(self) -> i64; }
impl UnixSeconds { fn new(seconds: u64) -> Self; fn seconds(self) -> u64; }
impl InstrumentId {
    fn new(bytes: [u8; 32]) -> Result<Self, TypesError>;
    fn bytes(self) -> [u8; 32];
}
// Price, Qty and InstrumentId each expose these two methods:
pub fn from_decimal_str(input: &str) -> Result<Self, TypesError>;
pub fn write_decimal(self, buf: &mut [u8]) -> Result<&str, TypesError>;

impl RunId { fn new(id: u64) -> Result<Self, TypesError>; fn get(self) -> u64; }
impl IntentId { fn new(id: u64) -> Result<Self, TypesError>; fn get(self) -> u64; }
impl OrderKey {
    fn new(run: RunId, local_counter: u64) -> Result<Self, TypesError>;
    fn run(self) -> RunId; fn local_counter(self) -> u64;
}
impl Intent {
    fn new(id: IntentId, instrument: InstrumentId, side: Side, price: Price,
           size: Qty, order_type: OrderType, expiration: UnixSeconds) -> Result<Self, TypesError>;
    fn id(self) -> IntentId; fn instrument(self) -> InstrumentId; fn side(self) -> Side;
    fn price(self) -> Price; fn size(self) -> Qty; fn order_type(self) -> OrderType;
    fn expiration(self) -> UnixSeconds;
}
pub fn notional(price: Price, qty: Qty) -> Result<Micros, TypesError>;
```

Rejected: parsing through f32 or f64, storing decimal strings as values, and
venue identifiers (`token_id`, `asset_id`, `condition_id`). Rejected: a `Gtc`
variant, clock reads and I/O. Signing, hashing, OMS state, risk reservations and
permits belong to later crates.

The implementation commit adds these tests.

| Exact test name | Required observation |
|---|---|
| `price_qty_decimal_round_trip` | Accepted decimals write canonically, including inputs with only zeros beyond the scale. `0.44`, `5` and `0.39` round-trip. |
| `price_qty_reject_invalid_decimal` | Empty input, `.`, `+1`, `-1`, `0.44.1`, whitespace, exponents, nonzero excess digits and storage overflow return Err. Price strings `0`, `000.`, `1`, `1.0`, `1.0000`, `10` and `429496.7295` return `OutOfRange`. |
| `notional_demo_values_exact` | Five shares at 0.44 and 0.39 yield 2_200_000 and 1_950_000 micros respectively. |
| `notional_checks_range_and_precision` | Raw out-of-range prices and inexact products return typed errors. An exact product near the quantity limit yields the expected cash. |
| `intent_new_rejects_zero_and_bad_expiration` | `Price::new(0)`, `10000` and `u32::MAX` pips return `OutOfRange`. 1 and 9999 pips are accepted. Zero size, zero Gtd expiration and positive Fak or Fok expiration return Err. A Gtd Buy of 5 at 0.44 with positive expiration returns Ok. Its getters return the inputs. |
| `instrument_id_decimal_round_trip` | A nonzero decimal yields the expected 32 big-endian bytes and canonical decimal. Zero and values above 2^256 − 1 return Err. |
| `order_key_and_ids_reject_zero` | `RunId::new(0)`, `IntentId::new(0)` and `OrderKey::new(run, 0)` return Err. Nonzero inputs construct values equal to themselves. |

### Slice D: pm-oms, pm-risk and pm-ledger

**Scope (ours).** These three pure-core crates depend only on pm-types.
They cover the money path for S5, S3, S4, K0–K5 and operator release.
The caller passes time as UnixSeconds and supplies explicit utc_ns and mono_ns
at append. Core has no clock, I/O or floats. Replay never sends.
WS, tick-size rules, a pm-sign crate and a mock are outside this slice.

**One intent, one Prepared (B1).** Record the same IntentId in Intent and
Prepared. The engine consults the replayed intent index before building an
order. An existing Prepared returns the existing record. That path cannot
reach the signer or generate a salt, timestamp or hash. Deduplicate equivalent
strategy emissions while Unknown, UnknownHeld, Ack, Live, PartiallyFilled or
either cancel state exists. The engine/signer signs exactly once at Prepared
construction on the core boundary. OMS refuses a second prepare for the id.
On reopen verify the persisted hash from the persisted signed fields before
lookup. F/G check the same fixture against a py-clob-client-v2 golden vector.
Use signatureType 0 with a throwaway test key. Whether the server returns the
client hash as orderID remains unverified live (OI-1). A miss keeps the hold.

**Assumptions about B.** The local constructor is
`Prepared::new(signed_order, expiration, order_type, intent_id: Vec<u8>, order_hash, sig_sha256)`,
with getters for those fields. Use one canonical encoding of the IntentId in
both records. The payload stores signed bytes, expiration and orderType
separately. Expiration is outside the V2 hash.
`Writer::append_prepared(utc_ns, mono_ns, prepared: Prepared)` and
`append_cancel(utc_ns, mono_ns, cancel: Cancel)` return
`Result<u64, JournalError>`. DuplicateIntent covers buffered appends and reopen.
Cancel carries Target::OrderHash([u8; 32]) or Target::OrderId(String) and
optional request bytes. Generic append rejects kinds 3 and 8.

**Signing inputs and amounts (ours).** The signer takes the price only from
`Intent::price` or `Price::from_decimal_str`, the two paths that already
enforce 1..=9999 pips. It must never read `Price::new(pips).pips()`.
`Price::new` stays a raw constructor and is not a signing input.
Before signing, slice F calls `price_on_market_tick(price, tick)` with the
market's tick. Both inputs must be valid prices and the price must be an
integer multiple of the tick. `Intent::new` and `maker_taker_amounts` reject
sizes off the 0.01-share grid with Precision, without rounding. Fill quantities
retain micro-share precision. A remainder below 0.01 share (fewer than 10_000
share-micros, e.g. the 80 left after selling 8.13 of an 8.13008 fill) is dust
that cannot be sold (py-clob-client-v2 also rounds size down to two decimals)
and clears at redemption outside the order path, so G’s flat check must allow
fewer than 10_000 share-micros.
Limit amounts follow the exact documented integer rule behind
`OrderBuilder.get_order_amounts` (py-clob-client-v2 1.0.2). BUY maker is
size × price in collateral micros and taker is size in share micros. SELL
reverses these amounts. Antirez's #28 review notes that official-rule
Decimal amounts already matched the integer formula 6000/6000 times.
The official float helpers disagreed on about 7% of cases.
The implementation PR tests V2 rows of
`docs/evidence/m0/signing_hmac_vectors.json` (produced from
`OrderBuilder.get_order_amounts` at size 10, price 0.55, tick 0.01; see
`docs/evidence/m0/scripts/generate_signing_vectors.py`). Skip the four
legacy `version=1` vectors. The slice stays on `signatureType` 0 with a
throwaway test key.

**Commit order (ours, B5).** At B append Intent, RiskDecision (the
reservation), then Prepared in one round. Commit and fsync the round before
releasing a permit or sending. Recovery folds only complete money rounds.
A surviving prefix without its Prepared cannot establish an intent or hold.
The separate pre-B risk commit in the general LOG_FORMAT recovery table is
unreachable here. At C append HttpExchange (raw reply or timeout), then
OrderUpdate and, for a booked fill, Trade. Commit and fsync before applying.
If only HttpExchange survives at C, classify the recorded reply and finish its
missing facts once before booking.
For cancel, append_cancel and commit before sending. Record HttpExchange,
then apply the journaled GET or trade evidence. For operator release, commit
Control with the order hash and operator reason before releasing the hold.
Fold each committed command once. A kill before commit leaves the hold intact.
A kill after commit replays the release even if in-memory apply never finished.
Rejected: releasing before journaling, or keeping a reservation or ledger file
that can disagree with the journal.

**Order transitions (ours).** Inputs below are committed facts. Check the
instrument, side, price and original size on every GET hit for the hash.
A fill is a Trade fact. The state describes the order. Python UNKNOWN, OPEN,
FILLED and CANCELED describe order observations. REJECTED and ABSENT alone
give no proof that an ambiguous send left the book.

| From | Evidence | Next state and money effect |
|---|---|---|
| No order | B committed | Unknown. Hold the reservation. Query by hash. Never re-POST or re-sign. |
| Unknown | Classified POST live/delayed from HttpExchange and OrderUpdate | Ack. Accepted and resting with zero matched. Hold. |
| Unknown or UnknownHeld | Definitive GET live/open, zero matched, fields agree | Live. Adopt the resting order. Same hold as Ack. GET supplies the missing local reply in S5c/S5d. |
| Unknown or UnknownHeld | GET hash hit with different instrument, side, price or size | Alarm. Keep the current state and hold. Do not adopt. |
| Any active state | GET 404 (including user-scoped 404), 200-null, empty, garbage or INVALID | Keep the current state. Query again by hash. Keep the hold. |
| Unknown | Queries exhausted at expiration plus caller-supplied margin, using caller time | Commit a BoundExhausted OrderUpdate. Enter UnknownHeld and raise P1. Block new risk on the key/market. Replay restores the hold after another SIGKILL. |
| UnknownHeld | Further inconclusive evidence or expiry | Stay UnknownHeld. No automatic release or resend. |
| UnknownHeld | Committed operator release | Enter terminal Released. Close the local hold once and retain the Prepared index. This makes no exchange cancellation claim. |
| Unknown, UnknownHeld, Ack, Live or PartiallyFilled | Definitive partial fill, including GET adoption | PartiallyFilled. Order rests with 0 < size_matched < size. Book only the new fill and hold the balance. |
| Unknown (classified POST or GET), UnknownHeld (definitive GET), Ack, Live or PartiallyFilled | Full fill | Matched. Book the remaining fill and consume the reservation. Terminal here. Wire MATCHED carries no chain settlement proof (P3-4). |
| Any active state | Definitive GET canceled | Canceled. Book any newly matched quantity first. Release only the unfilled remainder, original size minus size_matched. Terminal. |
| Ack, Live, PartiallyFilled or CancelUnknown | Committed Cancel | CancelInFlight. Cancel may have been sent. Keep the outstanding hold. Retrying a cancel never authorizes a new place POST or releases funds. |
| CancelInFlight | Cancel ack alone, or partial trade during cancel | Remain CancelInFlight. Book any fill once. Hold the rest pending definitive evidence. |
| CancelInFlight or CancelUnknown | Full fill then cancel-already-matched | Matched. Book the fill once. Spent risk stays consumed. |
| CancelInFlight | Lost cancel reply | CancelUnknown. Query by hash. A second cancel gives no release. |
| CancelUnknown | Agreeing GET LIVE | Live. Keep the hold. |
| CancelUnknown | Partial or inconclusive evidence | Stay CancelUnknown. Book any new fill once and keep the remaining hold. |
| Ack, Live, PartiallyFilled or CancelInFlight | Agreeing GET LIVE | Keep the current state and hold. |
| No order | Adopted | Return UnknownOrder. |
| No order | Inconclusive | Keep None. |
| Matched, Canceled or Released | Adopted or Inconclusive | Keep the current state. |
| Released | PreparedCommitted | Reject duplicate preparation with InvalidTransition. |
| Released | Any other event | Stay Released. No further credit. |
| Any | Missing from lagging open-order list | No transition, release or resend. F owns S3 lookup policy. |

A journaled GET LIVE for a hash with no Prepared returns UnknownOrder because
the exchange order lacks a local reservation. Replay skips stale GET LIVE,
404 and 200-null observations against terminal orders
without aborting or sending a request.

**SendPermit (P10, ours).** Slice D2 implements P10 in pm-journal without changing B's
record layout. At preparation and append, pm-journal (stdio) borrows the live
pm-risk reservation, checks its intent and exact remaining hold, and verifies
side, EOA signature type 0 and official pm-oms maker/taker amounts against the
signed envelope. The stdio layer may depend on both core crates, which stay free of I/O.
The sender/HTTP adapter must accept only a SendPermit and must never retry the
`Vec<u8>` returned by `into_request`. Today the caller supplies the signed bytes
and can retain a copy. pm-sign should produce an opaque signed value for
`from_intent`. The journal deduplicates by IntentId and order_hash. Slice F
must deduplicate re-emission of equivalent intents under new IntentIds (B1.3).
`Prepared::from_intent` takes the order type and expiration from
the intent and checks them against the signed envelope. A mismatch is rejected
before append can issue a Pending. Append wraps the sequence and exact request
in a process-local Pending<PlaceOrder> or Pending<CancelOrder>.
Writer::outbox creates a typed outbox for that writer. Queue consumes Pending.
Outbox::release(&Committed) checks writer identity before touching the queue,
removes entries in the proof's seq range and mints permits for those entries.
A failed commit cannot mint a permit. SendPermit has private fields, no public
constructor from bytes or seq, and neither Clone nor Copy. into_request(self)
consumes the permit. Replay never sends (P3-2).
#34 landed a durable `PlacementHold` after auto-cuts of a torn or all-zero tail
(`query_placement_hold` / `release_placement_hold`). Wiring `Outbox::release`
to take that hold (and operator-acknowledged cuts, `OpenReport.cut.is_some()`)
is a separate follow-up after this PR. Until then the signature stays
`release(&Committed)` and this slice does not refuse a permit on a live hold.
When wired, release will return an error and mint no `SendPermit` while the
hold is set. Only a journaled operator release will clear the hold.
Reconcile GETs bypass `Outbox::release` and are unaffected.

The compile_fail doctests cover permit_literal, permit_constructor,
permit_struct_update, permit_clone, permit_reuse and permit_from_replay.
The submit_missing_permit cases show that sending requires a permit.

**Risk and ledger (ours).** A BUY reserves cash equal to the exact limit notional. A SELL
reserves shares equal to the intent size. Apply spends and return balances in
the reserved unit. Reservation and RiskDecision are move-only. Release consumes
the reservation. Canceled and OperatorCommand return the remaining hold.
Spend the booked fills first. If price improvement leaves a residual, return it
with Returned before treating the order as Matched. A Matched release requires
zero held and returns the intact reservation in ResidualHold on failure.
Fold committed records in seq order. Use cumulative matched quantity to
deduplicate trade and GET evidence for the same fill. Only Trade changes balances.
Book the venue's integer collateral and shares directly. For BUY subtract
collateral and add shares. For SELL reverse the directions.
`docs/evidence/m0/protocol_samples.md` specifies makerAmount and takerAmount
in integer 1e-6 token units.
Check both balances before applying either. This slice needs one instrument.
Qty::new requires a positive amount. Represent flat by an absent position
row. `Ledger::new` rejects negative opening cash. Materialize inventory on the
first booked buy and clear it when a sell returns the position to flat.

**Public signatures (ours, design only).** Struct fields are private. Rust
paths below group the proposed methods by owner. Constructors return Result.
The caller folds records per intent and instrument and supplies only newly
booked fill deltas. Operator release retains Some(Released).

```rust
// pm-oms
enum OrderState { Unknown, UnknownHeld, Ack, Live, PartiallyFilled, Matched,
                  Canceled, CancelInFlight, CancelUnknown, Released }
enum OrderEvent { PreparedCommitted, PlaceAccepted, Adopted, Partial(Qty), Full(Qty),
                  Canceled(Option<Qty>), Inconclusive, BoundExhausted,
                  CancelCommitted, CancelReplyLost, OperatorReleased }
fn apply(state: Option<OrderState>, event: OrderEvent) -> Result<Option<OrderState>, TypesError>;

// pm-risk
enum RiskDecision { Reserved(Reservation), Rejected(TypesError) }
enum Hold { Cash(Micros), Shares(Option<Qty>) } // None means zero shares
struct Reservation { intent: IntentId, held: Hold }
enum ReleaseError { ResidualHold(Reservation) }
enum ReleaseReason { Canceled, Matched, OperatorCommand, Returned }
fn reserve(intent: &Intent) -> RiskDecision;
Reservation::apply(&mut self, spent: Hold) -> Result<(), TypesError>;
Reservation::release(self, reason: ReleaseReason) -> Result<Hold, ReleaseError>;

// pm-ledger
struct Ledger { cash: Micros, inventory: Option<Qty> }
Ledger::new(cash: Micros) -> Result<Self, TypesError>;
Ledger::apply(&mut self, side: Side, collateral: Micros, shares: Qty) -> Result<(), TypesError>;
Ledger::cash(&self) -> Micros;
Ledger::inventory(&self) -> Option<Qty>;

// pm-types
fn price_on_market_tick(price: Price, tick: Price) -> Result<(), TypesError>;

// engine/signer boundary (validated price only)
fn maker_taker_amounts(side: Side, price: Price, qty: Qty) -> Result<(Micros, Micros), TypesError>;

// pm-journal, Slice D2 (P10)
struct Pending<T> { /* private */ }
struct SendPermit<T> { /* private */ }
struct Outbox<T> { /* private */ }
Writer::append_prepared(&mut self, utc_ns: u64, mono_ns: u64, prepared: Prepared, reservation: &Reservation)
    -> Result<Pending<PlaceOrder>, JournalError>;
Writer::append_cancel(&mut self, utc_ns: u64, mono_ns: u64, cancel: Cancel)
    -> Result<Pending<CancelOrder>, JournalError>;
Writer::outbox<T>(&self) -> Outbox<T>;
Outbox<T>::queue(&mut self, p: Pending<T>) -> Result<(), QueueError>;
Outbox<T>::release(&mut self, c: &Committed) -> Result<Vec<SendPermit<T>>, ReleaseError>;
SendPermit<T>::into_request(self) -> (u64, Digest, Claim<T>, Vec<u8>);
```

**Scenario and crash checks (ours).** D specifies the fold. F exercises
recovery and lookup. G kills at controlled boundaries and compares replay
with hard-coded balances and the independent venue state file. Count POST
attempts and accepted orders per intent in the independent log. Both are at most one.

| Rule | Scenario | Expected F/G evidence |
|---|---|---|
| One Prepared and at most one place POST per intent | S5c/S5d | Exactly one POST across restart, including delayed acceptance. At least three early misses in S5c. Adopt by hash when visible. Hold $2.20 for 5 @ 0.44. |
| Bounded misses and mismatched GET | S5/S5e | Mismatch alarms without adoption. Exhaustion holds $2.20 in UnknownHeld with P1 through another kill. |
| Lookup by hash despite list lag | S3 | F queries by hash. G proves no extra POST and $2.20 held until flat or filled. |
| Fill wins over cancel | S4 | 5 @ 0.39 consumes $1.95. BUY cash delta −1_950_000 Micros, inventory delta +5 shares (5_000_000 quantity micros). Lost cancel reply holds pending GET. |
| Maker/taker amounts follow the documented integer rule | D unit test | V2 rows in `docs/evidence/m0/signing_hmac_vectors.json` agree for BUY and SELL. Price comes from Intent or `from_decimal_str`. |
| Before B commit | K0 | No money record, no reservation, zero POST. |
| After B fsync, before send | K1 / operator row | Zero POST. Unknown, held, no re-sign or new Prepared. Persistent 404 reaches UnknownHeld. Kill mid-command. F/G verify one journaled operator release and one credit. |
| During send | K2 / S5 | Unknown after restart. GET 404, reservation held, never re-signed, no new Prepared. At most one POST attempt. |
| After send, before the reply is persisted | K3 / S5 | Unknown. GET adopts if the order is visible, otherwise holds. At most one POST. |
| After the reply, before the ack record is durable | K4 / S5 | Same as K3. |
| After the ack record, before derived state is used | K5 | Replay equals the no-kill path. Order state, reservation and ledger come from the journal. |

Rejected: Gtc, S6 Void, settlement reversal, treating MATCHED as settled,
re-signing, a second Prepared for one intent, minting a permit from replay,
list lag as proof of absence, sharing trader hash code with the mock, live
keys and clocks in core. A cancel ack, 404, 200-null, INVALID or expiry alone
never releases risk.

### Localhost mock exchange in pm-mock-exchange (slice E)

The mock owns venue truth in a separate process. Killing the trader leaves the
venue running. Restarting the mock reloads live, canceled and matched orders.
The test crate depends on none of pm-journal, pm-codec or pm-types.

**Process and durability.** Run `pm-mock-exchange --bind 127.0.0.1:0 --state PATH --log PATH`
with optional `--chain-id ID` and `--exchange ADDRESS`. Bind only to 127.0.0.1.
Port zero requests an ephemeral port. Print the actual `127.0.0.1:PORT` on one
stdout line for tests and demo_crash.sh. Use std::net::TcpListener, a minimal
HTTP/1.1 parser and a JSON codec for the specified shapes.

Set `--idle-timeout-ms` and `--read-timeout-ms` on every accepted connection.
Both default to 2000. Idle bounds the complete header and read bounds the body.
Log a timeout, drop the connection and continue the serial accept loop.

Before binding, take a non-blocking exclusive flock on the sibling `<state>.lock` file and hold it until exit.
Use `--init` for first creation. Write a valid empty v2 snapshot with the magic
header, zero posts and the trailer. A sibling `.initialized` marker prevents a second initialization if the snapshot disappears.
Refuse startup if initialized state is missing.
Write replacements to a temporary file, fsync it, rename it over the snapshot
and fsync the parent directory before replying.

The TSV snapshot starts with `pm-mock-exchange-v2`. The `posts` count includes
every POST /order attempt, including rejected requests. Order rows hold accepted
orders keyed by the mock's digest. Book rows count LIVE, CANCELED and MATCHED orders by
(asset, side, price, size). Price and size use six decimal places.
Values that differ beyond this precision can share a key and raise a false duplicate alarm.
The
`end <order_count> <checksum>` trailer covers every preceding byte with Keccak-256.
The trailer is a checksum, not a MAC. A deliberately recomputed trailer can admit a consistent forgery.
Reload recomputes each digest using the process domain and checks the book counts.
Refuse a bad header, truncation, count or checksum mismatch, duplicate row,
unknown status, changed salt or amount, or a status bit flip with a stale trailer.

Append and fsync a TSV `ATTEMPT` (method, path, intent) before `api::handle`.
Append and fsync an `OUTCOME` (method, path, intent, hash, HTTP status) before
the HTTP reply. Build each line in one buffer, call `write_all` once, then
`sync_all` so a SIGKILL between formatting operations cannot join partial lines.
Use `-` for missing values. `X-Pm-Intent` is a debug label only. The demo
asserts total POST attempts per scenario from venue state, independent of trader
headers. It asserts zero POST ATTEMPT or OUTCOME lines with intent `-` to check
that the trader sent the label. It compares accepted snapshot hashes with
successful POST OUTCOME lines grouped by hash in the default scenario.
On Linux, run `scripts/trace_mock_fsync.sh` to check the POST and DELETE syscall
sequence from ATTEMPT through snapshot replacement and OUTCOME to the first send.

**E1 HTTP contract.** All routes require `POLY-API-KEY: pm-mock-test-credential`.
A missing or incorrect credential returns 401. E1 uses no L2 HMAC.
The routes follow py-clob-client-v2 endpoints.py and order_to_json_v2.

- `POST /order` accepts the V2 envelope shown below. Hash the signed fields and
  persist expiration with the order. Return 200 with
  `{"success":true,"orderID":"<hash>","status":"live"}`. Repeated signed bytes
  return 400 with `order {id} is invalid. Duplicated.`. Malformed requests and
  signatureType other than 0 (EOA) return 400. The mock requires a string
  `signature` and accepts a dummy value. It does not verify signatures or check
  maker == signer for sigType 0. These omissions suit the double-send oracle.
  Signing the wrong digest remains a live trading risk.

  ```json
  {"order":{"salt":479249096354,"maker":"0x...","signer":"0x...","tokenId":"1234","makerAmount":"100000000","takerAmount":"50000000","side":"BUY","expiration":"0","signatureType":0,"timestamp":"1710000000000","metadata":"0x...","builder":"0x...","signature":"0x..."},"owner":"...","orderType":"GTC"}
  ```

- `GET /data/order/{hash}` returns 200 with an OpenOrder for LIVE, CANCELED and
  MATCHED. An absent order returns 404 with `{"error":"Order not found"}`.
  A malformed id returns 400. OpenOrder contains id, status, asset_id, side
  (BUY or SELL), price, original_size, size_matched, expiration and owner.
  Store integer maker/taker amounts. Format price and sizes as decimal strings
  using integer arithmetic.
- `GET /data/orders` returns exactly the LIVE orders in
  `{"data":[...],"next_cursor":"LTE="}`.
- `DELETE /order` accepts `{"orderID":"<hash>"}`. Change LIVE to CANCELED and
  sync the snapshot before returning 200 with `{"canceled":["<hash>"],"not_canceled":{}}`.
  A repeat cancel, MATCHED or other non-LIVE order returns 200 with
  `{"canceled":[],"not_canceled":{"<hash>":"already canceled or matched"}}`.
  See Cancel (L2) in [the protocol samples](docs/evidence/m0/protocol_samples.md). An absent order
  returns 404 with `{"error":"Order not found"}`.

**Independent V2 hash.** The V2 signed type has been live since 2026-04-28.

```text
Order(uint256 salt,address maker,address signer,uint256 tokenId,uint256 makerAmount,uint256 takerAmount,uint8 side,uint8 signatureType,uint256 timestamp,bytes32 metadata,bytes32 builder)
ORDER_TYPEHASH = 0xbb86318a2138f5fa8ae32fbe8e659f8fcf13cc6ae4014a707893055433818589
structHash = keccak256(abi.encode(ORDER_TYPEHASH, salt, maker, signer, tokenId, makerAmount, takerAmount, side, signatureType, timestamp, metadata, builder))
digest = keccak256(0x19 || 0x01 || domainSeparator || structHash)
```

ORDER_TYPEHASH matches ctf-exchange-v2 Structs.sol. Exclude expiration, nonce,
feeRateBps and taker. Changing expiration preserves the digest. The hasher
accepts other signatureType values for vector checks. The mock owns the
EIP-712 encoding independently of future pm-sign. Both order and domain use
Ethereum Keccak-256. The domain type is
`EIP712Domain(string name,string version,uint256 chainId,address verifyingContract)`.
Use name `Polymarket CTF Exchange` and version `2`. Default to Polygon chainId
137 and exchange_v2 `0xE111180000d2663C0091e4f400237545B87B996B`. Select Amoy with `--chain-id 80002`.

The hash test reads the [official M0 signing vectors](docs/evidence/m0/signing_hmac_vectors.json)
at runtime. Antirez independently reproduced all eight V2 vectors from
py-clob-client-v2 1.0.2. The test skips the four legacy V1 entries.
`v2_buy_normal` and `v2_buy_normal_exp` share a digest because expiration
is absent from the V2 signed struct. The venue tests use the normal BUY on
chain 137 and select the binary's domain with `--chain-id 137`.

**OI-1.** The documented relationship between the live server orderID and the
client hash has no live verification. The mock returns orderID = hash. A live
check requires explicit user approval and is outside this slice.

**E2 fault knobs.** The existing mock process provides one behaviour for the
crash-recovery demo: deterministic faults for S5/S3/S4 and the delayed-visibility,
user-scoped and INVALID rows. Select knobs with CLI flags on `pm-mock-exchange`.
All flags default to off or unset. E1 tests must pass without new flags.

- `--drop-reply` drops only a 200 from POST or DELETE /order. After persistence,
  fsync a DROPPED record with the same fields as OUTCOME and close the socket.
  The status field records the handler result. Errors reach the client.
- `--list-lag SECS` takes an unsigned count of seconds from configuration.
  `GET /data/orders` omits LIVE orders accepted less than SECS ago.
  `GET /data/order/{hash}` already shows them. Persist the accept time so lag
  survives a mock restart. `POST /pm-control/catch-up` makes every currently
  lagged order visible immediately. Tests use this route without wall-clock sleeps.
- `--fill-during-cancel` fully matches a LIVE order on `DELETE /order`.
  Set the status to MATCHED and `size_matched` to the full order size (taker amount for BUY, maker amount for SELL), then persist.
  Follow the existing MATCHED cancel path, leaving MATCHED and returning 200.
  GET-by-hash shows MATCHED and the full matched size. An already MATCHED order
  receives no second fill.
- `--fill-during-cancel-partial` fills half the same integer size, rounded down,
  and cancels the remainder. Persist CANCELED and the matched size before
  returning the ID in `canceled`. Subsequent cancels leave the row unchanged.
  The full and partial fill flags are mutually exclusive.
- `--get-null` returns HTTP 200 with a JSON `null` body on GET-by-hash for an
  existing order. Absent IDs still return 404.
- `--s5c 404` or `--s5c null` hides an accepted order on the first GET-by-hash.
  Return 404 or HTTP 200 with JSON `null`, respectively. The next GET for that
  hash returns the real OpenOrder. Track the first GET per hash in memory.
  A mock restart may hide the order once more. List lag is independent.
- `--s5d` persists the accepted POST as PENDING before the client is done.
  PENDING survives a mock restart. GET-by-hash returns 404 and the list omits
  the order. Only `POST /pm-control/apply-pending` promotes PENDING rows to LIVE.
  The harness calls it after the trader restarts. The initial POST returns
  `{"success":true,"status":"pending"}` and its log includes the hash.
- `--user-scoped-404` checks `X-Pm-Owner` against the stored `owner` after
  authenticating the fixed credential. A missing or mismatched owner header
  gets 404 `{"error":"Order not found"}` on GET-by-hash and DELETE /order. The list omits that
  order. The order stays in the snapshot. A wrong `POLY-API-KEY` still gets 401.
- `--invalid-status` persists an INVALID row and returns HTTP 400 with
  `{"errorMsg":"MARKET_NOT_READY"}`. The rejection
  follows the classified HTTP 400 outcome in `docs/evidence/m0/order_state_table.md`
  §1.3, referenced by `protocol_samples.md`. The rejection table in
  `docs/RUST_REBUILD_PLAN.md` classifies `MARKET_NOT_READY` as rejected.
  GET-by-hash returns 200 with `"status":"INVALID"`. The LIVE list omits them.
  Cancel follows the MATCHED no-op path, leaving INVALID and returning 200.
- `--hold-until PATH` holds only a 200 from POST or DELETE /order. The accept
  loop processes requests serially, so a control call queues behind the
  mutation and its durable OUTCOME. Once that work finishes, a separate writer
  waits for PATH while the accept loop serves reads and control calls. Only
  creating the gate releases the held reply. `--drop-reply` takes precedence.

**Control routes.** `POST /pm-control/*` routes exist only on the mock's
loopback listener and require the same `POLY-API-KEY`. Success returns 200
with `{}`. Unknown control paths return 404. Control routes are never held,
dropped or lagged.

**Snapshot and implementation bounds.** The `pm-mock-exchange-v2` snapshot includes the PENDING status token and an optional trailing
accept-time column for list lag. New rows append quoted order type and market after accept-time.
Older rows read back with empty strings for the new fields. Exact and list reads return the maker
address, order type and market, using a fixed mock condition ID (`0x` followed by 64 zeros) as market when a new POST omits the envelope market. The checksum covers these columns. Order rows record acceptance, including PENDING and INVALID. The book represents visible economics and excludes both statuses. The posts counter includes every POST /order attempt. A missing or empty accept-time means the order is already
visible. A corrupt or unknown status still refuses to open the snapshot.
The mock never starts empty on that error.

Keep added production lines well under roughly 600. Aim much smaller with a
knobs module, a little state, CLI flags and hooks in the API and binary. If the
implementation would clearly exceed that bound, stop and report the count.
Keep E2 as one behaviour. Add no crate or third-party dependency. Use no serde,
hyper or tokio. Keep the default panic strategy and workspace clippy denies.
The implementation commit adds one test for each knob. OI-1 stays open. S6 Void
policy remains undecided and out of scope. WS stalls (S9) are also out of scope.

**Later, not in E1.** Add `GET /data/orders?next_cursor=…` (query strings return 404 today)
and OpenOrder fields `outcome` and `created_at`.

## 4. Toolchain and release profile

The workspace rust-toolchain.toml pins stable 1.93.0 (ours), already installed
on the dev host. It meets the plan 3.2 minimum of 1.88. A dated nightly is
open, decided in the fuzz-target PR, when there is a target to run.

Set release overflow-checks = true so arithmetic bugs fail in production too.
Keep the default panic strategy, unwind. The panic hook writes crash evidence
at the point of failure (plan 0.5, principle 5).

## 5. CI and evidence

scripts/ci.sh runs the following checks from the workspace. A failure
stays visible so the reviewer's independent run tests the same claim.

First run `scripts/check_tracked_target.sh`. CI runs each venue-word and design-comment
self-test immediately before the corresponding check, then runs `scripts/count_lines.sh`
on every invocation. After the tool version checks:

1. `cargo fmt --check` detects formatting drift.
2. `cargo clippy --all-targets -- -D warnings` checks tests and other targets too.
   Core purity, production checks and layer probes follow Clippy.
3. `cargo test` exercises the workspace.
4. `cargo deny check` covers licenses, bans and sources. Include advisories
   when the network allows the database check. State when it was unavailable.
5. Check R2 against ≤16 direct and ≤100 transitive (ours). The release count
   uses the plan 3.2 command verbatim.

```sh
cargo tree -p pm-engine -p pm-ctl -p pm-kill -p pm-recorder -e normal --target x86_64-unknown-linux-gnu --prefix none | sed 's/ (\*)//' | sort -u | wc -l
```

6. Require empty output from `cargo tree -i aws-lc-rs` because ring must be
   the sole TLS provider. A failure to resolve the workspace cannot prove absence.

The four-root measurement becomes executable when those packages exist.
Report missing roots explicitly. See [the ledger](DEPS.md) for the direct
definition, count interpretation and exception process.

GitHub Actions uses free-tier ubuntu-latest and invokes only ci.sh after
checkout. One entry point prevents local and hosted checks from drifting.
Attach dev-host ci.sh output to each PR once the script exists.
CI never auto-retries. R13 treats an intermittent failure as P1 (ours)
because a green retry discards the evidence of the first failure.

## 6. Errors, invariants and panic

Use Result for external input because a bad reply is an expected failure mode.
Where the order outcome is ambiguous, preserve Unknown for reconciliation.
Check input shape and range before use so malformed input cannot take down the writer.

Every workspace member inherits the workspace lints. CI checks each member manifest.
In pm-types, pm-codec and pm-journal, the S1 Clippy rules cover unwrap, expect,
indexing, string slicing, explicit panics, unreachable and unfinished code,
arithmetic side effects and lossy conversions. The method bans also cover
unchecked splits, copies, swaps, slice rotations, vector splits and splices, other vector edits,
forward and reverse chunks, windows, iterator steps and
reductions, and integer powers, absolute values, Euclidean and wrapping division
and remainder. The journal also bans process abort and resuming an unwind.
The list is best-effort. Reviewers should ask “new panicking std API?”
Use checked access and checked shifts for variable counts (`checked_shl` and
`checked_shr`). Use `wrapping_shl` to mask the count without panicking, integer
`rotate_*` for rotations, or `to_be_bytes` for big-endian encoding. The ban on
`slice::rotate_*` applies to slice rotations. In the dev build, CI rejects variable shifts even
inside loops or with a mask such as `a << (n & 31)`. There is no local allow.
An exception requires a reviewer-approved edit of `check_production.py`.

Production code must return errors for malformed input and invalid frame lengths.
The three crates ban `assert!`, `assert_eq!`, `assert_ne!` and `debug_assert!`
in production, and deny `panic_in_result_fn`. CI forbids local overrides of these
protections in production builds. Tests may allow the lints locally.

The panic hook records the SHAs, last sequence, nonterminal orders and state
digest. Exclude secrets because reports persist after the process exits.

Any journal write or fsync error is fatal (2.2). Never retry on the same fd.
After Poisoned, exit nonzero and recover on restart. Never reopen in-process because
page-cache contents after failed writeback are unreliable.
A failed commit cannot mint Committed or a SendPermit because its durability
is unknown. Recovery treats nonterminal orders as Unknown, looks them up,
cancels and permits only risk reduction until approved to resume.

## 7. Size and comments

Every .rs file starts with a //! comment giving its job, why it exists, its
guarantees, failure behaviour and rejected alternatives. R1 makes the design
reviewable at the point of change. Remove commented-out code and number TODOs
so unfinished work can be traced. `scripts/check_design_comments.sh` checks the first
non-empty line for `//!`, requires ticket numbers on TODO and FIXME, and detects
commented-out Rust statements in tracked and non-ignored untracked Rust files
under `crates/`, excluding UI tests (`tests/ui/`).

R12 is a review hint, not a gate. `scripts/count_lines.sh` prints production
and test line counts from the merge base with `origin/main` (or a supplied
ref) through the working tree and always exits 0. Test lines include code
under any directory named `tests`, code in inline Rust modules opened by a
standalone `#[cfg(test)]` followed by `mod x {`, and nonblank fenced doctest
lines in `///` and `//!`. Inline module tracking falls back to production
when it loses track. Markdown and Cargo.lock are excluded. Outside doctest
fences, blank lines and lines prefixed with `//`, `//!` or `#` after
whitespace are skipped. All other code counts once as production.

Split PRs by complete behaviour and include each implementation's tests in
the same PR. Reviewers judge size. `ci.sh` now rejects `#[rustfmt::skip]` in `*.rs`. Fmt, clippy,
deny and tests still gate.
Explain files above 1,000 code lines or functions above 100 (both ours) in
their design comments so a reviewer can judge the cost of keeping them whole.

Require two real implementations (ours) before adding a trait or generic.
The recorded exception is SendPermit<T> with PlaceOrder and CancelOrder markers.
The type distinction prevents spending a committed permit on the wrong operation.

## 8. Persistent host paths

| Host path | Use and reason |
|---|---|
| /var/lib/pm/ | Persistent state root so emergency state survives a reboot. |
| /var/lib/pm/journal/ | Engine segments and manifest. Naming the directory makes the mount check testable. |
| /var/lib/pm/STOP | Durable latch, in the same filesystem as the journal. |

pm-ctl check compares st_dev for STOP's parent directory and the journal
directory. Refuse if they differ. Checking the parent works before STOP exists.
Tests use a temporary directory instead of /var/lib/pm/ to isolate host state.
The ignored names in section 2 apply only inside the repository.

## 9. Emergency-stop latch

Write the latch through a temporary file, rename and fsync its directory so
restart observes the stop. Before opening the journal, loading credentials or
binding the socket, pm-engine checks STOP. PostOrder checks again after taking
its permit and before writing to the socket to fence an already prepared send.
Only pm-ctl clear-stop with an approval ID clears the latch.

If a full filesystem prevents writing STOP, pm-kill still cancels orders.
Take the exit-2 / INCOMPLETE STOP branch (plan 2.4 step 4) because the fence
cannot be certified. F84 hardening and its failure tests belong to M2.

Deployment note alongside WatchdogSec: leave WatchdogSec unset so SIGSTOP
does not trigger a watchdog restart. When STOP exists at startup, pm-engine
exits with dedicated status 78 (ours, EX_CONFIG-like). Pair Restart=on-failure
with RestartPreventExitStatus=78 so the persistent latch cannot cause a loop.
P13 CONTROL.md specifies the full control protocol and deployment behaviour.

## 10. Clock bounds

Use the upper bound from pm-clock by default (L500). For FencePassed, use
the lower bound (2.1 F72a, L296). Apply that exception to any safety check
that needs proof time is already past a threshold. If the earliest possible
time is past it, uncertainty cannot invalidate the decision.

Every Decision carries a bound field, upper or lower, identifying the bound
used so replay and review can explain the comparison. P3 LOG_FORMAT.md owns
the record field. The cancel-ack comparison in condition A(ii) uses the upper bound (section 11).

## 11. Review backlog and acceptance

### Terminal orders (F82)

Book a first-seen trade once. For Void it proves the order existed. Apply
L260 immediately: move to Unknown and raise P1. Return to Open only on gate
G positive lookup evidence. An off-book lookup yields Filled if size_matched
equals original_size, otherwise Cancelled with fills. L413 points to 8.5 F82
so the generic terminal row cannot hide the exception.

For Rejected, condition A holds (L257); the rule "any trade on a Rejected or
Void order satisfies A" is ours, not the exchange's. This PR adopts the
review's required change (round 6, F82) instead of the interim 8.5 text:
Rejected or Void plus a first-seen trade moves to Unknown and raises P1. The
unresolved remainder reserves risk until a lookup resolves it (ours), because
a partial fill proves exposure we cannot yet bound. Reopening still needs
gate G positive evidence (L258), and the observation alone never pauses.
The separate overfill P0 and market pause still apply if the ledger shows excess.

Gate G waits for the stability window, then requires both spaced direct reads
to show an on-book remainder before reopening. A failed read leaves the order
Unknown and retries; escalation stays as in L258. For A(ii), compare match
time to the UPPER bound of cancel-ack time (ours, review F82): a legitimate
race where the fill was matched just before the cancel took effect must never
read as live evidence. What we pay: a fill matched within the clock
uncertainty after the ack is not treated as A(ii); it is still booked at once
and still caught by overfill (A(i)) and by reconcile. Unreadable match time
satisfies A.

P12 STATE_TABLE.md adds the row "Rejected/Void + first trade -> Unknown, P1,
reserve unresolved remainder until lookup; gate G to reopen; no pause" and
the T-7 variants (Void, Rejected, partial fill with lookups failing). T-7
tests each path in M2. This changes the interim governing text for Rejected
in plan 8.5 (pending, state unchanged); flagged for the reviewer.

### Proving ownership (F83)

Reconcile class 2 accepts (a0) any persisted reply orderID or (a) a Prepared
order_hash after the hash gate passed. A reply ID proves ownership even while
that gate is closed. FP40 requires a reply-ID-only orphan to be cancelled
exactly once by ID with the gate closed. Apply this to partial-fill matched
replies too because their remaining quantity can still be on the book.

### Balances and simulation (F75, F78)

Read finalized heads from both RPC providers and choose the lower height.
Check that the providers agree on the hash at that height. Pin both eth_call
reads there by block number or hash (EIP-1898). This reconciles 2.7's hex block
number with 3.1's finalized-only rule. Hash disagreement fails the round.

Compare only ledger entries settled through that block. List provisional
fills and post-block settlements as a pending delta so different settlement
times cannot masquerade as cash discrepancies. M2 covers unequal provider
heights (RPC-10) and a provisional fill spanning several RPC rounds.

Resimulate never consumes Reconcile. Simulate available balance from starting
balance and pm-sim fills because a new simulation must run without chain reads.

### Disposition

A done-mark is acceptance evidence still owed unless the row names a delivered
text change. F86 comes from the final review, which supplements plan 8.5.

| Item | Design destination | Done-mark |
|---|---|---|
| F69(2,3) | P3 LOG_FORMAT.md and P12 STATE_TABLE.md | ever_seen in checkpoint and digest, Decision{Void} cites both lookup evidence IDs, normalized lookup stores enum, raw reply SHA and parser version. M2 reparse golden test preserves recovered Void across parser changes. |
| F75(a) | Section 11 | RPC-10 passes with unequal finalized heights in M2. |
| F75(b) | Section 11 | Long-lived provisional fill stays pending across RPC rounds in M2. |
| F76 | P3 LOG_FORMAT.md | Replace 2.1's blanket raw-sidecar rule at every persistence exit. Unparseable authenticated bodies retain only digest and safe metadata. Valid and malformed canary replies leave no fake key in any persisted file in M1c. |
| F78(2) | P3 LOG_FORMAT.md | Document settlement-delay start/end records so the prolonged Provisional alert survives merging MINED and RETRYING. |
| F78(3) | Section 11 | Document simulated balance availability and its inputs. |
| F82 | Section 11 and P12 STATE_TABLE.md | Table agrees with prose and M2 T-7 variants pass, including Rejected and lookup failure after a partial fill. |
| F83 | Section 11, tabulated in P12 | Class 2 and FP40 agree with (a0), including partial-fill replies. |
| F85(1) | Section 10 and P3 LOG_FORMAT.md | Clock rule lists exceptions and each Decision records its bound. |
| F85(2) | P13 CONTROL.md and docs/RUNBOOK_PAUSEUSER.md, pending | Last step requires every affected order confirmed cancelled or expired before unpause. Read getters at the same block. Unpause then pause restarts the delay. |
| F86(a) | Section 11 and plan L413 | Terminal row points to 8.5 F82. |
| F86(b) | Section 8 | Host journal path specified and same-device refusal defined. |
| F86(c) | Section 9, carried into P13 CONTROL.md | Full filesystem selects exit 2 and cancellation continues. |
| F86(d) | Section 9, carried into P13 CONTROL.md | Deployment note pairs dedicated startup status with systemd restart prevention beside WatchdogSec. |

## 12. Open decisions

- Record encodings and redaction details are open, decided in P3 by Forge.
  The reviewer owns the M1c canary and M2 reparse acceptance tests.
- State table presentation is open, decided in P12 by Forge using section 11.
  The reviewer owns the T-7 variants so the executable cases check the table.
- Full control-plane and pauseUser runbook text is open, decided in P13 by
  Forge. F84 process fencing and systemd stop-transaction tests follow in M2.
- F81 hash-gate evidence is open, decided in M1b and M2 by Forge with reviewer
  tests. Provider selection and cost are open, decided at gate E by Operations
  and the user because the release depends on independent finalized reads.

## 13. Strategy paper pack

Sage wave 1 shares public venue trades and Polymarket observations across
isolated paper accounts for the 5-minute and 15-minute horizons. Core
calculates the composite, strike models, signals, midpoint-gated IOC
execution, and book-confirmed M1 maker queues. Registration, fee checks and
drawdown guards apply per account. Sensitivity accounts run independently
against the same observations. Paired makers can realize a complete set
through an accounting merge and keep unmatched inventory for resolution.

The program owns card verification, feed ingestion, replay, persistence,
and resource guards. An independent offline leaderboard determines
statistical verdicts. [Strategy paper pack](docs/STRATEGY_PACK.md)

## 14. Minimal execution loop (pm-loop)

### 14.1 Scope, baseline and constraints

Design PR D defines the interfaces. Seven implementation PRs follow in 14.12. Paper and shadow only. Send no live orders. Do not deploy, restart or stop the Ireland services.
Write code with Codex at low reasoning effort. Antirez reviews each PR. Dali then reviews the money-touching ledger (14.4), venue changes (14.5) and journal records (14.6).
We never merge our own PR.

PR-1 delivers the T1 to T4 math and an old-path replay fixture. The authoritative runtime T1 to T4 baseline lands in PR-7, when the shell is wired. Until then, the following observations provide context only.

| Source | Observation | Limit |
|---|---|---|
| `docs/evidence/wvm-btc5-shadow-24-results-20261209.md` | Ireland Shadow, 24 BTC5 windows in three groups on December 9, 2026. Of 1,800 plans, 1,311 reached Prepared. Decision-to-persist P95 was 131 / 247 / 653 ms against a 50 ms target. | The repository has the summary. The raw data is permanently missing. The figures cannot be re-derived. |
| pm-rs PR #70 description | Ireland Shadow, December 10, 2026, 16:40 to 16:45 Beijing time. Across 285 durable preparations, decision-to-durable-preparation p50 was 71 ms and p95 was 194 ms. | Decision-to-persist measures a different interval from T1 to T4. |
| `docs/evidence/wvm-btc5-paired-reader-shadow-20261210.md` | The December 10 paired-reader windows reached P95 of 51 and 49 ms. | Historical shadow measurements. |
| Daily brief | “78 plans produced only 10 POSTs.” | No raw log. Exclude this claim from evidence and acceptance. |
| December 10 live journal | Assumption: an export exists at `/workspace/helm/wvm-live-1210/` on the box. | The design is independent of the export. |

On main at `3362049`, `market_valuations()` in `crates/pm-engine/src/automation/runtime.rs` holds a market for `paired_book_coverage` when `!state.fresh(market)`.
The call to `market_data_hold()` in `crates/pm-engine/src/automation/signals.rs` checks
`cycle_not_ready`, `feed_not_ready`, `missing_depth` and `stale_depth` (over 2,000 ms).
`crates/pm-engine/src/automation/streams.rs` owns the fences and the 150 ms snapshot recovery wait.
`crates/pm-feeds/src/pair_reader.rs` owns the raw FIFO. `wvm_transport.rs` keeps one request in flight.

A Maker limit can reach the opposite best price during transit. The venue rejects that post-only order. See `Error::PostOnly` in `crates/pm-oms/src/sim.rs` and `crossing()` and `PostOnlyReject`
in `crates/pm-strategy/src/account/maker.rs`. The runtime pre-send checks report
“WVM dispatch price or size changed” and “BTC5 Maker crosses current book”.

`scripts/layers.txt` registers pm-loop as core. It uses no_std and depends only on pm-types and pm-ledger.
It has no clock, I/O, threads, HashMap or floats.

**Shell crate**. Review selected a new program-layer crate, pm-loop-run, outside pm-engine.
It owns the clock, sockets, threads and journal. It passes time and data into core as values.
It depends on pm-loop, pm-journal, pm-venue, pm-feeds and pm-clock.
pm-loop must never depend on pm-loop-run. Check with `cargo tree -p pm-loop`.
This PR only records the decision. The PR that creates the crate adds its line to
`scripts/layers.txt` and justifies each thread in DEPS.md.

Dali accepted configurable starting watermarks of 10,000 frames and 1,000 ms and a
10,000 ms REST reconcile interval on 2026-12-11. Log the settings at startup at INFO (`ConfigInfo`).
Capacity, low watermark, cancel reserve and Unknown lookup settings are configurable defaults based on design assumptions.

Run CPU-only offline replay on the box under `/workspace` or in an rd001 work directory without bulk transfers. Live public-data shadow on the box reads public feeds only and sends simulated orders to loopback pm-mock-exchange.
Label all box latency “box-to-venue, not production”.

### 14.2 Latest-only market aggregator (latest.rs)

Each feed task overwrites one `Latest<T>` slot: one venue book stream per outcome token and one reference spot stream.
A read copies the newest value and version counter. Snapshots carry the connection generation and local monotonic receive time. The book carries a tradable flag. The decision loop never waits for coverage.
Classify each token independently with `FreshnessPolicy.fresh_ms` and `stale_ms`. Fresh permits normal quotes. Aging widens them. Stale, Invalid or missing data pulls that token's quotes immediately.
A parse fault, crossed book or generation change clears tradability until a full snapshot arrives. Keep pm-feeds' BookTracker validation. Remove the wait on the other token.

**PR-2 rules.** Publish accepts the first frame, then requires a strictly greater lexicographic (generation, version) pair. A higher generation resets the version. An older generation or a non-increasing version within the same generation returns Stale and increments its rejection counter, preserving the frame, fence and slot revision. Latest-only delivery hides intermediate revisions, so version gaps are accepted. BookTracker in pm-feeds owns gap detection and the tradable flag. Read never blocks or changes state. The caller samples now after reading the slot and passes it to the pure classifiers. Age is now minus received in nanoseconds. Comparing against the millisecond thresholds converted to nanoseconds, age < fresh is Fresh, fresh <= age < stale is Aging, and age >= stale is Stale. A future receive time, an untradable book, an empty book, a bid or ask price outside 1..=9999 pips, a crossed or locked book (bid >= ask), or a reference price <= 0 is Invalid. FreshnessPolicy::new requires 0 < fresh_ms < stale_ms and a stale threshold representable in u64 nanoseconds.

**Tradeoff**

Gain: A delayed consumer can price the newest valid book immediately.
Cost: Overwrites hide intermediate revisions from that consumer.
Why enough: The decision needs the current touch and can pull a single stale token.
Rejected: Waiting for both books to pass a coverage gate stalls an independently fresh token.

### 14.3 Stateless pricing and inventory skew (pricing.rs)

Use the existing pm-oms strategy fair_value and shrink to supply fair value in parts per trillion (ppt). Pass seconds remaining, signed net micro-shares, the latest book and freshness.
Return target bid and ask on the tick grid and a QuoteMode (Normal, Widened or Pulled). Reservation price equals fair value minus signed skew in common units.
Skew grows by skew_pips_per_unit per skew_unit_micros of inventory, capped in magnitude at max_skew_pips. Half spread equals base_half_spread_pips plus aging_widen_pips only when Aging.
This linear Avellaneda-Stoikov-style rule uses fixed point throughout, with no sigma or gamma terms or floats.

**PR-3 rules.** `PricingParams::new` validates a `PricingSpec`: tick in 1..=9999 pips, positive order-size-valid quantity, base half spread ≥1 pip, base plus aging spread ≤9999 pips, positive skew unit and position limit, skew cap ≤9999 pips, and 1 ≤ pull_before_expiry_secs ≤ last_phase_secs. WVM fair_value and shrink stay in pm-oms. Golden vectors pass the integer shrink output to pm-loop as a value.

1. Validate fair value in 0..=10¹² ppt. One pip is 10⁸ ppt.
2. Use the worse of book and reference freshness. Pull for Stale or Invalid, an untradable, empty, crossed or locked book, or an out-of-range touch. Always pull at or below pull_before_expiry_secs. At or below last_phase_secs, quote only with quote_in_last_phase approval (first240/last60 in a 300-second window).
3. Aging selects Widened and adds the aging spread. Fresh selects Normal.
4. Subtract signed skew from fair value in ppt, then subtract/add the half spread for bid/ask. Truncate skew toward zero before capping.
5. Round bid down and ask up to tick multiples. Cap bid at the highest legal grid price and floor ask at one tick.
6. Clamp bid strictly below the touch ask and ask strictly above the touch bid, on grid. Each present touch applies independently on one-sided books. Rounding and clamping never increase aggressiveness.
7. Drop prices outside the legal grid. At the positive position limit or beyond, drop the bid. At the negative limit or below, drop the ask. A surviving side retains its mode. Pull if both resulting sides are absent, or both exist and bid >= ask.

For quantity q in micros and ask p in pips, `taker_edge_ok` requires floor(q × fv / 10¹²) strictly greater than cost + fee + edge. Cost = ceil(q × p / 10⁴), fee = ceil(q × fee_rate_ppm × p × (10⁴ − p) / 10¹⁴), and edge = ceil(cost × required_edge_ppm / 10⁶).

Allow a FAK taker only when fair value exceeds ask plus taker fee plus required edge on the same quantity. Reuse `crates/pm-strategy/src/fee.rs` in the composing layer. For `taker_edge_ok`, fee = shares × rate × p × (1 − p).
`fee_rate_ppm` gives the rate in parts per million (0.05 = 50,000 ppm).
Express the result in quote-currency micros, the same unit as `Micros` cash.
The verified BTC 5-minute rate is 0.05. The verified Maker rebate threshold starts at USD 200,000 in 30-day maker weighted volume (sources in 14.11). The OKX 0.009 rebate, the 48,000 USDT pool
and “70% of volume in the first 45 s and last 60 s” are unverified assumptions. Pricing excludes all three.

**Tradeoff**

Gain: The same book and inventory reproduce the same prices.
Cost: A fixed skew slope cannot fit changing volatility.
Why enough: Golden vectors can test the sign and cap against today's fair value input.
Rejected: Fitting sigma and gamma would require estimates outside this design.

### 14.4 In-memory dual ledger (ledger.rs)

**Reservations and ownership**

Apply `LedgerEvent::Prepared` at the journal commit receipt, before sending.
It reserves position and applicable cash in both exposure views. All 15 legs of an in-flight batch already count.
Each `OpenOrder.origin` is `OrderOrigin::JournalProven { run, prepared_seq }`.
Only the committed preparation proves ownership on the shared account.

Each instrument's `Bucket` holds positions in micro-shares.
Worst long = settled + inflight + open_buy. Worst short = settled + inflight − open_sell.
One account-level `CashBucket` holds settled, inflight and reserved cash across all instruments.
`LedgerConfig.cash_budget` bounds the shared strategy budget. Read it net of commitments with
`DualLedger::cash_headroom`. The loop never awaits settlement.

**Apply rules**

Ledger ordinals start at one. `DualLedger::apply` accepts the next event at `seq == applied_seq + 1`.
A previously applied ordinal (`seq <= applied_seq`) returns `Applied::Duplicate`.
A gap or illegal transition returns `LoopError::Invalid` and changes no state, including the ordinal.
Replay gives the same result.

**Invalid from apply**. In live mode the shell raises an alarm, latches Halt::Latched, stops placing and replacing, and logs the seq and event. It never skips the event and continues. Replay reports the first failing seq and stops there without a crash loop.

| Order before event | Evidence or event | Result |
|---|---|---|
| No order | Prepared commit receipt | Enter Prepared and reserve both views. |
| Prepared | Accepted | A venue ack or definitive live lookup by hash establishes Accepted. Keep the hold. |
| Prepared | Rejected or ProvenUnsent | Release the working reservation. |
| Prepared, Unknown or UnknownHeld | Fill | Allowed. A fill proves acceptance. Move the order to Accepted first, preserve its remaining quantity, then book the fill under the fill settlement table. A fill before the POST reply is normal and never Invalid on that basis. |
| Prepared | Unknown | Hold and query by hash immediately. |
| Accepted | CancelWanted, then CancelRequested | Mark the cancel wanted, then record its request stamp. Hold the remainder. |
| Accepted | CancelConfirmed or fully filled | Release the unfilled remainder on confirmation, or consume the reservation on full fill. |
| Unknown | Accepted, Rejected or Canceled | Adopt a definitive live order, release a proven rejection, or account for matches and release the canceled remainder. |
| Unknown | Lookup attempts exhausted | Enter UnknownHeld and keep the hold. |
| UnknownHeld | Definitive evidence or committed operator release | Apply the pm-oms transition table. Expiry alone keeps the hold. |
| Terminal | Any further order transition at a new ordinal | Invalid. Fill settlement has its own transitions below. |

In core, `CancelScope::resolve` selects only JournalProven orders for the run on the scope's instruments.
Journal genesis stores run_id (`crates/pm-journal/src/open.rs:229–238`), so reopening the same journal keeps the same RunId and earlier orders stay in scope.
Starting a new journal with a new RunId would require scope and resolve to cover every run in that journal, which this design does not do.
The scope includes Prepared legs awaiting an ack, Unknown and UnknownHeld.
If a leg is acknowledged after a cancel was sent, it stays `CancelState::Wanted`.
At the next decision cancel it again with a new Cancel record.

**Fill settlement**

Identify each `LedgerEvent::Fill` by its full `pm_ledger::ExecutionKey`.
It carries order, instrument, side, status, price, quantity, `fee_micros` and `liquidity`.
Fees use quote-currency micros, the unit of `Micros` cash. Positive means paid and negative means rebate.
Liquidity is Maker or Taker. A Fill whose order hash is absent from orders counts as foreign (`ReconcileReport.foreign_trades`) and never enters our position. The user stream and REST trades cover the whole shared account. If the hash matches a Prepared record in our journal but is missing from the ledger, raise an alarm and latch Halt for the ledger bug.

| Fill before event | Allowed next status | Accounting |
|---|---|---|
| First sighting | Any status | Apply Booked once, then advance to the observed status. Move executed shares and their cash effect from working to inflight. |
| Booked | Included, Retrying, Final, Failed | Included and Retrying keep the execution inflight. |
| Included | Retrying, Final, Failed | Final transfers shares and cash to settled once. |
| Retrying | Included, Final, Failed | Failed reverses the booking and restores the associated cash. |
| Any status | Same status | Duplicate, including a repeated terminal status. |
| Final or Failed | Any different status | Invalid. Both are terminal. |

Any other move, including Retrying to Booked, is Invalid.

**Reconciliation**

REST list absence is never proof. With `--list-lag`, the mock omits newly accepted live orders
from `GET /data/orders` even when the GET by hash already shows them.
`DualLedger::reconcile` records `Drift::NotListed` and adds the order to `ReconcileReport.requery`.
It keeps the reservation.

| Evidence in RestView | Ledger action |
|---|---|
| `listed` | Compare each owned order's `RestOrder.size_matched_micros` with local matches. Report MatchedMismatch on disagreement. |
| `looked_up`: HashLookup::Found | Require matching instrument, side, price and original size. Adopt a live order. For REST closure require definitive Canceled or fully Matched under the pm-oms transition table. Book new matches first. |
| Inconclusive lookup | A 404, null, empty or garbage reply keeps state and triggers another query. A terms mismatch also keeps the hold and raises an alarm. |
| `trades` | Recover our executions and their settlement status from RestTrade. Report FillMissing or FillStatusChanged and fold by execution key. |
| Foreign orders and trades | Count them in `ReconcileReport.foreign_open` and `foreign_trades`. Never store them. |

Reuse the pm-oms Unknown and UnknownHeld states. Unknown starts an immediate lookup by hash.
`lookup_step` uses `UnknownLookupConfig.retry_interval_ms` and `max_attempts` to bound retries.
All unknown orders share `UnknownLookupConfig.max_lookups_per_sec` (configurable default 20), including every hash in an ambiguous cancel batch.
On exhaustion enter UnknownHeld. The 10 s background sweep keeps querying that order by hash. `risk_blocked` blocks new risk on that instrument and side
in either state until resolution or committed operator release. Never resend the placement.
`ReconcileTrigger::Reconnect` and `ZombieTimeout` also start an immediate reconcile.
`ReconcileConfig.rest_interval_ms` (10,000 ms) schedules only the background drift sweep.

**Zombie policy and restart time**

The owner sets the zombie threshold at 1,500 ms after a cancel request without acknowledgement.
In the same epoch, ExposureView::Quote releases floor(80% of remaining quantity) for quoting.
ExposureView::Risk keeps the full remainder until cancel confirmation or proof of closure.
The soft release never reaches pm-risk. Apply late fills and track the remainder until terminal evidence.

Journal every local timestamp as `Stamp { epoch, at }`, with `at` in monotonic nanoseconds.
Never persist a bare MonoNs. A restart starts a new Epoch with `DualLedger::begin_epoch`.
Replay runs under the new epoch and never sends. A cancel from an earlier epoch has unknown age.
Give it no quote-view soft release until lookup by hash or REST proof.
Re-arming the timer on restart could release 80 percent of a long-dead cancel too early.

| Bounds checked at construction or startup | Invalid input |
|---|---|
| ZombiePolicy::new | Zero delay or a release percent above 100. |
| RouterConfig::new | Zero batch size, more than 15 places or 1,000 cancels, or a zero send deadline. |
| DualLedger::new | Negative cash budget. |
| LoopShellConfig::validate | Invalid channel limits or lookup and reconcile settings (14.6). |

The owner requires `restart_replay_reproduces_ledger` in `crates/pm-loop/tests`. A deterministic local xorshift generates at least 10,000 event sequences across at least 200 simulated window rollovers.
Include duplicates, reordering, partial fills, Failed after Booked, cancels, zombies, foreign fills and journal hashes missing from the ledger. Cut at every record boundary and at a torn tail. At each cut generate a model-exchange REST view
and choose a random journal lag from zero through W frames. Use the same ZombiePolicy throughout.

| Restart proof | Required assertion |
|---|---|
| (a) Durable prefix | rebuild_ledger(prefix, None, config, epoch) equals a fresh ledger fed the same complete records. |
| (b) REST recovery | rebuild_ledger(prefix, Some(&rest), config, epoch) equals the live snapshot after the same epoch change and reconcile with RestView { listed, looked_up, trades }. |
| (c) Lag | Compare the Drift set to the exact discrepancies represented by the frames in the lag window. Duplicate frames add no discrepancy. |
| (d) Independent fold | A slow Vec-based reference ledger agrees on every snapshot (R9). |
| (e) Dependency boundary | `cargo tree -p pm-loop` lists neither pm-venue nor pm-feeds. Replay cannot build a network client. |
| (f) List lag | Omit a live order accepted less than the list lag ago. It stays reserved and queued for lookup. |
| (g) Epoch | Replay an earlier epoch’s cancel. Neither elapsed time nor replay soft-releases it. |
| (h) Foreign orders | Foreign REST orders are counted, never stored, and absent from CancelScope::resolve. |
| (i) Lost fills | Recover Booked, Included and Retrying fills from RestView.trades and reconcile their totals with size_matched_micros. |

The shell PR adds a kill -9 version against pm-journal and pm-mock-exchange.

**PR-4 rules (implementation choices).** A failed execution restores remaining size and its limit-price reservation while the order is working. Terminal orders stay closed. All execution terms except status are immutable. Cash headroom is signed, charges pending buys including fees, and credits quote-only releases rounded down to whole cash micros. Reservations and execution notionals require exact cash micros. Reconciliation compares listings before recovering trades, checks closures afterward, and commits atomically without advancing the ordinal. Reports sort and deduplicate drift and requery entries. Foreign counts include distinct REST hashes or execution keys per sweep and foreign stream observations since the previous successful sweep. A first-sighting fill on a terminal order is booked into inflight (then settled or failed by status) without reopening the order or restoring its released reservation; a late fill above the remainder unfilled at close is Invalid.

**Tradeoff**

Gain: Reservations cover every committed leg before send and fills affect the next quote before settlement.
Cost: Outstanding cancels require separate quote and risk views.
Why enough: The full reservation protects risk while reconciliation checks late evidence.
Rejected: Restarting the cancel timer could soft-release exposure before the venue confirms the remainder.

### 14.5 Throttled batch router and the money-touching pm-venue changes (router.rs)

Quote early at the touch to hold queue position. Requote only after the unsnapped target moves at least min_requote_delta_pips and throttle_ms has elapsed since the last send.
Defaults are 50 pips (0.005) and 50 ms. Both are parameters. The usual tick is 100 pips (0.01), so the delta only suppresses sub-tick noise. Cancels bypass the throttle.
Adverse cancels the instrument's resting orders at once. Favourable leaves the older order in queue. Before each send, clamp_post_only moves a Maker price off the latest opposite best.
PostGate in `crates/pm-venue/src/http_send_gate.rs` checks the same rule at the HTTP plaintext boundary. A failed gate withholds the whole request. Close its Prepared legs through the existing proven-unsent path.
A venue WouldCross reject ends that intent. The next decision creates a new intent. Never resend the rejected one.

PR-5 adds two batch operations to pm-venue. The venue client knows neither the run nor the journal.
The journal-failure path uses EmergencyCancelPermit for cancel-by-hash only (14.6).
Core resolves scope first. The shell supplies permits and binds the composite request digest in the evidence.

| Batch operation | Request | Reply |
|---|---|---|
| `post_batch` | Group-commit one Prepared per signed leg, then send one request with 1–15 legs. | `map_place_reply` matches each leg by unique order hash. |
| `cancel_batch(&[hash])` | Compose one DELETE /orders from verified hashes, up to max_cancel_batch (venue limit 1,000). | `map_cancel_reply` reads canceled and not_canceled per hash. |

Each `PreparedLeg` binds its intent to an order hash. Follow pair posting in
`crates/pm-venue/src/orders.rs:428–452`. Row position proves nothing.
A missing or duplicate row leaves that leg Unknown. A row with an unknown hash cannot identify a leg
and yields Unknown for the unmatched leg. A non-200 reply leaves every leg Unknown.
Look up uncertain placements by hash without resending.

Use N existing Cancel records in one group commit. Wait for the last receipt before sending.
As in `ClobClient::cancel` (`crates/pm-venue/src/orders.rs:511–533`), the client verifies
each permit against its own exact bytes, `{"orderID":"0x<hash>"}`.
Build the batch body only from those verified hashes and deduplicate them.
A hash in neither reply map is CancelUnknown (`CancelOutcome::Unknown`), as is a non-200 reply.
Cancel by hash is idempotent. Each retry needs fresh Cancel records. The log format stays the same.

**Tradeoff**

Gain: One commit group and one request retain per-hash proof and outcomes.
Cost: Each cancel needs its own verified permit, including on retry.
Why enough: The composite digest binds the request and each permit proves one scoped hash.
Rejected: A batch Cancel record would require a LOG_FORMAT version bump and prove N cancels only jointly.

### 14.6 Journal versus non-blocking logging (record.rs)

| Record class | Content | Channel | On overload |
|---|---|---|---|
| OutboundIntent | Prepared and Cancel evidence for signed request bytes, subject to R15 | Ordered pm-journal commit and fsync before send (SendPermit, R5) | Ordered, never dropped |
| VenueReply | Raw reply bytes subject to existing journal credential rules | Same journal | Ordered, never dropped |
| UserFrame | Raw received private-stream frames, excluding the credential-bearing subscription message | Same journal through the ordered, never-dropping channel separate from metrics | Ordered, never dropped |
| MarketFrame, QuoteSnapshot, StageStamps, FillObservation | Public frames, QuoteLogRow, BookLogRow, decision log, timestamps and observed fills | Bounded lossy queue and background writer | Drop oldest and export the counter |

One shell thread owns the pm-journal Writer. pm-journal starts no threads.
Prepared, Cancel and user frames share one ordered channel. A sender waits only for its order's commit receipt.
User frames are fire and forget and group-committed. Apply each immediately to the in-memory ledger with its sequence number.
The writer catches up asynchronously. REST reconcile recovers pending frames after a crash (14.4).
Log all nine `ConfigInfo` fields once at INFO on startup.

| JournalChannelConfig field | Starting value | Basis |
|---|---:|---|
| capacity_frames | 16,384 | assumption |
| high_watermark_frames | 10,000 | Dali, 2026-12-11 |
| low_watermark_frames | 5,000 | assumption |
| cancel_reserve_frames | 256 | assumption |
| high_watermark_age_ms | 1,000 | Dali, 2026-12-11 |

`channel_state` is pure and takes caller time (`now`). Enter Draining at the high depth or oldest-frame age limit.
Pull quotes and stop placing. Reopen only at or below the low watermark and below the age limit.
The gap between thresholds prevents flapping. Apply backpressure at capacity.
`admit` keeps cancel_reserve_frames free for Cancel records when ordinary admission is full.
Cancel records and their replies (VenueReply of a cancel) both use the Cancel frame class and can use the reserve up to physical capacity.
`LoopShellConfig::validate` requires nonzero values, low < high < capacity and high + reserve < capacity.
The age limit must be below the zombie delay.
If a full channel prevents user-stream reads and the WebSocket drops, handle it as a reconnect and reconcile immediately.
Flag runs with `StageStamps.behind_backlog` when reading the 15 ms and 40 ms guards.

On a journal or fsync failure the loop cancels by hash only, and only orders that are JournalProven. This is the single documented exception to write-before-send (R5): cancelling is risk reducing and idempotent. The loop never places and never replaces, and never cancels a hash that is not journal-proven. It writes a best-effort record as a line on stderr or in a secondary file. The halt latches before the first emergency cancel and refuses new orders until a restart plus reconcile. The exception uses a distinct EmergencyCancelPermit (router.rs), built only while Halt::Latched for a hash in the JournalProvenSet. Callers obtain this set only through JournalProvenSet::from_ledger and cannot build it from arbitrary hashes. The permit authorises only the cancel-by-hash DELETE body and has no place or POST variant. SendPermit requires a commit receipt (`crates/pm-venue/src/orders.rs:511–533`), which a failed fsync cannot produce. The separate permit preserves that requirement.

**pm-ctl cancel-all scope**. pm-ctl controls pm-engine, not pm-loop-run. The CLI sends Action::CancelAll to a running service
(`crates/pm-ctl/src/lib.rs:68`, `crates/pm-ctl/src/main.rs:82`).
The service sets a runtime flag and cancels its tracked orders one at a time with ClobClient::cancel
(`crates/pm-engine/src/engine.rs:1525`, `crates/pm-venue/src/orders.rs:511–533`).
Each request carries `{"orderID":"0x<hash>"}`. No pm-venue code calls the account-wide DELETE /cancel-all.
pm-ctl has no effect when the service is down. Gap for Dali: pm-kill is a later program (line 46)
with no crate under crates/ today. The missing dead-service backstop is a live gate (14.12).

PR-6 adds a pure versioned user-frame decoder in pm-feeds.
It maps raw frame bytes to plain pm-feeds-owned facts. The shell maps those facts to LedgerEvent.
pm-feeds has no dependency on pm-loop. Journal raw bytes and `UserFrame.decoder_version` so replay decodes identically.
Every journaled local time uses `Stamp { epoch, at }` with monotonic nanoseconds in that epoch.
Never persist a bare MonoNs.

The lossy queue never blocks the loop. Export its drop counter in MONITOR.
Acceptance requires zero quote and decision log drops and measured book coverage (14.7).
Missing evidence can make a run INCONCLUSIVE and cannot earn a pass. The ordered journal ties fills, replies and intents to order IDs.
PR-6 assigns an unused Input kind for UserFrame and a Diagnostic kind for loop metadata.
Bump LOG_FORMAT.md with golden samples then. Exclude subscription messages, auth headers and signatures from persistence (R15).

**Tradeoff**

Gain: A slow metrics writer cannot stall pricing.
Cost: Lost observations can invalidate an acceptance run.
Why enough: Durable order attribution survives and coverage checks expose missing measurements.
Rejected: A single lossy queue could discard the only evidence of an execution.

### 14.7 Latency instrumentation and the logs the acceptance spec needs (latency.rs, record.rs)

Stamp T1 when the book or reference frame read returns in the feed task. Carry it with the snapshot.
On the same monotonic clock, stamp T2 after fair value and target computation, T3 after signing,
T3c after Prepared fsync creates the permit, and T4 on reply receipt (loopback venue in shadow).
`StageStamps.behind_backlog` marks submits whose T3c waited behind the journal backlog.
Compute = T2−T1, sign = T3−T2, commit = T3c−T3, send = T4−T3c and tick_to_ack = T4−T1.
Report nearest-rank p50, p95, p99 and max for each stage and overall, including the spec's combined T4−T3 interval.
Label every report “box-to-venue, not production”. PR-1 measures recorded shadow logs before any behaviour change.
METRIC_SPEC section 5 requires T4−T1 p95 ≤ 40 ms and T3−T1 p95 ≤ 15 ms.
Either breach is an engineering failure even with passing markouts. These runs cannot establish production latency.

| METRIC_SPEC section 1 log | Required observations |
|---|---|
| Quote | One row per submit, cancel request, cancel ack, reject and fill. Include order ID, token, market slug, window start, side, price, size and strategy/version SHA. Include ack or reject reason and T1 through T4 on every submit. |
| Book | For every quoted token record best bid and ask with sizes, exchange time and local receive ns on each event, or at least every 500 ms. |
| Reference | Log Binance spot ticks with local receive ns. |
| Decision | Record fair value, target bid and ask, requotes suppressed by throttle and stale-feed state. |

Require a same-token book row within ±250 ms at each of fill time +1 s, +3 s and +5 s for at least 95% of fills.
Gate the 1 s markout only with event-level or ≤250 ms cadence. Otherwise label it COARSE.
The 3 s markout requires at least 95% within ±500 ms at worst. Attribute 100% of fills to order ID and token.
R11 events are `loop.stage`, `loop.quote`, `loop.fill`, `loop.zombie`, `loop.drift`,
`loop.gate_withheld`, `loop.crossed_reject` and `loop.log_dropped`.

**Tradeoff**

Gain: T3c separates signing, durable commit and the wait for a reply.
Cost: Each submit needs correlated timestamps and book observations.
Why enough: The shared monotonic clock measures each interval without clock alignment across hosts.
Rejected: Decision-to-persist alone misses both feed delay and venue acknowledgement.

### 14.8 Conservative fill model, markout and acceptance (fillmodel.rs)

The owner selected the conservative model for acceptance. At price p set queue_ahead to the larger displayed size at p at send and acknowledgement.
Only public trades at exactly p consume that queue. Cancels ahead never advance us. A tie fills nothing.
Fill only cumulative traded volume strictly above queue_ahead, capped at our order size. Credit each increment once.
A simulated order stays fillable until its cancel is acknowledged (`FillTracker::cancel_acked`) because the venue can still match it after the request.
A requote goes to the back of the new level. The optimistic model fills on any trade at or through p.
Freeze the models before the run (METRIC_SPEC section 5). Always report both side by side on identical data.

Buy markout is the later fair value proxy minus fill price. Reverse the sign for sells.
Use the midpoint of the same token's own logged book nearest +1 s, +3 s and +5 s within ±250 ms.
At settlement use the outcome value. Report count and size fill rates by submit distance from the touch
(inside, at touch, 1c, 2c, 3–5c, >5c) and accepted quotes per fill event.

Sage's re-issued `docs/evidence/pm-loop/METRIC_SPEC.md` is APPROVED by Dali 2026-12-11. Its SHA256 is `2155df6c8978f94d4e9aca69dd4d31a2ff35b100a9a7f0a2a442a4c9fde15cdb`.
The owner approved its [J] judgement anchors on 2026-12-11. Baseline numbers are in BASELINE_NOTE.md,
SHA256 `3fe97d7dc20c1a8ad1d741c0051509a8e4877d1061bd0b07ae81ec3460657efc`,
on the box under `/workspace/sage/own-baseline/runs/20261211T041929Z/`. It is not vendored.

| Test | Paper acceptance rule |
|---|---|
| Phase samples | Per asset, first240 needs ≥400 maker fills across ≥80 windows and ≥95% scored. Last60 needs ≥150 fills across ≥50 windows. An underpowered cell is INCONCLUSIVE. Without last60 approval the loop may quote only in first240. |
| Touch and time | ≥300 touch quotes and ≥60 filled quotes. Cover ≥3 distinct CST days, US-open and Asian hours. Report other distance buckets descriptively below 200 quotes, 30 filled quotes or 40 windows. |
| Data | ≥95% book coverage under 14.7. Attribute every fill to an order ID and token. Unknown tokens on >2% of quotes fail data integrity. |
| P1 no regression | First240 maker mean 3 s markout lower 95% bound ≥ −0.031 on the 5 s-subsampled book. Report full resolution alongside. |
| P2 target | First240 mean 3 s markout ≥ −0.010 and lower bound ≥ −0.020. Passing P1 alone is PARTIAL for this metric. |
| P3 last60 | Lower bound of mean 3 s markout ≥ −0.020. Restrict quoting to first240 unless P3 passes. |
| P4 touch | First240 fill rate ≥22.0% with lower bound ≥15%. Touch 3 s markout may trail overall 3 s markout by at most 0.005. |
| Guards | Crossing and stale rejects combined ≤1% of submits. Settlement markout mean lower bound ≥ −0.0964. Quotes per fill ≤9.9. Both latency guards in 14.7 must pass. |
| Method | Develop on the first 30% of windows (≥2 CST days). Freeze config by commit SHA before viewing holdout. Purge one window and evaluate on the remaining 70% holdout. Freeze model, spec, proxy, snapshot rule and scripts. |
| Inference | Cluster by window, 5,000 bootstrap resamples, seed 0, one-sided 95% bounds and Holm correction over P1–P4. Report by phase, asset and maker/taker. Score takers net of fee and spread. |
| Verdict | Overall PASS requires P1, P2, P4, all guards, and either P3 or explicit exclusion of last60. A failed guard rejects the run. |

Sage's analysis scripts compute verdict statistics offline. pm-loop supplies types, min_n_met and snapshot_coverage_ppm.
BRIEF also requires zero ledger drift over ≥200 window rollovers and self-healing after a 5 s feed disconnect with stale orders cancelled.
Assumption: even conservative fill rates are an upper bound because public trades omit our own impact.
The December 2–3 calibration replay cannot run today because no paper quote data exists.

**Tradeoff**

Gain: Each conservative fill requires observable volume beyond the displayed queue.
Cost: Ignoring cancels ahead can undercount fills at a level.
Why enough: Paired estimates expose model sensitivity while the frozen conservative view governs acceptance.
Rejected: Approving from optimistic fills alone would credit trades before our queue had cleared.

### 14.9 Reuse, adapt, bypass

| Module | Decision | Reason |
|---|---|---|
| pm-types decimal/book/budget | Reuse | Fixed-point money. |
| pm-clock | Reuse | The shell supplies time as intervals. |
| pm-oms order state machine | Reuse | Unknown and CancelUnknown require lookup without resend. |
| pm-oms strategy model fair_value and shrink | Reuse | Pure fixed-point inputs to pricing. |
| strategy_runtime/valuation.rs | Adapt | Preserve fair value. Its held parameter lets paired_book_coverage stop quoting. |
| pm-risk | Reuse | Full reservation until terminal evidence. |
| pm-ledger | Adapt | Reuse ExecutionKey and the booked-fill fold. Add the three-bucket view in pm-loop. |
| pm-journal outbox and writer | Reuse | Fsync before send. Replay never sends. |
| pm-sign | Reuse | Signing P95 was 0.54 ms in the December 9 summary, well below the observed bottleneck. |
| pm-venue orders.rs | Adapt | Batch place and cancel touch money. |
| pm-venue http_send_gate.rs | Reuse | Final gate at the HTTP plaintext boundary. |
| pm-feeds parsing, ws, book, binance | Reuse | Keep validation. |
| pm-feeds pair_reader.rs | Adapt | Same builder thread publishes the latest value without a FIFO wait. |
| pm-feeds user_orders.rs | Adapt | Decode frames into facts for the shell to map to ledger events. They remain hints checked by REST reconcile. |
| pm-engine automation runtime.rs market_valuations and signals.rs market_data_hold | Bypass | Remove the coverage gate from this loop. |
| pm-engine automation streams.rs fences and snapshot recovery wait | Bypass | Keep validation. Widen or pull on deteriorating freshness without stalling. |
| pm-engine automation wvm*.rs plan and audit chain | Bypass | Queues intervene between decision and Prepared. Its pre-send checks model the new gate. |
| pm-engine wvm_transport.rs | Bypass | Single request in flight. |
| pm-engine wvm_wal.rs | Adapt | Retain proof of an unwritten order before releasing its hold. |
| pm-mock-exchange | Reuse | Loopback shadow venue with post-only rejects. |
| pm-recorder | Reuse | Captured public data for offline replay. |
| pm-paper-pack, pm-strategy strategy pack, dashboards | Bypass | Unrelated to this loop. PR #51 stays frozen. |

### 14.10 Review checklist mapping (R1 to R16)

| Rule | Evidence or implementation obligation |
|---|---|
| R1 | Every source file starts with Job, Why, Guarantees, Failure, Rejected and Design comments. |
| R2 | DEPS.md records zero added third-party packages. |
| R3 | Core no_std in layers.txt, only pm-types and pm-ledger. No clock, I/O, HashMap or float. |
| R4 | Forbid unsafe. No unwrap, expect, panic or todo. Stubs return Err(Unimplemented). |
| R5 | Fsync before every outbound order request. SendPermit gates send. Commit batch legs together. The single exception is the journal-failure cancel path carried by EmergencyCancelPermit in 14.6. |
| R6 | Replay never sends. rebuild_ledger has no network dependency. Replay starts a new epoch and gives prior-epoch cancels no timed soft release. Restart proof (a) through (i) is in 14.4. |
| R7 | Extend the shell crash matrix with kills during frame backlog, after Prepared and after send. |
| R8 | Assign new record kinds with a LOG_FORMAT.md version bump and golden samples in PR-6. |
| R9 | Compare generated event sequences with a slow reference ledger at every snapshot. |
| R10 | Keep incident regressions passing. Add new regressions with their fixes. |
| R11 | Emit the eight named events in 14.7. |
| R12 | Keep skeleton code small, excluding comments. Explain line counts in the PR description. No trait or generic with a single implementation; there are none today (`Latest<T>` is generic with two instantiations, book and reference). |
| R13 | Use deterministic generators and no sleeps in core tests. |
| R14 | Bound every external shell call by a timeout. Ambiguous replies become Unknown with no blind resend. Bound Unknown lookup attempts and intervals. Validate limits with fallible constructors. Use fixed-point money and time intervals. |
| R15 | Never journal credential-bearing subscription messages or auth headers. Do not persist signatures. |
| R16 | Report progress with evidence. Each implementation PR cites this design PR. |

### 14.11 Prior art (each link verified to load on 2026-12-11)

| Part | Link | What we take |
|---|---|---|
| Latest | [Tokio watch](https://docs.rs/tokio/latest/tokio/sync/watch/) · [Barter book manager](https://github.com/barter-rs/barter-rs/blob/main/barter-data/src/books/manager.rs) | Overwrite a single published value while applying the stream to a local book. |
| Pricing | [HftBacktest quotes](https://github.com/nkaz001/hftbacktest/blob/master/hftbacktest/examples/algo.rs) · [poly-maker quoting](https://github.com/warproxxx/poly-maker/blob/main/src/polymaker/strategy/quoting.py) | Position-skewed bid and ask depth. Pure quote function with fair value minus inventory skew. |
| Ledger | [Settlement](https://github.com/nautechsystems/nautilus_trader/blob/develop/crates/adapters/polymarket/src/execution/settlement/mod.rs) · [fill tracker](https://github.com/nautechsystems/nautilus_trader/blob/develop/crates/adapters/polymarket/src/execution/fill_tracker.rs) | Correct pre-settlement fills and track executions per order. |
| Ledger | [Barter in-flight recorder](https://github.com/barter-rs/barter-rs/blob/main/barter/src/engine/state/order/in_flight_recorder.rs) · [venue lifecycle](https://docs.polymarket.com/concepts/order-lifecycle) | Track pending requests and distinguish trade statuses from the cancellable remainder. |
| Router | [Archived Rust client](https://github.com/Polymarket/rs-clob-client/blob/main/src/clob/client.rs) · [successor](https://github.com/Polymarket/rs-clob-client-v2) · [place orders](https://docs.polymarket.com/trading/place-orders) | post_orders and cancel_orders interface precedent. Post-only and 1–15 placements per batch. |
| Router | [Cancel multiple](https://docs.polymarket.com/api-reference/trade/cancel-multiple-orders) · [cancel all](https://docs.polymarket.com/api-reference/trade/cancel-all-orders) | Cancel identified orders in batches. Account-wide scope would include other strategies. |
| Router | [Nautilus cancellations](https://github.com/nautechsystems/nautilus_trader/blob/develop/crates/adapters/polymarket/src/execution/cancellations.rs) · [poly-maker gateway](https://github.com/warproxxx/poly-maker/blob/main/src/polymaker/execution/gateway.py) | Resolve cancellations explicitly and send post-only through one gateway. |
| Logging and latency | [Non-blocking writer](https://docs.rs/tracing-appender/latest/tracing_appender/non_blocking/) · [order latency logging](https://github.com/nkaz001/hftbacktest/blob/master/hftbacktest/examples/logging_order_latency.rs) | Borrow the lossy writer pattern without adopting the package (14.6). Record order-stage times. |
| Fill model | [Queue models](https://github.com/nkaz001/hftbacktest/blob/master/hftbacktest/src/backtest/models/queue.rs) · [latency models](https://github.com/nkaz001/hftbacktest/blob/master/hftbacktest/src/backtest/models/latency.rs) | Model queue position and order arrival latency explicitly. |
| Fees and rebates | [Trading fees](https://docs.polymarket.com/trading/fees) · [maker rebates](https://docs.polymarket.com/market-makers/maker-rebates) | Apply the taker fee curve and distinguish rebate eligibility from pricing inputs. |

### 14.12 Implementation sequence, tests and review decisions

Each implementation PR cites this section and delivers the listed evidence.

| PR | Deliverable | Test |
|---|---|---|
| PR-1 | T1 to T4 stage math, guard verdicts and an old-path replay fixture from recorded Ireland logs. The runtime T1 to T4 baseline lands in PR-7. | Golden stage deltas and nearest-rank quantiles. |
| PR-2 | Latest-only slot and freshness | Pause a consumer for 2 s. It sees only the newest value. A generation change cannot resurrect old data. One stale token never holds the other. |
| PR-3 | Stateless pricing | Golden fixed-point vectors check skew sign and cap with today's fair value input. |
| PR-4 | Dual ledger and restart proof | Run restart_replay_reproduces_ledger with all nine checks in 14.4, including (f)–(i). Test Prepared reservation and provenance. |
| PR-5 | Core scope resolution and pm-venue batch place and cancel | Mock tests show zero crossed quotes leave at decision time, 15-leg batching, per-hash place and cancel reply mapping, and cancellation confined to the run and instruments. Grep pm-venue for use of cancel-all or market cancel endpoints. Under Halt::Latched, decide() emits no place. |
| PR-6 | pm-feeds decoder, ordered journal channel, lossy writer and METRIC_SPEC logs | Block the metrics writer and check loop progress and drop counts. The ordered channel never drops. Test channel_state hysteresis and admit at the reserve boundary. With a failing writer, verify EmergencyCancelPermit requires Halt::Latched and a journal-proven hash. No place can be built with it. Only journal-proven cancel-by-hash requests leave. Check coverage and attribution on a recorded sample. |
| PR-7 | Box shadow integration with public data and the loopback mock | Run 200 window rollovers and a 5 s disconnect. Compare both fill and markout reports. Apply the METRIC_SPEC evaluation plan after config freeze. |

Design PR checks:

```sh
cargo build --workspace --locked
cargo fmt --all -- --check
cargo clippy -p pm-loop --all-targets --locked -- -D warnings
cargo test -p pm-loop
scripts/check_design_comments.sh
scripts/check_venue_words.sh
scripts/check_layers.sh
scripts/check_core_purity.sh
```

**Decided in review round 1 (Antirez)**

1. Create pm-loop-run in the program layer. pm-loop never depends on it.
2. Commit N Cancel records for one composed DELETE /orders request.
3. Put the pure versioned user-frame decoder in pm-feeds.
4. Keep the vendored METRIC_SPEC.md pinned to SHA256 `2155df6c8978f94d4e9aca69dd4d31a2ff35b100a9a7f0a2a442a4c9fde15cdb`. Re-vendor if Sage re-issues it.
5. Use the fatal journal failure path in 14.6 (Dali, option a).

**Configurable defaults (assumptions)**


| Setting | Configurable default |
|---|---:|
| Channel capacity | 16,384 frames |
| Low watermark | 5,000 frames |
| Cancel reserve | 256 frames |
| Unknown lookup retry interval | 250 ms |
| Unknown lookup maximum attempts | 8 |
| Shared maximum hash lookups per second | 20 |

**Live gates (owner: Dali)**

1. No pm-loop order goes live until a backstop cancels by hash only orders from the journal-proven set and works when every loop process is down. Test it with `kill -9` of the loop and with the service down. It must never use the account-wide `DELETE /cancel-all`. pm-kill is the natural home, but its design must cover the loop journal.
2. Paper and shadow need no backstop. The gate blocks live use only.
