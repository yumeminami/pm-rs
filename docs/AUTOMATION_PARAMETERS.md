# Effective parameters in the authenticated owner

Design before implementation, base `12e6bc1`, 2026-11-29.

## Required behavior

One running automatic account must accept complete BTC/ETH parameter profiles
without rebuilding its cash ledger, dropping inventory or changing old execution
amounts. Reuse the paired account's document schema and validation. Opening
parameters remain the fallback until an explicit recorded update. A label is not
proof of current venue fees, deployment settings or FVM parity.

The current control session and previous effective fingerprint authorize an
update. Require both strategy and runtime pause, no cancel-all in progress, and
all resident orders terminal, debt-free and zero-hold. Historical pending financial
work also holds an update. Lower limits may be below settled exposure; retain that
exposure and apply the new room only to subsequent decisions. Do not implicitly
resume or cancel on the caller's behalf.

## State and publication

Move only the existing typed document, profile, applied revision and fingerprint
helpers into the shared strategy runtime. Preserve the paired wire representation,
errors and hash bytes. Authenticated updates record the full document, expected
fingerprint, runtime session, kernel peer UID and control request ID as a strategy
input. Bind the applied revision to its sequence and time. Include nonempty
effective parameters in account/state digests; omit absent fields so old histories
keep their exact output. A→B→A creates a new revision and cannot reuse an old hash.

Plan and validate on a data-only account snapshot, append and commit the existing
automation record, then publish. Record failures before/after this commit are
covered by the existing fault hooks. Replay applies committed input and operations;
resimulation uses the historical document, never a current file. Old readers must
reject the new input. No extra worker, dependency, file watcher or secret is needed.

The read-only `auto-parameters` control query returns the effective document and
fingerprint. `auto-configure` accepts a bounded document's text through the local
control protocol, not a server-side file path. Normal session/UID/deadline/STOP
checks remain. Manual paper and paired services reject these automatic-only
commands. A lost success reply is resolved by querying the applied revision.

## Acceptance

Exercise different BTC/ETH sizes, edge/shrink/fee inputs and market limits while
sharing account-wide limits. Check active/sent/cancel-pending and cold financial
work refusal, malformed or stale documents, no-op and ABA protection, preserved
balances/fees, exact replay/resimulation and real SIGKILL on both commit sides.
Use the actual engine/control service to update parameters and observe changed
signed order quantities after resume, then restart without parameter files.
Keep old paired fixtures and authenticated prefixes byte-compatible, and run
Debug, Release, default and relevant feature checks. These tests do not qualify
live trading, current fee accuracy or FVM-level profitability.

## Operator workflow

Build `pm-engine` and `pm-ctl` with `auto-strategy`. Use the current
`runtime.session` from INFO and unique control IDs. Query the opening/effective
document, edit its complete `document` object, then pause and wait for definitive
order drain. Cancellation requests and elapsed time do not prove zero exposure.

```sh
pm-ctl info /private/experiment/control.sock
pm-ctl auto-parameters /private/experiment/control.sock
pm-ctl pause /private/experiment/control.sock SESSION params-pause-001 change-parameters
pm-ctl auto-configure /private/experiment/control.sock SESSION params-change-001 EXPECTED_SHA256 /private/experiment/parameters.json
pm-ctl auto-parameters /private/experiment/control.sock
pm-ctl resume /private/experiment/control.sock SESSION params-resume-001 experiment-review
```

The document fields and integer units are the same as
[the paired parameter contract](PAIRED_PARAMETERS.md#inspect-and-edit).
`EXPECTED_SHA256` is the current query's `sha256`; the file contains only the
complete document, not the query envelope. File size is at most 8192 bytes and
the encoded control request is still limited to 16 KiB. The server parses typed
JSON, rejecting duplicate/unknown fields and invalid bounds. Changes to JSON
whitespace or key order do not change the typed document or fingerprint.
The service also attaches its usual stream/maintenance diagnostics to successful
responses. Compare the parameter fields, not those changing diagnostics, when
checking that a revision survived a pause or restart.

`invalid-parameters` means parsing or validation failed.
`parameter-update-rejected` includes a running/undrained account, pending
financial scans, stale fingerprint or unchanged document. Read scans may start
between INFO and the update; an explicit refusal leaves the revision unchanged.
After a timeout or lost reply, query the effective revision before deciding on a
new request. Never infer failure from a missing success response. The recorded
session, peer UID and request ID identify the operator action; the current
fingerprint and revision provide stale-update/ABA protection.

After shutting down the owner, `pm-engine auto-parameters JOURNAL` reads the
effective document and fingerprint without credentials or a parameter file.
`pm-engine auto-resimulate JOURNAL` verifies decisions against historical
documents. `auto-apply` refuses parameter mutations: updates use the running
control session. Restart preserves the document but starts paused and still
requires fresh source and financial qualifications.

## Reproduction

`scripts/ci_auto.sh` now includes Debug/Release parameter service and SIGKILL
acceptance in the existing authenticated-strategy job. The fault executable is
compiled separately with `fault-injection`; service binaries use only
`auto-strategy`. Local results and limitations are recorded in
[the validation record](evidence/automation-parameters/README.md).
