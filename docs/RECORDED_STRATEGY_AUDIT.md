# Recorded strategy audit

Design, 2026-11-29, base `cd7e8be`. The next comparison must use the inputs
actually observed by the account owner, including prior legs' reservations and
fills. Independently generated one-leg fixtures do not establish this property.

## Contract

`paired-audit DIR OUTPUT.jsonl` exclusively opens an existing paper journal and
resimulates it using its recorded inputs and parameters. It exports model inputs,
the pre-operation portfolio/book of each evaluated policy call, its pure result,
and the resulting execution-adapter decisions. A final complete record is emitted
only after every recorded decision, execution row and state digest has matched.
There is no second matcher, portfolio, policy loop or external I/O to a venue.

The ordinary journal loader already owns repair and the derived archive cache;
the audit uses that same loader. Run it on a stopped journal or a copy, not on an
active service. It does not append events. The separate output must not exist,
must be outside the journal directory, and is removed on any handled failure.
Output is streamed with a 256 MiB bound. A process kill can leave an incomplete
artifact; consumers must require the final completion record and a successful
audit exit. Inputs and outputs are public market/unsigned paper state only.

The shared runtime gets a default no-op observation hook immediately after each
pure maker/taker evaluation, before applying any operation. Only the offline
wrapper serializes observations. Normal and authenticated owners retain their
existing behavior, wire records and digests. Export errors abort this replay;
they cannot release a request or modify an account event.

Alternatives: reconstructing portfolios from JSON would create a second account;
calling the one-leg oracle on initial balances would miss sequential effects;
persisting diagnostic cases in the live journal would change the durable schema
and add substantial write traffic. None is necessary for this offline audit.

## Interpretation and data qualification

Python functions remain AST-extracted from the hash-pinned r4 files. Compare
each policy using the same recorded Rust pre-state. This measures conditional
policy conformance, not an independent Python portfolio/matching implementation.
Compare model values with the existing fixed numerical tolerances. Account
replay/resimulation and fill calibration remain separate checks.

The legacy recorder labels every non-TWAP topic `spot`. A SQLite `kind=spot`
column is therefore insufficient provider evidence. Preserve the original topic,
exact price availability, source and receive timestamps, history deduplication,
book truncation and polling gaps. Never upgrade a legacy topic or sampled HTTP
book into authenticated Chainlink or a complete execution tape. Do not backdate
an observation to its event timestamp or invent missing book/trade events.

Historical inputs selected for conformance are development diagnostics. No target
wallet labels, settlement outcomes or parameter search are needed. Missing
provenance and coverage must prevent qualification as FVM strategy evidence even
when numerical comparisons pass. Fresh strategy evaluation remains outstanding.

## Verification

Check that exported calls observe earlier legs' reservations, that the final
digest equals ordinary resimulation, that invalid journals and output failures
do not yield complete artifacts, and that existing output paths are preserved.
Run Debug and Release, existing pinned Python comparisons, and relevant paired
and authenticated regression tests. Existing frozen journals must still load
and resimulate without byte changes.

## Run

```sh
cargo build --release -p pm-engine --features paired-paper --locked
target/release/pm-engine paired-audit /path/to/stopped-journal /tmp/audit.jsonl
python3 scripts/compare_paired_audit.py /tmp/audit.jsonl --output /tmp/comparison.json
```

The comparator checks completion, record order and counts. It reports held model
valuations separately, then compares available model values and every evaluated
maker/taker policy. `passed` means no observed mismatch; `conformance_status`
is `no_ready_model` when the replay never exercises an available model. All-invalid
decisions must not be presented as successful trading-policy qualification.
The Python oracle is import-safe and shared with the existing 1,047 model and
1,409 policy comparisons. It only supplies the original functions with explicit
clock/book/portfolio inputs. It does not import Python services.

Legacy recorder export, run where the files reside with read access:

```sh
python3 scripts/export_legacy_strategy.py \
  --capture /path/to/closed-hour.jsonl.gz \
  --reference-db /path/to/chainlink.db --start-s 1795593900 > source.jsonl
python3 scripts/replay_recorded_strategy.py source.jsonl --output /tmp/quality-check
```

The second command exits **2** and writes only `quality.json`: this legacy format
lacks the source/arrival/execution evidence needed for strategy validation.
For an explicitly unqualified engineering diagnostic, add `--legacy-diagnostic`
and `--binary /path/to/pm-engine`, using a fresh output directory. It initializes
a separate synthetic paper account, installs fixed historical r4 WVM parameters,
imports receive-time observations with a documented 250 ms scheduler, then
requires ordinary recovery, resimulation and the observed-state comparison.
No target trade or settlement labels enter the export. Unsupported dynamic tick
changes fence both books instead of retaining an incorrect placement grid.

The [first real-input evidence](evidence/recorded-strategy-audit/README.md)
records a failed data qualification, not ready-model parity or trading returns.
