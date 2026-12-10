# External redemption receipts

Design base `ebfad29`, 2026-11-29. Automatic rollover currently keeps spent
inventory forever: a public result cannot credit cash, and the authenticated
owner has no way to account for a redemption performed by an external tool.
The original rebuild plan section 2.6 keeps transaction submission in that tool.
This work supplies a read-only, journal-owned receipt import, not a transaction
sender. Production order placement remains held.

## Contract

Read the transaction through the existing two-provider receipt reader. Both
providers must agree on successful execution, canonical finalized block, account,
position amounts, cash and relevant log identities. Providers are trusted
witnesses, not cryptographic inclusion proofs. Bind them to the account's existing
balance-provider identities; accept no caller-provided cash or payout price.

The first supported route is ExchangeV3 / PositionManager through the documented
Router and BinaryModule or NegRiskModule. Require the module's PositionRedeemed
event to name the Router, registered position and account as recipient. Require
matching PositionManager transfers from that account to the exact module, and
matching pUSD mint transfers to that account. Reject other account cash/position
movements in the same transaction; never silently import a subset of a batch.
Verify module selection from the position's module byte. Match exact integer
amounts, including zero payouts and rounded fractional payouts; do not infer a
per-share price from them. Unrelated other-wallet logs do not affect the account.

Only full conversion of each affected local inventory is accepted initially;
each owned redemption event must burn a positive amount. Batches containing
zero-amount owned redemption calls are also rejected, even when other legs pay.
All its executions must be terminal, all affected orders terminal without holds,
and there must be no unaccounted discovery work. Every affected finalized fill
must be at or before the conversion's canonical block; equal heights require
equal block hashes. This checks the block cut, not intra-block transaction order.
A retained-history cut later than that block
cannot prove this ordering and holds import. Partial redemptions, direct module
calls and CTF adapters remain subsequent route work. These
are gaps in the full trading-system goal, not permission to treat it as complete.

The shared ledger gains one exact inventory-to-cash conversion operation. It
checks all inventories and cash before mutation, clears the specified shares,
adds the verified total cash once, and closes those instruments to new execution
identities. Existing duplicate executions keep their canonical behavior. Paper's
ratio-based redemption keeps its existing contract and output. The caller owns
durable conversion identity; the core must reject reusing a closed instrument.

Persist raw bounded RPC readings and the independently recomputed decision in
one new versioned reconcile record before changing money. A duplicate transaction
must match its entire normalized decision and is a no-op; a changed block, amount
or log identity fails before append. Replay re-verifies the evidence and decision
without credentials or network. Old readers must reject the new record. Existing
records and summaries omit the new empty state to preserve their digest bytes.

Retain at most 256 conversions, bounded by registered instruments, until market
retirement integrates them. Keep block anchors and exact share debits/cash credits
in balance-at-block reconstruction. Pre-redemption balance samples cannot release
new cash; refreshed samples and the existing authorization gates still apply.
New placements in a converted instrument fail at admission. No clearing of an
existing balance/alarm latch is implied by a valid redemption.

## Evidence and alternatives

The [current contract registry](https://docs.polymarket.com/resources/contracts)
and [position operations](https://docs.polymarket.com/trading/positions/manage)
were read on 2026-11-29. Router, BaseModule, Ids and ModuleIds are pinned to official
[source 741f8bbe](https://github.com/Polymarket/polymarket-v2-external/tree/741f8bbe88c3f29a1c55d1248a3dd411f622f111).
The event carries both burned shares and minted cash; Router moves the caller's
shares to the module first. ABI types are uint256 for PositionId, and the module
byte is the most significant byte. This is source/documentation evidence, not
deployed-bytecode or live-wallet qualification.

Crediting public resolution is insufficient. Adopting an RPC balance discrepancy
as income would hide deposits, transfers and missed trades. Inferring a rounded
rate from an exact payout loses money at fractional payouts. A separate cash
ledger would diverge from shared reservation and replay semantics.

Verify adversarial ABI/identity/finality cases, exact atomic conversion and fees,
duplicate/conflicting imports, old/new balance cuts, new-execution rejection,
restart/offline replay, and process death around commit. Include independent
loopback RPC acquisition; test Debug and Release. No live sends are necessary.

## PositionManager AutoRedeemer

The live WVM BTC5 owner scans finalized Polygon logs for the enrolled wallet and
position while the ledger carries filled shares. Each scan reads at most 500
blocks. The log supplies a candidate transaction hash. Two bound RPC providers
must agree on the finalized receipt before the owner credits it. The verifier
joins the wallet’s outgoing shares, the module burn and redemption, the pUSD
transfer to the wallet, and the AutoRedeemer payout event in log order. Other
participants in a batch can hold exactly the same position. Replaying the
journal applies each conversion once.

The BTC5 owner stops placement at its existing deadline. On an ordinary close it
continues accounting for held shares and checks two matching balance reads for
resident converted positions. The December 9 and 10 Ireland regression cases
exercise two wallets’ transfers within each batch using the official
[Polymarket contracts](https://docs.polymarket.com/resources/contracts).

## Operator interface

Automatic cycle accounts also support a running-service
[request/result workflow](AUTOMATION_REDEMPTION.md#operator-workflow). For the Router route, once an
outbox request exists, its transaction must be reported against that request
before either receipt import path can account for the affected positions.

After an external tool has completed a supported redemption, stop the service
and import its transaction hash using the already-bound balance providers:

```sh
pm-engine redeem-receipt ACCOUNT_DIR 0xTRANSACTION_HASH PROVIDERS.json
pm-engine info ACCOUNT_DIR
```

`PROVIDERS.json` has the existing `{"providers":["https://...","https://..."]}`
shape. The command performs only chain ID, transaction receipt, finalized head
and canonical block reads. It needs no wallet key or CLOB credentials. The
account's exclusive journal lock prevents concurrent service/import writers.
The command returns the normal account summary with a `redemptions` array:
transaction and block identities, exact total cash, and per-position cash/share
amounts. Detailed log indices remain in the journal decision so control summaries
stay bounded as conversions accumulate. An exact retry writes nothing. Conflicting
finalized evidence fails, leaves the journal unchanged and requires investigation.

Resume the normal read worker to refresh balances and authorization. The ledger
credit alone does not qualify those funds for a new order. Existing latched
balance pauses still require their normal healthy-read and operator-resume
procedure. Converted instruments reject new order identities and new executions;
known execution retries remain harmless. Market/instrument retirement is separate
unfinished work; a successful conversion currently leaves its qualification and
identity records resident.

Full-size Router conversions with positive amounts in every owned event are
supported for BinaryModule and NegRiskModule.
CTF adapters, partial conversions and direct module invocation are
rejected. A transaction mixing unrelated account transfers with redemption is
also rejected. Use an external tool's isolated redemption transaction; this
engine does not generate, sign or submit it. Production qualification stays false.

Reproduce the protocol/crash gate with a frozen pre-redemption reader:

```sh
PM_REDEMPTION_LEGACY_ENGINE=/path/to/old/pm-engine \
PM_REDEMPTION_EVIDENCE_DIR=/tmp/redemption-evidence \
bash scripts/ci_redemption.sh
```

The recipe freezes Debug and Release binaries before running independent loopback
RPC peers. The preceding reader must accept the seeded signed-account prefix
and refuse the first conversion record. Source evidence does not establish actual
deployed code, wallet permissions, RPC independence, profitability or live fills.
