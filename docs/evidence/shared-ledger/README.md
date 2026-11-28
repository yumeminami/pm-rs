# Shared execution ledger validation

Base: `a817d53`. The [manifest](validation.json) records the exact source patch,
toolchain, binaries, reports and commands. This removes the separate
`ExecutionBook` implementation: authenticated execution, manual paper and paired
paper now commit execution money and identity through `PortfolioBook`.
Format-1 limit-price accounting remains an explicit historical compatibility
path. Order, risk and strategy ownership are still not fully shared.

## Money and historical decisions

The [debug](compatibility-debug.json) and [release](compatibility-release.json)
process checks each exercise 12 scenarios and 82 successful journal prefixes.
One direction starts with the retained old executable and continues with the
new one; the other starts new and continues old. Every prefix must produce the
same full account summary in both readers, without changing journal bytes.

Independent expected amounts cover:

- A provisional BUY consumes 2.03 cash, including .03 cash fees, and exposes
  4.9 shares after a .1 share fee. Those incoming shares remain unavailable.
- Direct finality makes those same shares available. Duplicate receipts and
  late stream claims neither repeat fees nor reverse terminal money.
- A subsequent 4.9-share SELL returns 2.20 less .02 cash fees: final cash 10.15,
  zero inventory, .05 cumulative cash fees and .1 share fees.
- A reversal restores the opening balances once, including when reversal is
  the first observation. Order reconciliation still has to release its hold.
- Changed economics and conflicting direct finality preserve booked money,
  raise the alarm and retain the old persisted `Settlement(...)` fault text.
- A late 6-share execution after cancel remains booked even when it creates
  -.54 cash; the deficit remains visible. For both conflicts and deficits, both
  executables reject a fresh SELL that has sufficient inventory, with no venue
  request or journal change. This checks the alarm gate directly: format-2's
  separate journal `placement_hold` flag does not represent every risk hold.

Pure core tests separately check that preview cannot publish money or consume
identity, an intervening instrument's cash is retained on commit, a full book
can update a known fill, wrong-instrument reuse is rejected, and arithmetic
failure leaves both money and the execution slot unchanged. All prior focused
execution-identity/capacity cases remain, under the shared owner.

## Authenticated and paper paths

The V3 checks use public fixture keys and local HTTP/RPC peers. They verify exact
SDK order/signature fields, request authentication, receipt provenance, balances,
wallet authorization and credential-free replay. Each compatibility run writes
BUY with the retained executable and SELL with the new executable, comparing
both readers at seven meaningful boundaries. Reports cover
[EOA GTD release](authenticated-release-eoa.json),
[session FAK debug](authenticated-debug-budget.json) and
[session FOK release](authenticated-release-session.json).
The [owner SIGKILL case](authenticated-crash.json) kills the new process after
response commit and verifies keyless recovery without resending.

The [paired debug](paired-debug.json) and [paired release](paired-release.json)
checks preserve all six prior scenario results and state hashes. They write old
prefixes, continue with the new owner, and compare both journal recovery and
policy resimulation; debug additionally kills at two durable boundaries.
[Manual paper debug](manual-paper-debug.json) and
[release](manual-paper-release.json) retain explicit Decimal amount oracles for
both models, verify old readers, and restart paused with the same funds.
The [continuous paired release service](stream-release.json) keeps one account
through effective-parameter changes, reconnects, restart and offline replay.

## Qualification boundary

All orders and receipts in these reports are synthetic. There is no production
order, real wallet transaction, accepted-mainnet-order qualification, real fill
calibration, Linux execution or sustained shadow-operation result here.
Production placement stays held. The dependency counts remain 16 direct and
100 packages in the scoped workspace tree; planned `pm-kill` and `pm-recorder`
release roots are still absent. The full default gate leaves its two existing
opt-in stress tests skipped; the manifest names them.

This establishes one execution ledger and canonical settlement projection. The
next structural work is the shared order/risk owner and automatic live adapter,
with multi-instrument balance/authorization qualification and durable send
authority. [Design and reproduction](../../SHARED_EXECUTION_LEDGER.md).
