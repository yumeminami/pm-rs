# Effective parameters in the existing paired account

The paired paper owner supports complete BTC/ETH profiles, shared account limits
and recorded parameter revisions. Both offline inputs and the running service
use the same transition. This remains uncalibrated paper execution; the document
reference is an operator-supplied label, not proof of current deployment settings
or venue fees. The [design](PAIRED_PARAMETER_DESIGN.md) describes the boundary.

## Inspect and edit

`paired-parameters` returns `revision`, `previous`, `sequence`, `at_ms`, `document`
and `sha256`. The fingerprint covers the canonical typed document plus revision,
predecessor and application sequence/time. Changes to JSON whitespace or object
key order do not change the typed document. The market registry, prices and cash
do not change the effective fingerprint. Returning to a previous document creates
a new revision, so an old fingerprint cannot authorize A→B→A updates.

An existing opening configuration projects to revision zero: its original global
`params` apply identically to BTC and ETH. Querying it does not append an event.
Use the returned `document` as the complete starting point for an edit. The
[example](../examples/paired-parameters.json) uses synthetic amounts and rates;
it must not be treated as verified live configuration.

Document version 1 requires exactly two profiles in `btc`, `eth` order, including
an asset that has no current market. Each profile supplies:

| Field | Unit and bounds |
| --- | --- |
| `shrink_ppt`, `delta_ppt`, `maker_edge_ppt`, `taker_edge_ppt`, `fee_rate_ppt` | Integer parts per trillion, 0 through 1,000,000,000,000 |
| `base_qty_micros`, `market_net_micros` | Positive integer share micros |
| `market_cost_micros` | Positive integer collateral micros |

`total_net_micros` and `total_cost_micros` are positive, shared account limits at
the document root. `reference` is 1–128 ASCII graphic bytes. All fields are
required; unknown or duplicate fields, missing/extra/reordered profiles, floats
and negative/out-of-range values are rejected. The UTF-8 document is at most
8192 bytes; the existing 16 KiB control request limit also applies to its JSON
encoding. The server receives document text, never a path to a server-side file.

The optional root `v3_budget_taker` extension selects [cash-budget FOKs](PAIRED_BUDGET_TAKER.md).
It acknowledges nominal share targets, specifies BTC/ETH per-order gross cash caps
(whole cents; zero disables one symbol), and reserves a fee-rate bound. Price
improvement can deliver more than the nominal share target. Makers remain share
orders; omitting the extension preserves the original fixed-share paper policy.

## Running service

Use the current `sources.runtime.session` from INFO, a unique request ID for each
mutating command, and the `sha256` returned by the latest parameter query.

```sh
pm-ctl paired-parameters /private/experiment/control.sock
pm-ctl pause /private/experiment/control.sock SESSION params-pause-001 change-parameters
# Save the edited complete document to /private/experiment/parameters.json.
pm-ctl paired-configure /private/experiment/control.sock SESSION params-change-001 EXPECTED_SHA256 /private/experiment/parameters.json
pm-ctl paired-parameters /private/experiment/control.sock
pm-ctl resume /private/experiment/control.sock SESSION params-resume-001 experiment-review
```

The account must be paused with no waiting/live order objects. Current paper pause
completes simulated cancellation. The update preserves inventory, pending finality,
cash, already booked fees, references, source sessions, market history and pause.
It does not resume. Normal time advancement can still mature a previously due
paper settlement. A lower limit can be below existing exposure: the existing
position stays and new orders must fit the remaining risk room. Only subsequent
decisions, holds and fills use new numbers; finality/reversal of prior rows uses
the amounts already recorded in those rows. The authenticated owner's separate
[automatic parameter workflow](AUTOMATION_PARAMETERS.md) requires definitive
exchange drain evidence and uses the same typed parameter document.

Stale fingerprints, identical documents, malformed inputs and reused request IDs
are refused. Invalid requests do not append a parameter event or consume their
control ID. Kernel UID, session, STOP, bounded queue and deadline checks remain.
Manual paper and live control services reject these paired-only actions.

## Offline owner and recovery

Before the first streaming session, use an explicit nondecreasing timestamp on
the recorded input timeline (milliseconds, at least 1000):

```sh
pm-engine paired-parameters /private/experiment/journal
pm-engine paired-configure /private/experiment/journal AT_MS EXPECTED_SHA256 /private/experiment/parameters.json
pm-engine paired-resim /private/experiment/journal
```

After a streaming session exists, configuration changes must use its control
channel; offline normalized updates cannot bypass session authorization. Reading
and resimulation need no credential file or network connection. INFO gains
`effective_parameters` after the first update and reports the active `parameter_ref`;
`config_sha256` continues to identify the opening configuration/current registry.
Use the effective fingerprint to compare strategy settings.

Updates are planned on a clone, committed to PMJ1, then published. Every record
after the first update includes the effective parameter hash, which recovery and
resimulation check before interpreting its decisions. Committed inputs contain
the actual document, so changing or removing today's parameter file cannot alter
historical replay. Market rollover and archival retain the revision and its journal
history. Before the first update, old record serialization, state digests and INFO
remain unchanged. Executables predating parameter revisions refuse those events;
executables with parameters but without the paired budget adapter refuse a budget
profile at configuration/replay. Neither may silently reinterpret the new contract.

On a lost control response, query the effective revision before deciding whether
another update is needed. A successful commit can survive without a success reply;
do not retry automatically with a new fingerprint. Restart still pauses and needs
fresh source coverage. No silent file watcher or implicit environment override runs.

## Reproducible checks

```sh
cargo build -p pm-engine --features paired-paper --locked
python3 scripts/smoke_paired_parameters.py --binary target/debug/pm-engine --legacy-binary /path/to/777c21b/pm-engine
bash scripts/ci_paired_stream.sh
```

The first proof compares old/new prefix recovery, actual two-asset simulated fees,
same-account updates, unchanged old-fill finality, lower limits, rejected malformed
updates, retry/ABA behavior and deterministic resimulation. The stream gate runs
real engine/control processes against local synthetic peers, changes quote size
with inventory retained, restarts and kills after durable parameter commit before
publication. These prove causal accounting and persistence behavior, not real fill
quality, current fee accuracy, Linux qualification or trading profitability.

Recorded results and executable identities are in the
[local validation record](evidence/parameters/README.md).
