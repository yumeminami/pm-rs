# One execution ledger for paper and authenticated accounts

Design, 2026-11-29, base `a817d53`. Plan section 2 requires the same strategy,
OMS, risk and ledger in paper/live, with only the execution adapter changing.
That destination remains incomplete. The next structural step removes the
duplicate single-instrument execution owner, instead of introducing a third
account implementation or funding separate accounts for each outcome.

## Ownership and transition

`pm-ledger::PortfolioBook` becomes the sole execution index and settlement money
owner in authenticated accounts, manual paper and paired automatic paper. It
already owns one cash asset, instrument inventories and immutable execution-key
bindings. The old `ExecutionBook` implementation is removed; existing focused
identity/capacity tests move to the common book rather than losing their cases.
Format-1's limit-price ledger remains an explicit historical compatibility path.
The unpublished workspace Rust API deliberately removes `ExecutionBook`; no
alias preserves a hidden single-instrument owner. Durable formats, CLI commands
and account outputs remain compatible. No new serialized projection is added.

Add a pure projection result produced by the same checked prepare function used
to commit an observation. It contains the prior canonical settlement state, the
new canonical row, projected cash/instrument ledger and effect. Callers can
inspect it, but cannot apply a stale projection: observation always validates
against the current owner before committing. Preview never changes balances,
execution slots or instrument bindings. There is no external side effect or
send authority in this type.

The live owner consumes this projection for execution counters, reversal and
funding preflight. Paper adapters supply their explicit simulated evidence and
derive displayed finality from the canonical result. Neither a stream's claimed
finality nor an ignored late notification can overwrite the ledger's state.
Order holds, venue receipts and strategy metadata remain in their existing
owners for now; this work must not claim those are already unified.

## Persistence and limits

Current single-instrument opening schemas retain their bound instrument; this
change does not grant authority to trade arbitrary extra instruments or alter
balance qualification. Their internal financial owner uses the same actual
instrument-keyed book as paired accounts. Keep the 4096 execution capacity,
existing instrument capacities, immutable identities and whole-account cash.
Verified deficits remain representable and continue to inhibit new risk.

No journal schema changes are needed if the existing transitions and recorded
decisions remain identical. In particular, legacy live execution fault strings
are persisted decisions: translate shared-book settlement/capacity errors at
that old schema boundary, not by retaining a separate booking implementation.
Replay must verify both successful and failed historical decisions. Keep all
existing fee, provisional-credit, receipt-anchor, reversal and archival checks.

## Verification and remaining destination

Exercise side-by-side immutable old/new executables on execution-bearing logs,
including provisional, final, reversed, duplicate, late stream and conflicting
finality cases. Compare complete account output and unchanged replay on both
readers, including failure records. Verify projection versus committed results,
cross-instrument cash, identity binding, capacity and overflow atomicity in the
pure core. Run real-process paper and authenticated loopback checks, signing
oracles, crash recovery, and the paired regression scenarios.

The full end state still needs the common order/risk owner and automatic live
adapter, verified multi-instrument balance/authorization qualification, durable
send integration, calibration, sustained operation, Linux and planned release
artifacts. Production sends stay held. No new dependency, background task,
credential path or generic venue framework is needed for this ledger change.

## Reproduction

Retain an independently built executable from base `a817d53` before building
this change. For paper compatibility it needs `paired-stream,paper`; the crash
checks need `--all-features`. Use separate output directories so subsequent
feature builds do not overwrite the old executable. Recorded binary identities
and results are in [shared-ledger evidence](evidence/shared-ledger/README.md).

```sh
cargo test -p pm-ledger -p pm-engine --all-features --locked
scripts/ci.sh
python3 scripts/smoke_execution_compat.py --binary NEW_ENGINE --legacy-binary OLD_ENGINE --venue target/debug/pm-mock-exchange --output compatibility.json
python3 scripts/smoke_v3.py --binary NEW_ENGINE --legacy-binary OLD_ENGINE --mode session --buy-kind FAK
python3 scripts/smoke_paired.py --binary NEW_PAPER --legacy-binary OLD_PAPER --output paired.json
python3 scripts/smoke_paper.py --binary NEW_PAPER --legacy-binary OLD_PAPER
```

The execution compatibility fixture runs both writer directions: old prefix,
new continuation, and new prefix, old continuation. Both binaries read every
successful prefix and journal segments must remain byte-identical across those
reads. Explicit amounts cover provisional credit, two fee assets, finality,
reversal before/after observation, duplicate and late notifications, economic
conflicts, conflicting finality and a verified negative cash balance. The signed
V3 fixture separately covers collateral-budget accounting, receipt provenance
and qualification after BUY/SELL. Paper fixtures retain their numeric oracles
and compare real old/new readers and policy resimulation.

The change includes more than 400 net source lines because it removes a money
owner and must exercise existing durable decisions across two executables.
Most additions are identity/projection tests and the independent process oracle;
they do not enter the production dependency graph. Existing pure settlement
algebra, matcher, strategy and journal formats are retained.
