# Effective strategy parameters

Design, 2026-11-29. This extends the paired paper owner; the shared paper/live core,
standalone configuration/strategy packages and live qualification remain separate
unfinished requirements. No private keys, live requests or current deployment
settings are introduced.

## Required behavior and source evidence

`777c21b` holds one immutable `Config.params` for both assets and has no parameter
change input. INFO exposes a reference label and changing market-registry hash,
but not a complete effective parameter snapshot. The pinned local r4
`strategies/wvm.py::run` reads effective settings while retaining the portfolio;
`wvm.py::TAKER_RATE` distinguishes BTC5 and ETH5 (historical values 0.05 and 0.01).
These source values are not a claim about current venue fees or deployed settings.
The current deployment's `rsi_params.json` is still unavailable.

Provide complete, inspectable BTC and ETH parameter profiles, shared account risk
limits, a reference label, and a deterministic effective revision/fingerprint.
Allow changes in the existing account through both the offline owner and running
service. Preserve unresolved inventory, provisional executions, recorded fees,
cash, market history, subscriptions and operator pause. New decisions, holds and
fills use the selected asset's effective profile. Global limits remain one shared
pair of account-wide limits; an asset profile cannot override them.

## Document and authority boundary

Version 1 documents contain a reference, shared total net/cost limits, and exactly
two profiles in BTC/ETH order. Each supplies shrink, delta, maker/taker minimum
edge, fee rate, base quantity and per-market net/cost limits. Units and bounds are
the existing integer ppt/micros contracts. No defaults or partial overrides are
inferred. Unknown fields, duplicate known fields, missing/reordered/duplicate
profiles, floating-point values and invalid bounds are rejected. Documents are
bounded to 8192 bytes before parsing. The reference is operator-supplied provenance,
not proof that these are the current deployed parameters.

A legacy opening config projects to revision zero with identical values for both
assets. Its effective identity excludes the changing market registry, market
prices and cash balance. An applied revision stores the complete document,
monotonic revision number, previous fingerprint and exact input sequence/time.
SHA-256 over canonical typed serialization identifies that revision, including its
predecessor and revision metadata; A→B→A cannot make an old compare value valid.
Only the current revision lives in RAM; the journal retains every earlier input.

Updates require the expected current fingerprint and a paused account with no
active/waiting order objects. Identical documents are refused as no change. The
pause/drain boundary prevents a new fee or size interpretation from being applied
to an existing queued order. It is an operational precondition, not a new approval
workflow. Current paper pause completes simulated cancellations. A future live
adapter must establish definitive cancellation/drain evidence before this boundary.
Already booked fills keep their original amounts/fees through later finality or
reversal. A risk limit below existing exposure is valid: risk room becomes zero;
positions are not discarded or force-sold. Resume remains a separate command.
The ordinary event advance may still mature a previously due paper settlement;
the parameter change never recomputes the historical row's fee or cash amount.

Control commands use the existing kernel UID, session, unique request ID and size/
timeout bounds. `paired-parameters` is read-only. `paired-configure` carries the
expected fingerprint and the complete bounded document string, not a server-side
file path. Keeping raw document text until typed parsing preserves duplicate-field
rejection. Manual/live services reject these paired-only actions. Offline updates
require an explicit event timestamp and are refused after a streaming session has
started; subsequent updates use that service's control channel.

## Persistence and sequencing

Parameter change is a normal cloned-state transition: validate, advance, determine
decisions, commit, then publish. A dedicated fault checkpoint follows durable commit
and precedes publication. Recovery reconstructs parameters solely from committed
inputs. Every record after the first update binds the effective parameter hash;
replay verifies it before applying recorded decisions. Resimulation uses the
recorded revision, never today's file. Invalid/stale changes cannot commit a
partial revision or consume a control request ID.

Keep legacy config serialization, state digests and INFO output unchanged until a
parameter update occurs. The read-only parameter query also works on revision zero.
The optional state/record fields are omitted before an update. Older readers refuse
the new input/action and subsequent new record field; no silent migration or
reinterpretation occurs. Market archival and order retirement retain their current
record versions and cannot discard parameter history from the journal.

## Mechanism, alternatives and verification

Use one bounded edge module for document validation, projection, fingerprinting
and application. Existing pure strategy functions receive resolved numeric Params;
they do not read files, clocks, environment or control messages. No dependencies,
threads, queues, unsafe code or background file watchers are added. A watcher or
implicit environment override was rejected because replay would not know exactly
which settings caused a decision. Resetting an account to change settings was
rejected because it loses unresolved shared exposure.

Validate independent two-asset fee/reservation examples, changed quote/size/risk
behavior after resume, lower limits with existing inventory, old-fill finality
after fee changes, invalid/stale/duplicate requests, A→B→A, and malformed documents.
Real control processes must update an existing paused service, resume with changed
behavior, preserve balances through restart, and recover a committed update after
SIGKILL. Verify old-binary prefix parity/refusal and all old golden scenarios.
Snapshots and decision parameter hashes must survive recorded replay, resimulation,
market rollover and archive reconstruction. No profitability or fill calibration
claim follows from these synthetic examples.
