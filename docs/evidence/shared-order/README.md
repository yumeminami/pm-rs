# Shared order lifecycle validation

Base `5fb4bbb`. The [manifest](validation.json) binds the source patch, build
commands, executable hashes and raw process reports. Authenticated execution,
manual paper and paired paper now own the same `pm-oms::Order`; its state and
risk are private. Paper phases and paired remaining quantities are projections.

The order owner tests check state/risk terminality for every reachable state,
missing execution holds after cancellation, ambiguous cancel replies, late
provisional/final receipts, canonical reversal, reused transitions, preparation
with consumed risk, rejection after acceptance, and atomic invalid observations.
The existing evidence matrix includes Rejected and separately checks the new
refusal event against every state. These are local deterministic checks, not
proof of the complete planned revival/quarantine rules.

Final-source checks passed: workspace CI (536 test pass occurrences, two
explicitly ignored stress tests), all-feature engine library tests (117),
OMS/risk/ledger tests (84), and release core/paper tests (107). Counts overlap;
they are not distinct-test totals. All-target/all-feature Clippy passed with
warnings denied. Default release, all-feature debug, streaming paper release
and a separate offline paper release were built from the final Rust sources.

The [debug](compatibility-debug.json) and [release](compatibility-release.json)
fixtures run both old/new writer directions and compare both readers at every
successful prefix. Their cases include terminal holds, reversal, duplicate and
late evidence, conflicting finality and negative cash. Refused SELL attempts
must neither contact the venue nor change the journal.

Independent signed request/receipt fixtures exercise [session FAK debug](authenticated-debug-budget.json),
[EOA GTD release](authenticated-release-eoa.json),
[session FOK release](authenticated-release-session.json), and an
[owner response-commit crash](authenticated-crash.json). The compatibility runs
continue an old BUY with a new SELL and compare both readers, including recovery
without credentials. Request bytes and qualification remain checked.

[Paired debug](paired-debug.json) and [release](paired-release.json) preserve the
previous six complete scenario results and state hashes; debug adds two SIGKILL
boundaries. [Manual paper debug](manual-paper-debug.json) and
[release](manual-paper-release.json) retain both models' independent Decimal
amount expectations and old-reader recovery. The [continuous release service](stream-release.json)
checks parameter changes, reconnection, account continuity and offline restart
using a separately built offline executable.

No real credentials or orders are used. The automatic live account owner,
multi-instrument qualification, automatic durable sends, full evidence-gated
revival/quarantine, real fill calibration, sustained operation, Linux and the
planned release artifacts remain outstanding. Production placement remains held.
See the [design](../../SHARED_ORDER_LIFECYCLE.md) for ownership and authority.
