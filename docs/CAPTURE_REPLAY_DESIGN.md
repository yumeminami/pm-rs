# Capture-to-strategy replay

Base `9a66538`. The independent recorder now retains continuous book events and
validated reference facts. Connect those observations to the existing paired
owner and conditional Python audit without a second book parser, matcher, account
or policy implementation. This is offline diagnostic execution, not FVM validation.

## Contracts

The adapter first invokes `pm-recorder verify` and performs coarse admission. It
then invokes `export` into a new private result directory and requires the same
report. These commands validate the complete fact archive, bindings, sequence and hashes.
Read its bounded JSONL incrementally; retain source/binary/parameter hashes. Reject
books-only mode, missing reference channels, terminal reference observations,
shutdown discards, regressing UTC, incompatible receipt clocks and unsupported
market counts. Never substitute reference data or infer an authentication event.
Transport gaps and invalid public frames remain actual inputs, not interpolated
observations. Report coverage problems even when diagnostic execution is allowed.

Predeclare at most eight observed market identities from their verified open
records; all book links start offline. This is a fixed offline universe selected
from metadata, not a reconstruction of live discovery. No book becomes available
before its recorded connection/frame. Preserve capture ordinal; use owner UTC
rounded up to milliseconds for availability, and monotonic receipt-to-owner delay
rounded up for source age. Reject backward clocks rather than sort or backdate.
Insert explicitly synthetic 250 ms idle clock ticks before the next available
record, with source facts processed before an equal-millisecond tick. This is not
the original live strategy scheduler. Limit the capture to 600 seconds and one
million normalized events; a limit failure never silently truncates a run.

Map book connected/gap records to the existing stream link/event boundaries,
preserve raw text, generations, receive sequence and receipt timestamps. Keep
reference status observations separate from reference deliveries, exactly in
recorded order, including old deliveries following a new status. The engine's
readiness and resnapshot fences remain authoritative. A recorder may later see a
new snapshot without the reconnect a trading owner would request; replay must
retain that fence until an observed new generation. Retire books through offline
links, never by resetting accounts or fabricating settlement.

Use a caller-supplied frozen parameter document and explicit synthetic opening
cash. Apply parameters while paused, start one stream session, then resume through
its normal local control input. At capture end pause through the same control
path. No finality, resolution, wallet labels or parameter fitting are introduced.
Existing paper fills remain uncalibrated and cannot be reported as returns.

## Bounded execution and failure

The current `paired-apply` reads a small JSON array and reopens/replays the journal
for each invocation. Add `paired-apply-lines DIR EVENTS.jsonl`: preflight a regular
file (256 MiB maximum), JSON framing, one-MiB line bound, one-million-event bound,
and consecutive sequence/nondecreasing timestamps. Then seek the same descriptor
and apply incrementally through one existing Owner. Keep durability, exact retry
identities, risk bounds, retention and replay unchanged. No new log schema.

Hash both passes and reject a changing file. Input must remain quiescent; semantic
errors or in-place mutation during the second pass can leave a durably committed
prefix. This is not a batch transaction. The normal exact-retry contract handles
resumption; conflicting retries fail. No rollback or automatic journal deletion.
The adapter creates a fresh result/journal only and checks the final sequence.
The existing 256 MiB audit bound stays; oversized experiments fail explicitly.

## Validation

Test malformed/truncated/oversized lines, duplicate/gapped sequence and backward
time before mutation; compare streamed application with the ordinary owner and
exact resimulation. Test adapter chronology, age rounding, missing references,
status/data ordering, book gaps and unchanged raw frames. Independent loopback
capture supplies ready model inputs plus deliberate faults; compare the actual
shared-owner observations against pinned Python functions in Debug and Release.
The real books-only capture must produce a concrete rejection report with no
strategy journal. No synthetic acceptance may be labeled real-input parity.
