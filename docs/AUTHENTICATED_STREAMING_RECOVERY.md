# Authenticated streaming recovery

Design, 2026-11-29. Baseline: `623d292`. The retained authenticated cycle
journal is 37,015,009 bytes. Recovery reads it into a whole-file allocation in
both the journal opener and the engine fold. More history increases startup
memory even when the account's current state has not grown. Automatic tail
repair also reads complete backup files, including during held-order inventory
upgrades. This change removes those raw-history allocations on KnownOnDisk
recovery; it does not change the append or send-authority path.

## Requirements

- Keep PMJ1 bytes, CRC, sequence checks, Prepared identity/hash uniqueness,
  private receipts, Cancel validation and engine state digests unchanged.
- Preserve rejection precedence and eligible tail-cut decisions. A later valid
  frame, complete bad CRC, sequence gap or unsupported genesis still refuses.
- Before truncation, durably publish and re-read an exact whole-file backup,
  its held-order inventory and cut note. Preserve collision, hard-link, crash
  recovery and placement-hold behavior. Never recover a send permit.
- Bound raw-frame and suffix buffers independently of total journal size.
  Keep the directory lock for the complete validation/recovery/fold lifecycle.
- Compare with the old binary on stopped, copied histories; measure memory and
  elapsed time without concurrent compilation. Retain the 60-second deadline.

## Mechanism

A synchronous `FrameReader` owns one reusable frame buffer. It reads the fixed
44-byte header before allocating a payload, refuses lengths above 1 MiB, and
uses the existing codec for final checksum/field validation. Clean EOF differs
from an incomplete frame. An I/O or framing error terminates that reader; it
cannot skip damaged bytes and continue. A returned view borrows the buffer and
cannot survive advancing it. File buffering is explicit at the caller.

KnownOnDisk validates the directory and genesis under LOCK, then scans complete
frames and reconstructs Prepared uniqueness in the same pass. A payload/index
failure is remembered while framing is checked to preserve the previous
framing-error precedence. No reconstructed index is published on failure.
On a framing error, seek to the failed frame boundary. Valid repair candidates
fit in MAX_ROUND_BYTES (4 MiB); larger suffixes are scanned with fixed scratch
space only to distinguish an oversized zero tail from durable damage. Reuse
the existing bytewise candidate scan and tail classifier on bounded candidates.

Backup publication streams the original bytes into a temporary file, syncs,
publishes without replacing an existing final name, and verifies length and
SHA-256 by streaming reads. Existing-name reuse still requires a regular file
with exactly one link and identical bytes. Inventory recovery reads only the
bounded suffix beginning at the recorded cut offset. Publication/truncation
order and crash-injection boundaries remain unchanged.
Reused matching backup/sidecar files are explicitly synced before removing the
temporary copy: visible matching bytes alone do not establish prior durability.

The engine folds one checked frame at a time while its writer retains LOCK.
It still rechecks CRC and preserves the exact adjacent-automation proof rules.
No thread, unsafe code, dependency, persistent format, new order permit or
network action is introduced. All reads and backup syncs remain blocking.

## Alternatives and limits

The paper SegmentedWriter deliberately has no Prepared/Cancel/SendPermit API;
substituting it would bypass a separate live-outbox design obligation. Raising
limits or adding a memory map would not establish bounded recovery storage.
Snapshots would require a complete money/evidence retention design. These are
deferred rather than implied by this change.

Known(RecordedSync), explicit operator-acknowledged repair and generic check
tools retain their existing whole-file classifier path. Account/OMS state,
historical uniqueness indexes, replay time and disk usage remain proportional
to their respective retained histories. Authenticated rotation and retirement
are still needed. This is not a constant-total-memory or recovery-time claim.

## Validation plan

Exercise bytewise/short/interrupted reads, every incomplete frame boundary,
oversized lengths, CRC faults, I/O failures, sequence gaps, maximum payloads and
fixed buffer capacity over repeated frames. Run the existing journal repair,
held-order, typed outbox and process-kill suites in Debug and Release. Compare
old/new exact INFO and resimulation output on retained authenticated histories,
including an eligible torn suffix with byte-identical backup and hold evidence.
Run engine tests and relevant feature/build/lint gates. Record baseline and
new peak RSS separately from unchanged state/history hashes and report limits.
