# Shared order risk validation

Base `30d354e`. [Validation manifest](validation.json) binds the source patch,
commands, binaries and report hashes. Authenticated, manual paper and paired
paper now use the same `pm-risk::OrderRisk` for financial progress and remaining
reservations. Their former mutable execution counters/cash-cap/spent fields are
removed; old JSON output and durable execution decisions are projections.

The ledger transition carries immutable order/instrument/side/amount identity
and an increasing internal revision. Risk rejects a reused transition before
changing counters. A fresh repeated venue notification has a new revision but
unchanged canonical progress, so it cannot consume funds twice. These revisions
are reconstructed state, not journal fields or send authority.

Pure amount tests cover partial matched quantities without receipts, holds after
terminal cancellation, provisional credits, gross fees after reversal, first-seen
reversal, discovery cursors, collateral budgets, explicit rounding allowances,
cash-ceiling exhaustion, share-fee holds, wrong identity and overflow atomicity.
Gross-term recovery also checks zero net proceeds/inventory and integer bounds.
Quantity-only contracts reject requests for an untracked gross-cash total.

The final source passed workspace CI (530 test pass occurrences, two explicitly
ignored stress tests), all-feature engine library tests (117), core risk/ledger
tests (47), and release core/paper tests (70). These counts overlap and are not
a count of distinct tests. All-target/all-feature Clippy passed with warnings
denied. Default release, all-feature debug, streaming paper release and a
separate offline-only paper release were built from the final Rust sources.

The [debug](compatibility-debug.json) and [release](compatibility-release.json)
process reports use both old-to-new and new-to-old journal continuation. Each
covers 12 cases and 82 successful prefixes, with complete summaries equal in
both readers and no journal mutation from reading. Conflicts and deficits also
trigger 12 refused SELL attempts that otherwise have enough inventory, without
a venue request or a journal change. The old `Settlement(...)` fault strings
remain replayable.

The independent signed request/receipt fixtures cover
[EOA GTD release](authenticated-release-eoa.json),
[session FAK debug](authenticated-debug-budget.json),
[session FOK release](authenticated-release-session.json) and
[owner response-commit SIGKILL](authenticated-crash.json).
The compatibility runs write BUY with the retained executable and SELL with
the new one, checking both readers at seven boundaries including receipt
finality, qualification and credential-free replay.

[Paired debug](paired-debug.json) and [release](paired-release.json) retain the
six previous complete scenario results and state hashes, while comparing old
prefix/new continuation recovery and policy resimulation. Debug adds two
SIGKILL boundaries. [Manual paper debug](manual-paper-debug.json) and
[release](manual-paper-release.json) preserve both models' Decimal amount oracles
and old-reader recovery. The [continuous release service](stream-release.json)
retains one account through parameter changes, reconnection and offline restart.

This is a shared per-order financial owner. Transport/matcher lifecycle adapters,
the automatic live account owner, multi-instrument qualification and automatic
durable sends still need integration. There is no real fill calibration, Linux
runtime or sustained production/shadow-operation result here. All HTTP/RPC/WS
peers and keys are local fixtures; production placement remains held. Existing
optional stress tests and missing planned release roots are listed in the
manifest. [Design](../../SHARED_ORDER_RISK.md).
