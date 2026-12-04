# Crypto Quant Trading System

Shared Rust core for Polymarket, OKX, and Hyperliquid. The Cargo workspace
contains the execution engine, strategy and risk logic, market feeds, and
durable ledgers. Each venue runs in its own process with its own account state.

| Path | Responsibility |
| --- | --- |
| `crates/pm-engine`, `crates/pm-ctl` | Execution, service ownership, and local operator commands |
| `crates/pm-oms`, `crates/pm-risk`, `crates/pm-ledger`, `crates/pm-journal` | Shared strategy, risk, accounting, and durable records |
| `crates/pm-feeds`, `crates/pm-venue`, `crates/pm-recorder` | Exchange feeds, Polymarket CLOB adapter, and market capture |
| [`deploy/paper/`](deploy/paper/) | Public market monitor and separate OKX and Hyperliquid Paper services |

The [Dashboard and legacy Polymarket Paper app](https://github.com/yumeminami/polymarket)
consume public snapshots and read-only projections. See the
[Paper deployment layout](deploy/paper/README.md) for service and data paths.

## Execution engine

The integration branch now contains an executable order lifecycle, read-only
chain receipt verification and finalized balance reconciliation. The authenticated CLOB transport binds exact request
bytes to durable records and redacts signatures and credentials from format-4
journals. New order submission remains **loopback only** until live qualification
is implemented. The engine can initialize an account, sign and commit before
sending, cancel, query by hash, and reconstruct balances and holds after a crash.
It also provides a persistent execution service with a local `pm-ctl` client,
durable pause/resume and a STOP fence checked at actual socket writes.
An optional bounded read worker continuously discovers trades, books finalized
receipts and refreshes balances and wallet authorization while the service runs.
Due orders with the same asset and cursor now share one authenticated trade-page
read, while retaining per-order validation, late-fill holds and scan freshness.
[Shared reads and remaining history limits](docs/AUTHENTICATED_DISCOVERY_BATCHES.md).
Resident-order scans now publish ordinary discovery records in groups of at most
32 records / 2 MiB, preserving the three-second admission deadline and replay format.
[Commit bounds, recovery and measurements](docs/AUTHENTICATED_DISCOVERY_COMMITS.md).
History-enabled automatic accounts now retain verified terminal order contexts
outside the resident map and discover late fills through asset-scoped scans.
Local Debug and Release acceptance each covers 520 signed orders, crash recovery,
archived late receipts and exactly-once accounting.
[Authenticated history and acceptance evidence](docs/evidence/authenticated-history/README.md).
Verified terminal executions can now leave the resident ledger while retaining
exact money, fees and historical receipt identity. Local Debug and Release each
pass a 4,128-receipt scenario with pending-work SIGKILL recovery and exact offline
replay under the unchanged 60-second deadline. Debug recovery has little margin.
[Execution retention evidence and remaining limits](docs/evidence/recovery-history-pages/README.md).
Automatic cycles can now opt into closed-market retirement. Resolved, reconciled
empty markets leave the instrument registry and maintenance schedules while shared
cash, fees and cold identities remain. Old order queries continue through a closed
asset context. [Enrollment and contract](docs/AUTHENTICATED_MARKET_RETIREMENT.md),
[capacity and recovery evidence](docs/evidence/authenticated-market-history/README.md).
Bounded recovery duration, sustained operation and live qualification remain open.
External Router redemption receipts can now convert complete authenticated
PositionManager holdings into exact cash in the same account. Two bound RPC
providers must agree on finalized events and matching asset movements; cash
becomes spendable only through the existing balance and authorization gates.
[Receipt import, supported routes and remaining redemption work](docs/AUTHENTICATED_REDEMPTION.md).
[Local protocol/crash evidence and retained validation failures](docs/evidence/authenticated-redemption/README.md).
Automatic cycle accounts now retain durable redemption requests and accept
external-tool transaction results through the running local control service.
The read worker verifies and books receipts, then refreshes funds for later
windows. Public resolution and a reported transaction hash never credit cash.
[Request/result workflow and remaining limits](docs/AUTOMATION_REDEMPTION.md).
[Local acceptance and retained failures](docs/evidence/automation-redemption/README.md).
Verified converted legs now release their original acquisition cost from strategy
risk usage through explicit durable events. Turnover, cash, fees and financial
qualification remain intact. Both service profiles exercise the next window
under a one-unit collateral cost ceiling. [Cost release and limits](docs/AUTOMATION_COST_RELEASE.md)
and [local acceptance](docs/evidence/automation-cost/README.md).
Authenticated automatic accounts now accept complete BTC/ETH parameter revisions
through local control after pause and definitive order drain. The same cash,
inventory and historical fees remain; resumed orders use the recorded effective
profiles. Debug and Release service fixtures each verify changed signed size and
restart recovery. [Parameter workflow](docs/AUTOMATION_PARAMETERS.md) and
[local evidence](docs/evidence/automation-parameters/README.md).
The explicit [V3 cash-budget taker profile](docs/AUTOMATION_BUDGET_TAKER.md) connects
automatic FOK orders with independent cash/fee limits and nominal share targets.
Price improvement can exceed the share target; actual fills govern subsequent
inventory and cost. The [paired paper adapter](docs/PAIRED_BUDGET_TAKER.md) now uses
the same explicit budget profile, cash holds and actual-share accounting through
its existing matcher. Independent fill calibration and real-input evaluation remain open.
[FVM implementation scope and remaining work](docs/FVM_IMPLEMENTATION.md).
An experimental `market-stream` build adds a public order-book reader with
durable snapshot/delta replay; it currently observes data and does not run a strategy.
The experimental `paper` feature connects public inputs to conservative/optimistic
simulated fills, risk holds and provisional/final/reversed accounting, with durable
offline replay. It accepts unsigned manual intents and has no automatic strategy
or real-fill calibration. [Run a paper experiment](docs/PAPER_RUNBOOK.md).
An offline `strategy` feature now compares fixed-point fair value, shared portfolio
room, maker quoting and WVM taker proposals against a pinned local Python source
snapshot. The `paired-paper` feature now drives those decisions through one shared
account on recorded normalized inputs, including matching, explicit finality,
durable recovery and policy resimulation. The `paired-stream` feature connects
authenticated Chainlink reference prices and both public books to the same owner,
with durable sessions, pause/resume and offline recovery. An optional cycle policy
adds public market discovery, subscription rollover and explicit paper payouts
across finite windows. Paired logs now rotate in bounded, verified segments while
retaining input retry history and the same account. Terminal order objects are
archived without resetting active quotes, execution identities or funds; cumulative
order creation can exceed 512 while resident state stays bounded. Paid cycle markets
and terminal executions now leave the working set while retaining historical
identity, payout checks and account totals; lifetime history can exceed 128 markets
and 4096 fills. [Effective BTC/ETH parameters](docs/PAIRED_PARAMETERS.md) can be
changed in the same paused account, with revisions bound to recorded decisions.
An [offline paired audit](docs/RECORDED_STRATEGY_AUDIT.md) now exports the actual
pre-decision states from verified resimulation for pinned Python comparisons.
The first legacy historical window failed input qualification and produced no
ready model values; it does not establish real-input trading parity.
An independent [continuous recorder](docs/RECORDER_RUNBOOK.md), with
[real capture and failure evidence](docs/evidence/continuous-recorder/README.md), now captures both
public books with automatic rollover and optional authenticated reference facts.
Its bounded segmented files support strict read-only verification/export;
`books_only` captures cannot qualify a strategy comparison.
The [bounded capture replay adapter](docs/CAPTURE_REPLAY.md) preserves recorded
availability and source fences while feeding the same shared account and Python
audit. Qualified real reference input and independent fill calibration remain open.
The [native Linux acceptance](docs/evidence/linux-native/README.md) now verifies
both profiles under resource limits, reproduces the frozen macOS account state,
and exercises recorder/control/stream recovery plus a separate full SIGKILL matrix.
Packaged replay works without Git, and crash-test protocol output is stable under
one CPU. Production supervision and sustained qualification remain open.
Long-duration operation,
execution calibration and live qualification remain incomplete.
Authenticated execution, manual paper and paired paper now use the same
multi-instrument execution ledger. Canonical settlement transitions drive
confirmation, reversal and duplicate handling. They also use one per-order
risk owner for execution progress, fee allowances, missing fills and remaining
reservations. The same managed OMS order now applies lifecycle observations,
reversals and risk changes in all three paths; paper phases are output projections.
One execution account now owns the private order map and ledger in all three
paths. It validates execution changes before committing money and order progress
together, and sums cash reservations globally and share reservations per instrument.
Authenticated format-6 portfolio accounts now bind up to 256 instruments to that
same cash owner, with instrument-specific balance, authorization and market
records. Every bound balance and observed allowance/operator restriction applies
to shared funds, including while a token's challenge is being refreshed.
Existing signed transport and recovery handle both legs; the read worker
rotates over their qualifications. [Portfolio initialization and commands](docs/MULTI_INSTRUMENT_ACCOUNT.md).
The `auto-strategy` service now connects reference prices and both public books
to the same policy and authenticated account, with durable decisions and bounded
automatic dispatch. Discovery-driven bootstrap and bounded authenticated
market rollover now use this same account. Optional closed-market history reclaims
qualified completed windows. Full evidence-gated revival/quarantine and sustained
operation still need integration.
[Automatic market rollover](docs/AUTOMATION_CYCLE.md).
[Recovery cost and compatibility evidence](docs/evidence/automation-recovery/README.md).
Authenticated disk recovery now reads one frame at a time and streams whole-file
repair backups; held-order inventory upgrades read only the bounded cut suffix.
Authenticated order logs now rotate before a new buffered round would exhaust
a 64 MiB segment. Typed send authority, global order identities and placement
holds survive rotation and recovery. Offline `journal-info` and `journal-rotate`
inspect or seal the chain. Clean legacy reads keep their original files; once
a chain is published, older single-file binaries refuse it.
Account state, total disk usage and replay time still need retention work.
[Order-log format, recovery and operational limits](docs/AUTHENTICATED_LOG_SEGMENTS.md).
[Compatibility evidence and open Debug recovery gates](docs/evidence/order-segments/README.md).
[Recovery memory, repair compatibility and remaining limits](docs/evidence/streaming-recovery/README.md).
[Ledger compatibility](docs/SHARED_EXECUTION_LEDGER.md),
[shared order risk](docs/SHARED_ORDER_RISK.md) and
[shared order lifecycle](docs/SHARED_ORDER_LIFECYCLE.md), and
[shared account transactions](docs/SHARED_EXECUTION_ACCOUNT.md).
[Run the paired strategy example](docs/PAIRED_PAPER_RUNBOOK.md) or the
[fixed-market streaming experiment](docs/PAIRED_STREAM_RUNBOOK.md), then the
[multi-window paper experiment](docs/PAIRED_CYCLE_RUNBOOK.md).
[Log rotation, recovery and remaining limits](docs/PAIRED_LOG_RUNBOOK.md).
[Order retention and compatibility](docs/PAIRED_ORDER_RETENTION.md).
[Settled market history and inspection](docs/PAIRED_MARKET_ARCHIVE_RUNBOOK.md).
[Paired stream clock correction and replay evidence](docs/evidence/paired-clock/README.md).
[Public result compatibility, transport and replay upgrade](docs/evidence/public-resolution/README.md).
[Source, reproduction and remaining work](docs/STRATEGY_PORT.md).
It is not ready for live funds.

Run the independent-process crash scenarios:

```sh
scripts/demo_crash.sh
```

For interactive inspection, start the mock in another terminal (its first stdout
line is the allocated address), then replace `127.0.0.1:PORT` below:

```sh
cargo build -p pm-engine -p pm-mock-exchange --locked
target/debug/pm-mock-exchange --bind 127.0.0.1:0 --state /tmp/pm-venue-state --log /tmp/pm-venue-log --init

target/debug/pm-engine init /tmp/pm-engine-journal 10000000 1234
target/debug/pm-engine place /tmp/pm-engine-journal 127.0.0.1:PORT examples/loopback-buy.json
target/debug/pm-engine recover /tmp/pm-engine-journal 127.0.0.1:PORT
target/debug/pm-engine cancel /tmp/pm-engine-journal 127.0.0.1:PORT 1
target/debug/pm-engine info /tmp/pm-engine-journal
```

Amounts are micro-units: `10000000` is 10 collateral units. This single-instrument
model defaults to a 0.01 tick; a bound market supplies its actual tick and minimum.
`init` creates format 2: order queries update matched
quantity, while execution evidence supplies actual money and fees. A canceled
or fully matched order retains its unaccounted fill hold until that evidence is
recorded. Existing format-1 journals keep their original limit-price fold.
`info` makes
no network request; it replays the journal and durably completes an interrupted
response classification if needed. Initialization refuses existing state.
`recover` never re-signs or re-POSTs an order. Four inconclusive queries can leave
an order in `UnknownHeld`, with its funds reserved. An explicit
`release DIR ID REASON` records an operator decision; it does not cancel at the venue.

`init-account DIR CASH_MICROS TOKEN IDENTITY.json` creates format 3 with the same
execution accounting and a committed public account identity. The JSON contains
`protocol_version` (2), `chain_id` (137), `exchange` (the V2 normal or neg-risk
exchange), `signature_type` (0 or 3), `maker` (funder wallet) and `signer` (EOA).
Addresses use `0x` plus 40 hex digits. Optional `builder` and `metadata` use
`0x` plus 64 hex digits and default to zero. Type 0 requires maker = signer.
Type 3 uses the wallet for both order addresses and the EOA for the nested
POLY_1271 signature and L2 authentication. The account's identity cannot change
after initialization; changing the JSON file does not alter replay.

For configured accounts, `place`, `place-clob` and `check-authorizations` read
`CREDENTIALS_DIRECTORY/pm-signing-key`, following systemd's LoadCredential
convention. The operator-owned directory must contain a regular, non-symlink
file without group/other permissions; contents are 64 hex digits with an optional
`0x` prefix and trailing newline. Do not put a key in the identity JSON or CLI
arguments. A short-lived signer thread loads it, checks the derived EOA and
clears its input buffers. Recovery, cancellation and accounting require no
signing key. Existing format-1/2 journals retain their public fixture identity.
The process tests use public synthetic keys only. Formats 1–3 retain the old
mock transport and full signed Prepared records; use formats 4–5 for the redacted
authenticated path. Wallet contract authorization and live acceptance have not
been established.

Authenticated GTD input accepts `"post_only":true` for maker-only execution.
The same checked submission type is used by manual and paired paper execution;
FAK/FOK cannot use this flag. The durable receipt and outbound request must
agree, including after restart. See [maker instructions and recovery](docs/POST_ONLY_EXECUTION.md).
The common execution account and automatic dispatch are implemented; production
qualification and faithful paper calibration remain unfinished.

`init-clob DIR CASH_MICROS TOKEN IDENTITY.json CLOB.json` creates format 4 for
owner signing, or format 5 when identity includes `"wallet_signer":"session_key"`.
Omitting `wallet_signer` keeps owner signing. Session mode requires type 3;
`maker` is the deposit wallet and `signer` is the authorized session EOA. The
signing credential and L2 API credentials must both belong to that EOA. The
480-byte wrapper is checked against the official SDK and its mode is immutable
after initialization. `init-account` rejects session mode. Existing journals
are not migrated and old binaries reject format 5. The engine does not enroll
or revoke session keys. See [session evidence](docs/evidence/signing/README.md).
The authenticated account's
opening record binds the public identity, canonical CLOB origin and SHA-256 of
the API owner. The CLOB config has `endpoint` and `credentials_file`; the latter
is relative to the config directory and must be a private regular file (0600).
Its JSON contains `api_key`, `api_secret` (URL-safe base64), `passphrase` and
`address` (the authorizing EOA). A changed origin, owner or EOA is refused before
network I/O. API credentials are never accepted as command-line values.

`place-clob DIR CLOB.json INPUT.json`, `recover-clob DIR CLOB.json` and
`cancel-clob DIR CLOB.json ID` authenticate POST/GET/DELETE with exact-body HMAC.
The production destination is restricted to `https://clob.polymarket.com:443`;
numeric loopback HTTP supports independent test peers. New production orders
are unconditionally held pending live balance/clock qualification, authorization
and accepted-hash gates.
The old mock commands cannot operate a format-4/5 account. Recovery and cancellation
need API credentials but no wallet signing key; `info` needs neither. Its output
includes the committed CLOB binding and `live_placement_qualified: false`.

The format-4/5 journal contains unsigned intent fields and request/signature hashes,
never the outbound signature or owner key. Authenticated replies retain validated
public fields with a hashed owner; malformed/error bodies retain only status,
length, SHA-256 and a coarse class. Request sequence, digest, operation and account
are checked again on replay. A restart never reconstructs a POST permit.

Run the default release acceptance with public fixtures and Python's independent
HMAC implementation:

```sh
cargo build --release -p pm-engine -p pm-mock-exchange --locked
python3 scripts/smoke_configured_account.py --authenticated
python3 scripts/smoke_configured_account.py --authenticated --balances
```

`execution DIR FILE.json` imports one **trusted offline** normalized observation:

```json
{
  "id": 1,
  "order_hash": "<exact 0x hash from info>",
  "trade_id": "fixture-trade-1",
  "token": "1234",
  "side": "BUY",
  "collateral_micros": 2200000,
  "quantity_micros": 5000000,
  "cash_fee_micros": 0,
  "share_fee_micros": 0,
  "status": "final",
  "source": "direct",
  "evidence_id": "fixture-receipt-1"
}
```

All amount/fee fields are required; a missing fee never means zero. The file
asserts its source and is not itself authenticated venue evidence. Status is
`provisional`, `final` or `reversed`; source is `direct` or `stream`. Raw bytes
and a derived decision are committed before money changes. Duplicate execution
IDs do not book twice; changing their economics or finality raises a durable
alarm. A reversed fill restores its amounts and fees, requires order lookup,
and cannot silently recreate a resting order.

Cash/inventory summaries include provisional exposure; available balances exclude
provisional incoming assets and all remaining order holds. Intent inputs accept
optional `cash_fee_cap` and `share_fee_cap` in micro-units, defaulting to zero.
BUY cash fees and SELL share fees add to the pre-send reservation. Actual fees
above either cap are recorded and block new placements. The process tests cover
price improvement, both fee assets, pending credits and reversal/restart paths.

For a known transaction, `settle DIR ID TX_HASH PROVIDERS.json` retrieves the
receipt from two configured RPC endpoints, checks the signed order's exchange,
wallet, token and amounts, and verifies canonical block membership covered by
both finalized heads. `PROVIDERS.json` contains `{"providers":["https://provider-a/path","https://provider-b/path"]}`.
HTTPS verifies Mozilla trust roots; numeric loopback HTTP is available for tests.
The reader only issues chain-ID, receipt and block queries, with bounded replies,
3-second calls and an 8-second round. No transaction is broadcast.

The CTF V2 receipt supplies actual collateral fees. A successful import persists
both raw readings and the derived execution; replay needs no RPC. Re-reading the
same order/transaction does not book twice. Each order uses either receipt-based
accounting or normalized offline records, since mixing their identifiers could
double-book a fill. Failed or inconsistent reads return an error and retain the
existing order risk. Provider agreement assumes trusted, independent endpoints.

`sync-trades DIR ID CLOB.json PROVIDERS.json` discovers transaction hashes for
that order through authenticated CLOB trade pages, persists the selected fields,
then acquires and books their receipts. `CLOB.json` contains
`{"endpoint":"https://clob.polymarket.com/","credentials_file":"/private/path/credentials.json"}`.
The credential file contains `api_key`, URL-safe-base64 `api_secret`, `passphrase`
and the signer `address`; on Unix it must have no group/other permissions.
The signer address must match the journal's EOA; trade and receipt ownership
must match its maker wallet. The standalone
`cargo run -p pm-venue --example trades -- CREDENTIALS_FILE ORDER_HASH MAKER_WALLET TOKEN BUY MA==`
reader accepts an explicitly configured account and prints one sanitized page.
Neither command creates credentials or sends orders.

Each round reads at most 16 pages and 16 outstanding transactions. Unfinished
scans resume their cursor; after the last page the next round scans from the
head. Overlapping trade IDs and multiple trades in one transaction do not book
twice. Missing transactions, failed trades, conflicting terms and incomplete
scans retain a placement hold. One unavailable receipt does not prevent booking
other confirmed receipts in the batch. Query failures in this discovery flow
are journaled without response bodies or credentials; `info` replays offline.
Direct `settle` failures still return errors without a fault record. Continuous
scheduling/backoff, WebSocket joins and resolution of failed trades are pending.

`reconcile-balances DIR PROVIDERS.json` binds a format-4 account to two independent
RPC providers and records one funds check. The provider file uses the same shape
as `settle`; changing the committed endpoints is refused. The command needs no
CLOB or signing credentials. Both providers must report chain 137, agree on the
canonical hash of their lower finalized height, and agree on pUSD/CTF balanceOf
for the committed maker and instrument. Calls use EIP-1898 `requireCanonical`;
there is no `latest` read. Balance replies are bounded to 4 KB, block replies to
64 KiB, calls to 3 seconds and each concurrent round to 8 seconds. Endpoint
secrets, unknown JSON fields and RPC error text are absent from the journal.

Binding immediately holds new orders until two clean readings. Once healthy,
RPC faults retain only the conservative last balance budget for 120 seconds;
longer outages stop new orders. Beyond 600 seconds the pause latches. Two clean
readings then permit `resume-balances DIR APPROVAL_REF`, which records the
operator's approval reference; they do not automatically clear that pause.
Two consecutive unexplained cash/share differences also hold new orders. Cancels,
receipt accounting and order recovery remain available. A successfully recorded
failed round exits normally: inspect `balances.rpc_fault`, `balances.gate` and
`funds_qualified`, not only the process exit code.

Comparisons use opening funds plus receipt-backed finalized deltas through the
sampled block. Later or provisional income cannot raise the chain budget;
outgoing amounts and open holds reduce it. A final normalized import without a
receipt anchor holds funds even if its aggregate happens to match the chain.
External deposits/withdrawals are differences, never automatic ledger rewrites.
`info` reports the last recorded `balances.as_of` and sample time without reading
the clock or RPC. `place-clob` commits a current funds-clock check before signing
and again before Prepared. No tracking is required for old loopback fixtures;
binding is irreversible in this slice. This is a single-wallet/instrument ledger
starting with zero shares. Continuous scheduling, operator-wallet approval
evidence and mainnet balance acceptance remain pending; production is held.

The reader has also completed a [public-address Polygon probe](docs/evidence/balances/public-20261128.json).
Both providers agreed on a nonzero burn-address balance; its deliberately zero
temporary ledger correctly stayed held. To reproduce that read-only compatibility
check with the default release binary:

```sh
python3 scripts/probe_public_balances.py --output /tmp/pm-public-balances.json
```

This uses public synthetic local configuration and the public burn address.
It establishes no operator wallet authorization or live trading qualification.

`check-authorizations DIR PROVIDERS.json` adds a permanent permission gate to a
format-4 account. First obtain two clean `reconcile-balances` readings using the
same provider file. The command loads the configured signing key on the signer
thread, signs a fixed zero-amount challenge, and reads both providers at the
qualified finalized balance block. It needs no CLOB API credential. It never
submits an approval or transaction.

For owner-style signature type 3 it checks nonempty wallet code and ERC-1271
acceptance of the existing ERC-7739 signature. Type 0 uses local ECDSA recovery.
Both modes check pUSD allowance and CTF operator approval for the selected
exchange. Negative-risk CTF also checks the Neg Risk Adapter. Finite allowances
cap buy funds after existing reservations and unsettled/post-block debits;
missing CTF approval caps sell funds to zero. uint256 max approvals are accepted
without integer overflow.

Each attempt commits `Begin` before key loading or RPC. A failed or interrupted
attempt holds new orders, including after restart. Authorization expires after
120 seconds or a changed finalized balance block. `info` reports
`authorizations.gate` (`Held` or `Checked`), recorded context, selected results
and capped funds. `Checked` means this prerequisite was checked; zero allowance
can still prevent buys. Neither raw signatures nor provider error bodies enter
the journal. Cancellation/recovery remain available with their API credentials.

The zero-amount challenge is non-executable under the scoped CTF exchange
contract. Its acceptance does not establish acceptance of a real order, current
session scope/expiry, or authorization of an operator-controlled wallet. Production
placement remains held. The independent default-release smoke is:

```sh
python3 scripts/smoke_configured_account.py --authenticated --balances --authorizations
python3 scripts/smoke_configured_account.py --authenticated --balances --authorizations --session-key
```

`check-clock DIR` reads public `GET /time` from the account's committed CLOB
origin. It needs neither credential file nor a signing key, and permanently
adds clock qualification to that format-4/5 account. No order is submitted.
The whole-second reply and full round trip become a conservative time interval.
Our policy requires RTT at most 2 seconds, the full offset interval within
±5 seconds, uncertainty at most 4 seconds and samples at most 30 seconds old.
Wall/monotonic disagreement above 50 ms holds new orders; drift is budgeted at
500 ppm. These are local policy limits, not exchange guarantees.

Clock-bound placements take a fresh sample before signing. The same lease is
checked after signing, at dispatch and at actual socket writes, so an expired
queued request cannot begin writing. Failed checks hold funds and do not retry
POST. Recovery/cancel/discovery refresh the clock once per command and use a
valid interval for authentication; otherwise they still attempt the existing
local timestamp path. `info` reports the last recorded clock decision and
never re-creates a runtime lease. Market-bound orders also enforce the absolute
cutoffs below. Production placement remains closed.

```sh
python3 scripts/smoke_configured_account.py --authenticated --balances --authorizations --session-key --clock
# Public compatibility read only; default release binary and synthetic empty account:
python3 scripts/probe_exchange_clock.py
```

The [clock evidence](docs/evidence/clock/README.md) records passing owner/session
release flows and a failed real-endpoint attempt: direct connectivity timed out,
so the account stayed Held. Live `/time` compatibility remains unverified on
this host.

`check-market DIR SOURCE.json` permanently adds public market qualification to
a format-4/5 account and also binds the CLOB clock. The source JSON contains
`endpoint`, `market_id` and `outcome`, for example
`{"endpoint":"https://gamma-api.polymarket.com","market_id":"7388745","outcome":"Up"}`.
That example is a historical closed BTC market and should be Held. The account's
instrument must equal the selected outcome's ID. Both initial reads work without
API credentials or a signing key. Only fixed Gamma HTTPS or numeric HTTP loopback
is allowed. Source/outcome/instrument cannot be changed after binding.

Every bound placement refreshes time and metadata before signing, then records
its price, size, instrument and time policy decision before Prepared. BTC/ETH
five-minute windows must be aligned and match endDate. GTD requires expiration
exactly end+60 seconds and at least 125 seconds plus uncertainty remaining;
FAK/FOK require zero expiration and at least 5 seconds plus uncertainty remaining.
The venue checks the committed order again and carries its deadline through
actual writes, including TLS buffering. Unknown versions, wrong routes, missing
fields, stale time, failed refreshes and closed markets hold new orders.
An observed closure stays latched; cancellation/recovery remain available.

Gamma `version="v1"` selects `clobTokenIds`; `"v2"` selects `positionIds`.
For a new V2-position account, use `init-clob` with `protocol_version: 3` and
`exchange: "0xe3333700ca9d93003f00f0f71f8515005f6c00aa"`. This explicit identity
selects the ExchangeV3 signing domain, PositionManager balance/operator reads,
pUSD allowance to ExchangeV3 and matching settlement receipts. It supports EOA,
owner and session signing. Existing accounts keep their CTF identity and ledger;
there is no automatic conversion or rebinding. Account `protocol_version` names
the exchange signing version, distinct from Gamma's market version.

The V3 path supports GTD BUY, GTD/FAK/FOK SELL, and explicitly budgeted FAK/FOK
BUY. For the latter, replace `"size":"5"` with
`"buy_budget":{"version":1,"cash":"2.20","tick":"0.01"}`, set `expiration` to zero and
choose `order_type` FAK or FOK. Cash is positive whole cents of pUSD, excluding
the separate `cash_fee_cap` in micros. Tick must match the account/market rules.
`size` always means shares; mixing it with a budget is rejected. CTF orders keep
their old semantics and do not accept the new budget field.

Budget reservations consume actual gross cash; matched progress remains shares.
Price improvement may exceed the signed minimum shares without triggering an
overfill alarm. Terminal orders retain remaining cash until missing executions
are reconciled. `info` reports `buy_budget_micros`, `signed_minimum_share_micros`
and `executed_cash_micros` for these orders. See the
[budget contract and validation](docs/BUY_BUDGET.md). Live placement remains
disabled; live acceptance and CLOB balance-cache refresh are unqualified. See the
[V3 design and scope](docs/EXCHANGE_V3.md) and
[independent V3 evidence](docs/evidence/v3/README.md).

Public raw responses are committed under `DIR/evidence/<sha256>.bin` before their
normalized journal records. Back up the entire directory. Missing/corrupt evidence
stops replay; a journal-only copy is insufficient. `info` verifies recorded bytes
without network or credentials and reports historical checks, never fresh send
authority. See [market evidence](docs/evidence/markets/README.md) and run
`python3 scripts/smoke_market.py` after building the default release binaries.

Run `pm-engine serve DIR SERVICE.json` to retain exclusive account ownership;
each start pauses until an explicit `pm-ctl resume` for the current session.
The service queries known orders fairly and persists cancel-all jobs across
restart. STOP is a separate durable latch in the journal's parent directory;
clearing it invalidates every old sending fence and requires restart/resume.
See [runtime setup, protocol and limits](docs/CONTROL_RUNTIME.md). Verify the
default release executables with `python3 scripts/smoke_runtime.py` after
`cargo build --release -p pm-engine -p pm-ctl -p pm-mock-exchange --locked`.

Add [continuous accounting configuration](docs/SERVICE_MAINTENANCE.md) to enable
automatic trade discovery, receipt settlement, balance and authorization reads.
The owner remains the only journal/account writer; a single bounded worker reads
external evidence. Every restart needs fresh scan coverage before placement.
Enabling this mode is durable: later starts must supply maintenance configuration.
Run `python3 scripts/smoke_maintenance.py` for the independent BUY, partial receipt,
SIGKILL/restart, remaining receipt, funds/authorization refresh and SELL flow.

For continuous public order books, build with `--features pm-engine/market-stream`
and add the [book feed configuration](docs/MARKET_STREAM.md#operator-interface).
`pm-ctl info` separates historical book state from the current connection and
two-second observation age. Reconnect requires a new snapshot; queue overflow
invalidates the connection. An explicit local CONNECT proxy is supported when
direct egress is unavailable. This optional feature exceeds the default dependency
budget (18 direct / 115 total versus 16 / 100), so default builds do not include it.
See [measurements and remaining limits](docs/evidence/market-stream/README.md).

For a credential-free execution experiment use `--features pm-engine/paper` and
the [paper runbook](docs/PAPER_RUNBOOK.md). Paper and live journals reject each
other. `python3 scripts/smoke_paper.py` runs an independent process/Decimal oracle.
See the [paper validation evidence and limits](docs/evidence/paper/README.md).

Current live blockers: credential rotation/revocation, operator-controlled wallet
and real-order authorization evidence, live session scope/expiry checks, live signing/hash acceptance and
verification of authenticated discovery, balances and V3 budget order responses,
CLOB balance-cache refresh, remote open-order/orphan reconciliation,
independent heartbeat/kill controls, full strategy-input feeds,
strategy orchestration, and operational soak tests. The `pm-venue` trade-page
parser identifies gross fills and maker allocations; it cannot establish actual
charged fees by itself. New order submission still accepts only loopback destinations
under the engine qualification gate. Receipt retrieval has passed a public mainnet read
([recorded evidence](docs/evidence/receipts/ctf-v2-public-20261128.json)); this does
not establish authenticated account trading or the live signing/hash gate.

Implementation contracts and limits: [ENGINE_SLICE.md](docs/ENGINE_SLICE.md).

The optional `auto-strategy` feature now runs the existing paired valuation and
ordered policy loop against a format-6 authenticated account. Recorded inputs
produce durable unsigned reservations; an explicit dispatcher upgrades them
through the existing signed, journal-bound sender. Paper and authenticated
execution share the strategy, OMS, risk and ledger components in this path.
`serve` can also consume the reference and both book streams continuously, scan
real-account execution evidence, and dispatch one automatic action at a time.
Startup pauses, clears old inputs and queries sent orders before explicit resume;
disconnects and pauses cancel unsigned work and request cancellation of sent orders.
See [recorded-input commands](docs/STRATEGY_DISPATCH.md) and the
[continuous service contract and configuration](docs/AUTOMATION_SERVICE.md).
[Discovery-driven initialization and rollover](docs/AUTOMATION_CYCLE.md) add
new windows to that same cash/inventory owner, with metadata and actual-write
market gates.
This integration is verified with independent loopback peers and does not qualify
production operation or establish sustained performance.

- Authoritative plan: [docs/RUST_REBUILD_PLAN.md](docs/RUST_REBUILD_PLAN.md) (v6.1).
- Final plan review: [docs/reviews/plan_review_r6_final.md](docs/reviews/plan_review_r6_final.md).
- The Python reference implementation stays in the separate repository
  `yumeminami/polymarket`.
