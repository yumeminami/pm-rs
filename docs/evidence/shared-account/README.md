# Shared execution account validation

Base `0c8c5fc`. The [manifest](validation.json) binds the source patch, build
commands, executable hashes and raw process reports. Authenticated execution,
manual paper and paired paper now use one account implementation that owns
private ledger and managed orders. Executions validate both projections before
publishing either. Cycle finality uses that same transaction.

Nine focused account tests use independent amount/failure expectations for
callback rejection, ledger and order overflow, immutable terms, duplicate and
final/reversed evidence, fresh projections after intervening work, global cash
and per-instrument shares, discovery/legacy reservations, wide reserve sums,
admission bounds, retirement debt, late known executions and archive ownership.
One authenticated regression rejects malformed receipt identities before money,
order progress or receipt-source metadata can change. Direct finalized executions
cannot be reversed; tests exercise separate provisional branches.

Final-source checks passed: workspace CI (546 test pass occurrences, two
explicitly ignored stress tests), all-feature engine library tests (127),
OMS/risk/ledger tests (84), and release core/account/paper tests (117). Counts
overlap and are not distinct-test totals. All-target/all-feature Clippy passed
with warnings denied. Default release, all-feature debug, streaming paper
release and a separate offline paper release were built from the same Rust
sources. The release checks include the new transaction and receipt regressions.

The [debug](compatibility-debug.json) and [release](compatibility-release.json)
fixtures run both old/new writer directions and compare both readers at every
successful prefix. Refused SELL attempts must leave both venue and journal
untouched. These include negative balances, missing execution holds, duplicate
and late evidence, reversal and conflicting finality.

Signed request/receipt fixtures cover [session FAK debug](authenticated-debug-budget.json),
[EOA GTD release](authenticated-release-eoa.json),
[session FOK release](authenticated-release-session.json), and an
[owner response-commit crash](authenticated-crash.json). Cross-version runs
continue an old BUY with a new SELL and recover without credentials.

[Paired debug](paired-debug.json) and [release](paired-release.json) compare the
six complete prior scenarios and hashes; debug adds two SIGKILL boundaries.
[Manual paper debug](manual-paper-debug.json) and [release](manual-paper-release.json)
use independent Decimal amount expectations and old-reader recovery.
The [continuous release service](stream-release.json) checks parameter changes,
reconnection, account continuity and a separately built offline executable.

No real credentials or orders are used. The shared automatic service/dispatch
loop, multi-instrument live qualification, durable automatic sends, full
evidence-gated revival/quarantine, real fill calibration, sustained operation,
Linux and planned release artifacts remain outstanding. Production placement
remains held. See [design](../../SHARED_EXECUTION_ACCOUNT.md) for boundaries.
