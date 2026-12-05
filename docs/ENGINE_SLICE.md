# Executable order lifecycle

## Initial lifecycle (e0fd642, account format 1)

The first acceptance unit is a running trader and an independent venue process.
It must prove durable preparation before sending, no POST replay after SIGKILL,
aggregate cash/share limits, and identical balances after replay. Component tests
alone do not establish these properties.

One engine owns the journal lock and changes state serially. Network operations
are bounded; HTTP/1.1 uses hyper directly, with no retry, redirect or connection
pool. This first executable supports only an explicit numeric loopback endpoint
and a public throwaway signing key. Live TLS, credentials, signature type 3,
private feeds, settlement reversals and deployment are separate unfinished work.

Initialization durably records opening cash and the single supported instrument.
An intent, its reservation and Prepared share one commit. Replay creates an order
only upon its Prepared, never from an incomplete prefix. Typed permits authorize
the single POST; recovery cannot reconstruct a permit. A failed journal operation
ends the operation and requires reopen. Every observed response is journaled
before derived state changes. Recovery can finish classification of recorded
responses without contacting the venue.

Engine payloads use an explicit version and JSON within one `engine_json=` field
of the existing UTF-8 key/value record format. Each classified observation is one
atomic fact containing its cumulative booked amounts and resulting order state;
no separate mutable balance file exists. Duplicate observations cannot rebook
fills. In the loopback model fills execute at the order limit, so OpenOrder's
cumulative matched quantity is sufficient. Real fills require trade identifiers,
actual execution amounts and fee evidence before enabling live mode.

Ambiguous replies, 404, null, mismatched orders and invalid statuses retain risk.
Bounded recovery changes Unknown to UnknownHeld and blocks new placements.
Cancel acknowledgements do not release funds; a matching direct GET does.
On restart, a still-in-flight cancel becomes CancelUnknown through a durable
control record before any further network operation. An explicit retry may
cancel the same known order again, but never releases risk without GET evidence.
Terminal states ignore stale observations. Operator release is explicit, durable,
idempotent and makes no claim about venue cancellation. Journal auto-cut blocks
all placements; this engine does not automatically clear the hold.

Crash hooks are a separate feature. A hook announces a reached boundary then
waits under a watchdog so the test can SIGKILL the child. Tests check independent
venue POST counts and hard-coded balances, including a second restart. Baseline
preservation, signer vectors, malformed responses and budget checks accompany
the process scenarios. No performance claim is made before measurement.

The implementation is intentionally larger than the old 400-line PR budget:
the reviewable unit here is the complete order lifecycle. Existing modules are
retained; no general framework, new storage format or scheduler is introduced.

Validation of the first executable integration (e0fd642) used Rust 1.93.0
on Darwin 27.2.0 arm64.
`scripts/ci.sh` passed: 251 test cases including doctests and 10 engine process
crash scenarios, zero failures, two existing opt-in long tests skipped
(`random_differential_full` and `kill_full_matrix`). Layer probes rejected all
337 forbidden cases and accepted 25 controls. All-feature Clippy and cargo-deny
passed; the latter reports the documented duplicate digest-family versions.
The 10 engine crash scenarios also passed under `--release`.

A default-feature release binary was separately exercised against the mock:
10 collateral units, BUY 5 at 0.44, partial fill of 2.5 during cancellation,
then restart. Cash was 8.9, inventory 2.5, reservation zero, and the independent
venue recorded one POST. Setting the crash-hook environment variable did not
pause the normal release binary. Linux-only tests were not exercised on this
host; the documented rd001 name did not resolve. These checks establish this
loopback slice, not live compatibility, throughput or operational readiness.

## Execution accounting transition

The next account format separates order progress from execution money. A fill
has immutable actual collateral, gross shares and explicit fees in each asset;
neither the order limit nor a missing fee field supplies those amounts. The
edge must obtain authoritative amounts before marking a fill financially
complete. Fee rates alone are insufficient evidence of a charged fee. The
[current trade schema](https://docs.polymarket.com/api-reference/trade/get-trades.md)
does not include an actual debit/credit breakdown, and the
[fee documentation](https://docs.polymarket.com/trading/fees.md) describes a
schedule rather than per-fill settlement evidence. Unknown fees remain an
explicit reconciliation gap, never an implicit zero.

The pure ledger folds explicit execution terms and generic Provisional,
Final and Reversed states. Provisional incoming money and shares count toward
exposure but cannot fund new orders; provisional outgoing amounts immediately
reduce spendable balances. Only a direct authoritative observation can finalize
or reverse a fill. A stream-only failure or confirmation requires a direct
lookup. A repeated update is a no-op, and conflicting direct terminal states
are errors. Fees reverse with the original execution. All arithmetic and both
trade/ledger state changes succeed together or leave both unchanged.

The account's execution index lives in a bounded BTreeMap in pm-ledger. Its
key retains the entire order-local execution identifier (up to 128 graphic
ASCII bytes). Capacity is supplied at construction; exhaustion refuses a new
row without changing money. Existing rows remain updateable at capacity. Final
and reversed rows remain as deduplication tombstones. Changed economics under
the same key are an error, including after terminal settlement. This pure
component allocates only within that row bound and performs no external I/O.

The engine owns the full (order, trade-id) map and journals raw evidence and
derived decisions before applying them. A terminal order must still accept
late execution and settlement evidence. Order lookup controls the resting
remainder; reversed execution quantities must not silently become resting
orders. Existing format-1 journals retain their documented loopback economics;
they must not be silently reinterpreted under the new accounting rules.

The first pm-venue trade boundary parses bounded REST pages without network I/O.
It selects the exact known order and validates that order's owner, wallet,
instrument and side. Maker fills use the matching maker allocation, never the
top-level taker's aggregate size or side. It accepts only enumerated legacy and
current status spellings. Pagination completeness is explicit; one page is not
absence evidence. The result is gross fill evidence, not a spendable ledger
entry. The caller must still resolve actual settlement amounts and fees. This
keeps the documented fee rate hint from silently becoming an actual fee debit.

At 243007c these components passed 16 new tests (11 ledger and 5 venue). The whole
workspace passed 267 tests with the same two opt-in long tests skipped. Release component
tests, all-feature Clippy, core purity, dependency layering, debug/release
production lint checks, format and dependency audit pass. No new external
dependency is introduced. At that checkpoint, engine money-path integration and
authentic execution fee evidence were not complete, and the executable still
used format 1.

## Format 2 integration

New accounts use format 2. Order lookup updates order progress but never books
money. A terminal order with unaccounted matched quantity retains a limit-price
hold and blocks new placements until execution evidence accounts for it. Format
1 replay keeps the old loopback fold; its records are not silently migrated.

The `execution DIR FILE` command imports one normalized execution observation
from a trusted recorder/test fixture. It is explicitly an offline input boundary,
not an authenticated live exchange adapter. The record contains exact order hash,
instrument, side, gross collateral/shares, charged fees, execution ID, settlement
state, source and evidence ID. Missing amounts or fees fail validation. The
original bytes and their digest are committed as Reconcile, followed by one
atomic Trade decision. Reopen completes a surviving raw record offline; replay
verifies the decision against those same bytes and prior state. A contradictory
terminal result or changed economics is durably recorded as a blocking fault.

The live producer still needs to bind these records to authenticated evidence.
For CTF V2, the official [OrderFilled ABI](https://github.com/Polymarket/ctf-exchange-v2/blob/main/src/exchange/interfaces/ITrading.sol)
contains maker/taker filled amounts and an actual fee. The implementation in
[Trading.sol](https://github.com/Polymarket/ctf-exchange-v2/blob/main/src/exchange/mixins/Trading.sol)
settles that fee in collateral. Receipt identity, contract, order and block
finality must be checked before using it. A fee-rate hint cannot substitute for
that evidence. No live connection is enabled by the offline import command.

Order holds are derived from gross execution progress, including reversed
quantities, so reversal cannot recreate a resting order. Unconfirmed credits
remain unavailable. New reversals force a direct order lookup; increased resting
quantity stays blocked pending the later resurrection checks. Optional cash/share
fee caps reserve the outgoing fee asset before sending. Unexpected actual fees
or verified deficits are booked and trigger a hold instead of discarding money.

Each signed order hash belongs to exactly one intent, including terminal intents.
Otherwise two local IDs could book the same venue execution twice. Check this
before committing Prepared or sending, and again during replay. A terminal order
cannot regain a live remainder merely because a fill failed: a direct LIVE reply
with any remaining quantity retains the reconciliation hold and raises an alarm.

The summary's `executed_micros` counts every unique gross execution, including
reversals; `net_filled_micros` excludes reversals but is still before share fees.
Cash/inventory include provisional exposure. Available balances exclude incoming
provisional assets as well as order holds. `financial_pending` reports missing
execution amounts or an unresolved post-reversal order lookup. The ledger's
4096 execution rows retain terminal tombstones; reaching capacity records a
blocking fault. This CLI still replays one complete journal on each invocation;
rotation, snapshots and long-running capacity management remain future work.

Format-2 validation used Rust 1.93.0 on Darwin 27.2.0 arm64. Full `scripts/ci.sh`
passed with 281 tests and two existing opt-in long tests skipped, including 19
engine process scenarios. All-feature Clippy, production debug/release checks,
purity/layer checks and dependency audit passed. The empty-core negative probe
now also reclassifies sign/edge consumers so their dependencies remain legal
while testing the intended missing-core diagnostic: all 337 forbidden probes
were rejected and 25 controls accepted. The 19 process scenarios and the rest
of the engine/ledger/OMS tests also passed in release (48 tests total). Linux-only
checks were not executed on this host.

A separate default-feature release smoke used a normalized offline fixture:
BUY 5 at limit 0.44, cancellation with 2.5 matched, then exact gross collateral
1.00 and cash fee 0.02. Before importing the fixture, cash remained 10.00 and
the unaccounted fill plus fee budget stayed reserved. After import, cash was
8.98, inventory 2.5 and the hold zero. Re-import and restart were identical; the
mock recorded one POST. The crash-hook environment variable had no effect on
the default release binary. This checks the import/ledger boundary, without
establishing the authenticity of a live receipt or any performance guarantee.

## Receipt acquisition and accounting

The next integrated boundary retrieves a known transaction from two configured
RPC providers, validates CTF V2 OrderFilled logs and feeds the existing journaled
execution path. It makes read-only requests; venue order submission remains
loopback-only. It does not infer a fee from a CLOB price or fee rate. This is a
separate ReceiptCall whitelist (`eth_chainId`, `eth_getTransactionReceipt`, and
`eth_getBlockByNumber` with finalized or an explicit height); the balance-only
PolygonCall contract in the rebuild plan remains separate.

Both providers must report chain 137, a successful receipt at the same block
hash/height, and a canonical block at that height covered by their finalized
heads. The selected logs must agree on transaction/log identity, contract,
order hash, maker wallet, side, token, gross amounts, fees, builder and metadata.
Only the exchange against which this order was signed is admissible. Aggregate
all allocations for this order in this transaction with checked integer sums;
one order/transaction key avoids assigning a taker's aggregate fee to each
maker allocation. Receipt entries are final and use collateral fees as defined
by the CTF V2 contract. V3 and unknown ABIs are rejected.

The RPC clients trust TLS-authenticated providers and require two distinct
configured provider origins. Agreement is not a cryptographic receipt-inclusion
proof or a guarantee of provider independence. The transport has a fixed method
allowlist, HTTP/1.1, body/time bounds, no redirects/retries and no signing or
transaction-broadcast API. Plain HTTP is accepted only for numeric loopback
test servers. Provider URLs may contain credentials; persist provider identity
digests and original response bytes, not credential-bearing URLs.

The first successfully applied execution, or a committed discovery start, fixes
each order's accounting source: normalized offline records or verified receipts. Mixing them is refused, since
their identifiers cannot prove that two records are different fills. Replay
revalidates every receipt from recorded raw responses without network access.
Surviving evidence is completed once, with the same crash boundaries as manual
execution import. Absent, failed, unfinalized, inconsistent or oversized RPC
responses do not become settlement evidence or an execution reversal.

The implemented `settle DIR ID TX_HASH PROVIDERS.json` command accepts exactly
two provider URLs. Each HTTP response has a bound (4 KiB chain ID, 128 KiB receipt,
64 KiB block); the total encoded journal evidence is capped at 950,000 bytes.
Calls have a 3-second deadline, connections 2 seconds and the entire round
8 seconds. Finalized is read before canonical membership at the explicit receipt
height. There is no `latest` read. The engine stores a digest of the entire
proof in the generated execution and revalidates it on replay. Failed attempts
currently return an error without recording a durable RPC fault; continuous
scheduling, fault history and automated transaction discovery are still required.

On 2026-11-28, a read-only HTTPS probe used dRPC and Allnodes/publicnode to verify
[transaction cdae087d…](https://polygonscan.com/tx/0xcdae087deef81ef89b86797ef6fb6b671c9a47cf34beba03f041a5d3b75cfc64)
at block 98,088,669. For its selected BUY order it decoded gross collateral
24,999,993 micro-units, 27,777,770 share micro-units and cash fee 24,990.
[Original RPC bodies and provenance](evidence/receipts/ctf-v2-public-20261128.json)
are checked by an offline regression. The expected order fields were selected
from that public event; this does not establish the original signed-order hash
gate, wallet ownership, authenticated CLOB compatibility or account balance
reconciliation. No private key or credential was used and no transaction was sent.

The ABI interpretation follows the official [ITrading event](https://github.com/Polymarket/ctf-exchange-v2/blob/main/src/exchange/interfaces/ITrading.sol)
and [settlement implementation](https://github.com/Polymarket/ctf-exchange-v2/blob/main/src/exchange/mixins/Trading.sol),
with finality checked against Polygon's [finalized-tag contract](https://docs.polygon.technology/pos/concepts/finality/finality/).
Synthetic BUY/SELL vectors are generated independently with PyCryptodome 3.23.0.
Their tests include malformed ABI words, wrong identities, non-final/forked
blocks, duplicate log indices, and matching totals with different allocations.
Network tests cover method selection, origin separation, body/deadline limits,
redirect rejection and an untrusted TLS certificate. Engine process tests kill
after acquisition and both journal commits; recovery runs with RPC servers
stopped, and re-reading via new provider instances does not double-book.

Full `scripts/ci.sh` passes on the same Darwin/Rust host: 292 tests passed and
the same two opt-in long tests skipped. All 337 forbidden layer probes and 25
controls pass. All-feature Clippy and the dependency audit pass. Release engine
and venue tests pass (44 total, including 21 engine process scenarios); the
default release binary also passes the previous normalized-execution smoke.
Linux-only tests and sustained live operation remain unverified.

## Authenticated trade discovery

The next boundary is `sync-trades DIR ID CLOB.json PROVIDERS.json`: L2-authenticated
GET /data/trades discovers transaction hashes for an already prepared order,
then the existing receipt verifier supplies money. It does not submit orders or
create credentials. CLOB.json names an endpoint and an operator-supplied API
credential file; the signer address and maker wallet are separate concepts.
The current engine still requires its public test signer. The venue reader
itself supports arbitrary authenticated accounts for later live integration.

Requirements: use the documented path-only GET HMAC, percent-encode cursors,
follow every page up to a bounded round, retain unresolved work across restart,
and never treat a missing trade or an incomplete scan as proof of no exposure.
Start/page/fault records use kind 6 (Decision) with a tagged discovery payload.
Each page is committed before receipt acquisition. A new invocation resumes an
unfinished scan; after its end cursor, the next scan starts at the head to find
late updates. The persistent trade-ID map deduplicates overlapping pages.
Conflicting economics or finality stop placement. Discovery and manual execution
identities cannot mix. Replaying a receipt does not require the credentials.

Authenticated responses are untrusted and can echo secrets. Keep only validated,
selected trade fields, request scope, response length and SHA-256 in the journal;
discard unknown fields and all owner/API-key strings. Unparseable/error responses
are never logged verbatim. Credentials have no Debug/Serialize implementation.
The shared private HTTP transport supplies TLS, bounded reads and deadlines;
the authenticated reader accepts the official CLOB HTTPS origin or numeric
loopback tests, with no redirects or arbitrary credential destinations.

Alternatives rejected: public activity data cannot establish API-account
ownership; trusting REST fee hints recreates the accounting error; advancing
a durable time watermark after a partial scan can permanently miss fills.
This round leaves scheduler/backoff, live wallet configuration, WebSocket joins
and account-wide balance reconciliation for subsequent integration.

Implemented bounds are 16 pages and 16 outstanding receipt acquisitions per
invocation, 1 MiB per trade response, 1000 rows per page and 4096 distinct trade
IDs per order. Every call retains the shared 3-second deadline. The cursor is
committed with its page and resumed after interruption; only reaching the end
starts a new head scan. Offset pagination can shift while trading continues,
so even a completed scan never authorizes an absence-based risk release.
Repeated same-ID economics must agree. Pending transactions may change during
retry; after a direct terminal report or an imported receipt, conflicting
terminal reports/transactions fault durably. A failed trade remains unresolved:
this discovery path does not infer zero fees or emit an execution reversal.

Discovered but unaccounted quantity retains risk even when a direct order query
previously said canceled with no fills. A final receipt accounts its full order
allocation once; if its quantity is smaller than the discovered total, actual
money is still booked and a durable alarm blocks placement. Missing/unfinalized
receipts do not starve later confirmed transactions in a bounded batch. Monetary
alarms prohibit placement but do not disable receipt accounting.

Kind-6 discovery records store only normalized trade IDs, amounts, statuses,
transaction hashes and request/response identity metadata. No API credential or
auth header is serialized. Error replies retain status, length, SHA-256 and a
fixed shape class; transport failures retain a static error tag. These are
projections of a TLS-authenticated response, not replayable proofs of server
authentication. Credentials are ordinary process memory, not a locked-memory
secret store. The signer address in L2 authentication may differ from the maker
wallet in the reusable reader; this engine's order/signing mode still uses its
public test EOA. The standalone `trades` example exposes one official-origin
read for a supplied account. No real credential or private account was queried
as part of this implementation.

Protocol references: [official GET /data/trades schema](https://docs.polymarket.com/api-reference/trade/get-trades.md),
[L2 authentication](https://docs.polymarket.com/getting-started/api.md), and the
[official Python client's path-only GET HMAC](https://github.com/Polymarket/py-clob-client/blob/main/py_clob_client/client.py).
`scripts/generate_discovery_fixture.py` independently computes a public-test-key
GET HMAC with Python stdlib hashlib/hmac/base64. The network oracle checks exact
headers and percent-encoded cursor bytes. Process checks cover crashes after
scan start, page commit and receipt evidence commit; overlapping pages, no
credential/network recovery, late hashes, pagination bounds, unavailable RPCs,
terminal conflicts, post-cancellation exposure and secret canaries.

Acceptance on Darwin arm64 / Rust 1.93.0: full `scripts/ci.sh` passed with
303 tests passing and two existing opt-in long tests skipped; all 337 forbidden
probes and 25 controls passed. All-feature Clippy and cargo-deny passed. Release
engine/venue tests passed (55 total, including 29 engine process tests). The
default release binary then passed an independent Python HTTP smoke: Python
stdlib HMAC validated two authenticated requests, eight RPC reads booked one
transaction once, cash became 7,970,000, shares 5,000,000 and actual cash fees
30,000 micro-units. With credentials removed and all read servers stopped,
`info` reproduced the same account. Credential canaries were absent from the
journal and the development pause variable had no effect. The previous default
release normalized-execution smoke also passed. These are loopback validations,
not evidence of authenticated production access or Linux operational readiness.

## Persisted account identity and signing

Format 3 keeps format-2 execution accounting and adds a required public identity:
protocol version, chain, exchange, signature type, maker/funder wallet, signing
EOA, builder and metadata. `init-account DIR CASH_MICROS TOKEN IDENTITY.json`
validates and commits it. Existing format-1/2 accounts keep their original public
test identity; no existing journal is silently assigned a different wallet.
All order hashing, replay verification, trade discovery and receipt matching use
the committed identity, not a later configuration file or a global test signer.

For EOA (type 0), maker and signing EOA must agree. For DepositWallet POLY_1271
(type 3), the signed order's maker and signer both equal the funder wallet; the
L2 authentication address and the recovered inner signature belong to the EOA.
The V2 order hash is distinct from the nested TypedDataSign digest. The full
wrapper contains the inner signature, exchange domain separator, contents hash,
literal Order type and its big-endian two-byte length. Replay verifies every
wrapper byte and the inner signature using public identity only. This does not
prove the EOA's on-chain ownership/authorization of the wallet contract.

The journal's pre-send envelope check pairs signature type with the canonical
wire length (65 bytes for type 0, 317 bytes for V2 type 3) and checks the SHA-256
of the entire signature. It continues checking reserved economics and duplicate
JSON fields. Cryptographic verification stays in pm-sign, keeping signing
dependencies out of journal I/O. This does not change old Prepared encoding.

Only the short-lived signer thread reads `CREDENTIALS_DIRECTORY/pm-signing-key`
(systemd LoadCredential convention). It requires an operator-owned directory
and a bounded regular private file, rejecting symlinks and FIFOs before open.
The opened descriptor is also checked; same-user directory replacement during
open is outside this loader's trust boundary. The file contains a 32-byte hex
key. The loader clears its input buffers with zeroize, checks the derived EOA
against the committed identity, signs once and drops SigningKey.
The joining caller receives only public signed bytes. No key, key-file path or
credential-directory value enters the journal. info/recover/cancel/settle and
authenticated discovery do not load a signing key. Legacy loopback accounts
retain their public fixture key. API credentials remain separate.

Alternatives rejected: storing a key in opening configuration; interpreting
all type-3 addresses as EOAs; allowing replay to reload mutable configuration;
and writing a new curve, hash or zeroization primitive. Production transport,
wallet-contract authorization and the accepted-order hash gate remain separate
live requirements. The current mock transport's owner label is still a mock
label, not a production API key. Initial balances remain explicitly supplied,
pending the balance-reconciliation integration.

Protocol/signature evidence is reproducible in
[signing/README.md](evidence/signing/README.md): Python 1.0.2 and the unmodified
official Rust SDK 0.9.1 agree on 16 V2 order hashes and complete signatures.
The Rust SDK uses its public signing API, explicit public fixture credentials
and a prefilled neg-risk cache, with an unreachable loopback origin. Its
standalone workspace and lockfile do not enter the engine release graph.
The engine's normal vector tests compare both saved oracle outputs and reject
a one-bit mutation at each wrapper byte, truncated/trailing bytes, alternate account
fields, wrong authorizers and wrong domains. Wide unsigned fields are pure
signing coverage; they do not extend the engine's economic input bounds.

Configured-account process tests exercise both schemes and both exchanges,
nonzero metadata/builder, deleted signing keys and changed configuration files,
wrong/missing/malformed credentials, Unix permissions, symlinks and FIFOs, and
SIGKILL after Prepared, HTTP response and response commit. Discovery uses the
EOA in L2 authentication while receipt evidence binds the maker wallet and
configured exchange. The default-release smoke is
`python3 scripts/smoke_configured_account.py`; it requires previously built
release pm-engine and pm-mock-exchange binaries and uses public fixtures only.

The larger process suite exposed a BSD socket-inheritance bug in the independent
test peers. After accept from a nonblocking listener, their synchronous reads
could immediately return WouldBlock and prematurely close a valid request.
An isolated Darwin probe measured a 0 ms read before resetting the flag and a
200 ms read at the configured timeout afterward. A delayed, fragmented HTTP
regression failed with BrokenPipe before the fix. Both test peers now explicitly
set accepted sockets to blocking mode while retaining the same bounded read and
write deadlines. Production HTTP deadlines and retry behavior are unchanged.

Release acceptance on Darwin 27.2.0 arm64 / Rust 1.93.0 passed 64 engine/venue
tests, including 35 engine process scenarios. The separately built default
release binary passed the independent Python HTTP smoke: a configured type-3
neg-risk account signed one order, then recovered and canceled with its signing
key and identity input removed. Two HMAC-checked trade reads and eight RPC reads
booked one transaction once: cash 7,970,000, shares 5,000,000 and fees 30,000
micro-units. All read servers and API credentials were then removed and offline
replay was identical. Credential canaries were absent; the fault hook had no
effect on the default release. [Smoke output](evidence/signing/release_smoke.json)
records the result. This still does not validate Linux/systemd deployment,
on-chain wallet authorization or the live accepted-order hash gate.

Final full `scripts/ci.sh` acceptance passed 313 tests with zero failures and
two existing opt-in long tests skipped. All 337 forbidden layer probes and
25 controls passed; all-feature Clippy and root cargo-deny passed. The measured
workspace release superset remains 91 normal-edge packages (81 third-party),
with 15 direct third-party dependencies and no aws-lc-rs. Both early intermittent
process failures are covered by the reproduced socket-inheritance regression
and the subsequent full debug and release process runs.

## Authenticated order transport and redacted preparation

Requirements: authenticate the exact POST/DELETE bytes and GET path using L2;
persist the complete public economic intent before any send; never persist the
API owner key, HMAC headers or wallet signature; recover without a signing key
and without re-POSTing. Existing formats 1–3 remain readable and keep their
explicit mock behavior. This follows R15/F76 and the request binding in plan
2.2; the older full-signed Prepared layout is a legacy test format, not the
authenticated journal format.

Format 4 commits public account identity plus a CLOB origin and full SHA-256
of the credential owner. A changed origin/key or signing EOA is rejected before
network I/O. Full owner hashes bind identity; shortened references are display
only. `init-clob DIR CASH TOKEN IDENTITY.json CLOB.json` creates this account.
`place-clob DIR CLOB.json INPUT.json`, `recover-clob DIR CLOB.json` and
`cancel-clob DIR CLOB.json ID` use it. Signing credentials remain separate.

### Manual BTC5 CLOB test

Use `check-clob-test DIR CLOB.json INPUT.json CASH_CAP_MICROS` to check the
exact input with current venue time, BTC5 market rules, chain funds, cash
allowance and authenticated open orders. It returns `test_preflight: checked`
after those checks. It records the observations in the journal before exiting.
The signing key is only needed for `place-clob-test` with the same arguments.

`place-clob-test` permits a single manual post-only GTD buy with an explicit
all-in cash cap. The account must use an unmanaged journal and its earlier
orders must be terminal. An incomplete or nonempty venue order page blocks the
test. The command rechecks the input at signing, commits the exact order hash
and reservation, then consumes the existing one-use POST permit. Use a dedicated
account writer for the test and keep the same journal for recovery. Loss of the
POST response leaves the order unknown and its cash held. `recover-clob` looks
up that hash, and `cancel-clob` requests cancellation and verifies it by lookup.
Use `sync-trades` and chain receipt reconciliation if a test order traded.

The authenticated loopback reproduction uses a synthetic wallet and a $2.20
cap. It checks local cap rejection, an incomplete open-order page, preflight
without a signing key, a lost reply, duplicate submission prevention, and
cancel confirmation without a signing key.

```sh
cargo build --locked -p pm-engine
python3 scripts/smoke_v3.py --binary target/debug/pm-engine --mode owner --single-order-test
```

The automated placement gate remains closed until the strategy and transport
complete live qualification. The manual test verifies the execution path for
the one supplied order. A 5–10 window strategy assessment uses separate runtime
and reconciliation evidence.

#### Share-sized GTC limits

The order model now carries GTC through signing, durable preparation, and order
lookup with zero expiration. This lets the Dual MM port use a share-sized buy
limit for a BTC5 hedge. A price improvement leaves unspent cash and cannot
increase the signed share quantity. A partial GTC fill can leave the remainder
working. The strategy must still request a cancel, retain the remaining reserve,
and verify terminal status and fills. The production placement gate and the
single-order GTD test scope continue to apply.

For a loopback check with fixture credentials, use `python3 scripts/smoke_v3.py
--binary target/debug/pm-engine --mode owner --buy-kind GTC`. This checks the
authenticated Rust request, reconciles the fixture trade and fees, then reopens
the journal with the mock venue and credentials removed.
 [Polymarket limit orders](https://docs.polymarket.com/trading/place-orders#place-a-limit-order)

A private prepared request contains validated outbound bytes only in memory.
Its durable receipt contains intent ID, order hash, signature hash, request hash
and length, order type and expiration. Kind 1/2 records and the committed account
provide the unsigned fields. Kind 3 is explicitly distinguishable from the old
full-body representation. The writer validates the reservation and envelope,
deduplicates intents/hashes, writes only the receipt, and moves the same request
into Pending. The existing commit proof and one-use SendPermit release that
buffer. No public-record decoder can manufacture a send permit. Restart checks
the order hash/economic metadata and holds exposure; it neither regenerates a
signature nor claims that a redacted signature can be verified from disk.

Authenticated GTD orders can now carry `post_only:true` through the shared
`pm-oms::Submission` boundary used by both paper paths. It is not an EIP-712
field, so true requires `private=2` with `post_only=1` in the durable receipt;
false retains byte-identical `private=1` and omits the new input/INFO field.
Replay and the venue edge compare the flag with the original input and expected
order. Incompatible FAK/FOK and format-1/2/3 inputs are refused. See
[the maker submission design and checks](POST_ONLY_EXECUTION.md).

The venue edge accepts typed POST and DELETE permits, not arbitrary method/body
pairs. Before opening a socket it rehashes the permit bytes, checks the durable
receipt, parses the order exactly once, compares all expected signed fields,
verifies the signature and unsigned routing flags, and checks credential owner.
DELETE is bound to the recorded exact order hash. GET takes a 32-byte hash.
Only `/order` and `/data/order/{hash}` are added to the existing authenticated
reader surface; no auth/credential creation or unrestricted path API is added.

The L2 timestamp is supplied at the edge. HTTPS uses the existing fixed-root
direct Hyper transport, deadlines and no redirects/retries. The only credential
destinations are the official CLOB origin or explicit numeric-loopback HTTP.
The transport implements HTTPS writes, while the engine continues refusing
production placements until the hash/balance/live qualification gates exist;
there is no boolean bypass. Loopback exercises the real authenticated wire
contract. Tests use public synthetic credentials; no live order is submitted.

Authenticated responses are projected before journaling. Known order/status,
economic and identity fields are validated and normalized; owner becomes its
hash. Unknown fields and arbitrary error strings are discarded. Invalid or
unparseable responses retain only status, length, SHA-256 and a coarse class.
Every stored exchange also binds its request digest/length, operation, origin,
credential reference and timestamp. POST replies bind the Prepared sequence;
DELETE replies bind the Cancel sequence. Replay validates these links before
deriving an observation. Error/ambiguous replies keep existing exposure.

Alternatives rejected: persisting real signed bodies or credentials; rebuilding
the body after fsync; substituting credentials after a permit is released;
minting permits from decoded receipts; re-signing on recovery; accepting an
arbitrary URL/method as the authenticated transport API; and mixing a new
authenticated reply with legacy raw mock observations. The new journal path
adds no crypto or serde dependency to journal I/O. The venue can depend on the
existing journal's typed permits without changing any core layer.

Review of the unmodified official SDK serializer found a wire mismatch that the
old mock accepted: CLOB salt is a JSON number, whereas the legacy envelope used
a string. Format 4 uses numeric u64 salt; formats 1–3 retain exact legacy replay.
The SDK oracle now emits signed JSON as well as digests/signatures. A regression
compares all fields and JSON value types for four ordinary deposit-wallet orders;
the authenticated edge rejects string salt before connecting. Wide uint256 salt
vectors remain signing-only and explicitly fail the SDK's u64 serialization.

Acceptance on Darwin arm64 / Rust 1.93.0: release engine/venue tests pass all
73 cases, including 40 process scenarios. The separately rebuilt default release
passes both format-3 and format-4 independent Python smoke runs. In format 4,
Python checks seven HMAC-authenticated order requests, two trade reads and eight
RPC reads. One POST produces one booked transaction: cash 7,970,000, inventory
5,000,000 and fees 30,000 micro-units. Signing credentials are removed before
recovery/cancellation, API credentials and servers before final offline replay;
state is identical and credential/signature canaries are absent. The default
release ignores the fault-injection environment variable. Results are recorded
in [authenticated_release_smoke.json](evidence/signing/authenticated_release_smoke.json).

The smoke server initially paused in Python HTTPServer's reverse-DNS startup;
a macOS process sample identified `socket_gethostbyaddr`. The loopback fixture
now binds its numeric server name directly, avoiding that unrelated network
lookup. Both smoke modes then finish using only local peers. This does not
change engine deadlines or retry behavior.

Remaining live blockers include accepted mainnet hash qualification, balances
and allowances, on-chain wallet authorization, credential rotation, heartbeat
and kill controls, feeds/strategy orchestration, Linux deployment and soak tests.
No production order was submitted. Authenticating requests and passing offline
SDK comparisons do not satisfy those qualification gates.

Final full `scripts/ci.sh` passes 324 tests with zero failures and the same two
opt-in tests ignored. All 337 forbidden layer probes and 25 controls pass;
all-feature workspace Clippy and cargo-deny pass. The root normal-edge graph
remains 15 direct third-party dependencies and 91 total packages (81 external).
The only root lockfile change is the existing local venue-to-journal edge.

## Finalized balance reconciliation

Measured correction to F55's proposed 4 KB bound: the already archived public
Polygon block bodies in `evidence/receipts/ctf-v2-public-20261128.json` are
4,595–7,634 bytes (43–87 transaction hashes), even with full transactions disabled.
Balance/chain replies retain 4 KB; block replies use the existing receipt reader's
64 KiB bound. Larger blocks fail closed. This is a bounded compatibility change,
not evidence of coverage for every mainnet block size.

Requirements follow plan 2.7/F55/F75: two independent RPC origins, chain 137,
fixed pUSD/CTF balanceOf calls for the committed maker (not the signing EOA),
a shared finalized block, deterministic journal replay, and conservative funds
while reads fail. CLOB balance/allowance is not authoritative and cannot open a
funds gate. This change does not grant approvals or enable production placement.

Acquisition reads both finalized heads and selects the lower height, checks its
canonical hash on both providers, and pins both balance calls to that hash with
EIP-1898 requireCanonical. There is no latest tag, arbitrary call data, transaction
method, redirect or retry. The existing verified-root transport retains 2 s
connect / 3 s call / 8 s round deadlines. Provider pairs are concurrent; each
round owns its tasks and drops/aborts them on failure or deadline. Only public
contract constants from the official contracts page are used. This slice covers
CTF markets and their pUSD collateral, not ExchangeV3/PositionManager markets.

RPC observations retain selected typed values plus original response length,
SHA-256 and a fixed fault class. Unknown fields and provider error text are
not persisted. Successful balance results must fit signed micro-units without
rescaling. A response cannot supply a different wallet, instrument or contract.
The endpoint config is bound by a digest, never stored as a URL that may contain
provider credentials. Provider IDs alone cannot prove operational independence;
the operator must select independent HTTPS hosts. Numeric loopback is for tests.

The new pure pm-reconcile core receives explicit time, validated readings and
ledger values. No clock, network, serialization or wallet knowledge enters it.
A fresh account needs two clean readings. Once healthy, failed rounds retain the
last chain budget for at most 120 s; after that, new orders are held until two
clean readings. More than 600 s without a valid reading latches a pause. Two
healthy readings are necessary but insufficient to clear that latch: the explicit
resume-balances command also records an operator approval reference. Clock
regression fails closed. Repeated unexplained differences hold the account;
changes outside ledger explanations plus 50% of the previous asset balance are
implausible faults. Finalized heights cannot regress or change hash at one height.

Receipt-backed execution deltas retain their canonical block anchor in the
reconstructed account index. Comparing a balance at height N uses opening funds
plus only finalized receipt deltas through N. Later confirmed entries and all
provisional entries are excluded. A normalized final execution with no block
anchor cannot silently enter this comparison; it holds balance qualification.
The index is rebuilt from existing receipt evidence, preserving old journals.

reconcile-balances DIR PROVIDERS.json binds the provider configuration on first
use for format 4 and commits each result as a tagged kind-13 Reconcile record.
Old untagged execution evidence keeps its existing meaning. A round records its
inputs and derived comparison together; replay recomputes the conclusion without
RPC. Crashing after replies but before commit leaves no new qualification. A
failed attempt records a fault, never a successful read. Once tracking is bound,
place-clob advances and commits the funds clock before testing the gate. Available
funds are bounded by both the ledger and the last chain balance less open holds,
provisional debits and settled debits after the sampled block. Provisional or
later incoming assets cannot raise that chain budget. Cancels and reads continue.

info remains a deterministic offline view as of the last recorded event; it
reports the balance sample, comparison, gate, and that event time. It does not
pretend an old sample is current. Ordinary and automated production
placement remain subject to independent hash, authorization, clock and
operational qualification.

Rejected alternatives: trusting one RPC or balance-allowance, mixing heights,
comparing all finalized ledger entries with an older chain block, adopting an
external deposit by overwriting the ledger, counting a failed read as a success,
re-reading RPC during recovery, or automatically clearing a prolonged-outage pause.
Primary references: https://docs.polymarket.com/resources/contracts.md,
https://docs.polymarket.com/concepts/pusd.md, https://eips.ethereum.org/EIPS/eip-1898.

Acquisition duration is also enforced at the engine boundary. A round exceeding
8,000 ms is recorded as Deadline even if the runtime returned complete replies;
scheduler stalls or machine suspension cannot refresh the last valid sample.
Observation time is captured before persistence. A very long failed attempt is
still journaled, rather than discarded because its duration exceeds a reporting
bound. The explicit-time regression verifies both the 8,001 ms failure and a
601-second pause across replay.

Validation on Darwin arm64 / Rust 1.93.0: 302 workspace tests and 46 independent
process cases pass; two existing long opt-in tests remain ignored. The changed
engine, venue and reconciliation crates pass 97 release tests. All-feature
Clippy, cargo-deny, 340 forbidden layer probes and 26 controls pass. A full
`scripts/ci.sh` run passed; the final duration regression is additionally covered
by the final workspace/release runs. No external dependency was added: the
normal graph is 15 direct third-party dependencies, 92 total packages including
81 external packages. The new core includes the same checked-arithmetic and
no-floating-point lint policy as the other core crates.

Default release acceptance passes formats 3 and 4 and the new
`--authenticated --balances` Python scenario. Python independently checks the
ABI maker/token, fixed contracts, canonical block pin and HMAC. The balance
scenario performs 30 balance RPC calls, eight receipt calls, two trade reads and
seven authenticated order requests (one POST). An older block excludes incoming
shares; the next matching block releases them. Final cash is 7,970,000, inventory
5,000,000 and fees 30,000 micro-units. Credentials and peers are removed before
identical offline replay. Default builds ignore both balance crash hooks, and
the journal contains none of the secret/signature canaries. See
[release_smoke.json](evidence/balances/release_smoke.json).

The default release also completed two read-only public Polygon rounds against
`polygon.drpc.org` and `polygon.publicnode.com`, using the public burn address
and token 1234. The first selected block 98,093,229 from heads 98,093,229 and
98,093,230; the second selected 98,093,234. Both providers agreed on 8,384,776
collateral micro-units and zero shares. The temporary ledger started at zero,
so both comparisons correctly remained Mismatch/Held without adopting the
public balance. Rounds took 5,220 ms and 7,397 ms; block bodies were 5,770–6,394
bytes, independently confirming why a uniform 4 KB cap is incompatible here.
These observations establish this reader path, not operator wallet authorization,
allowances, exchange-clock qualification or live trading. Evidence and the
reproducible read-only probe are
[public-20261128.json](evidence/balances/public-20261128.json) and
[probe_public_balances.py](../scripts/probe_public_balances.py).

The release verification initially encountered missing source files in the
temporary Cargo registry cache. Cached crate archives were checked against the
unchanged lockfile checksums and restored to a separate user cache; final Clippy,
workspace and release checks then passed. No dependency version changed.

## Finalized authorization checks (design before implementation, 2026-11-28)

Requirement: balances alone do not establish permission to spend pUSD or CTF,
nor does a configured EOA address prove that a deposit wallet accepts its
signature. Add a read-only, journal-owned check for the existing CTF exchange
scope (signature types 0 and owner-style 3). This does not submit approvals,
enable live placement, infer owner() semantics, or implement session signing.

Primary contracts: Polymarket/ctf-exchange-v2 at
`ccc0596074f4dfd62c944fbca4de252893b82b4b`, Trading.sol `_validateOrder`
rejects makerAmount == 0 before signature validation; both taker and maker
matching paths call it. Signatures.sol `_verifyPoly1271Signature` requires
maker == signer, nonempty wallet code and ERC-1271 validation. The official
wallets-auth documentation additionally requires pUSD and CTF approvals to
NegRiskAdapter `0xd91e80cf2e7be2e162c6513ced06f1dd0da35296` for negative-risk
CTF orders. This is not the similarly named collateral adapter.

Sources: [Trading.sol](https://github.com/Polymarket/ctf-exchange-v2/blob/ccc0596074f4dfd62c944fbca4de252893b82b4b/src/exchange/mixins/Trading.sol#L54),
[Signatures.sol](https://github.com/Polymarket/ctf-exchange-v2/blob/ccc0596074f4dfd62c944fbca4de252893b82b4b/src/exchange/mixins/Signatures.sol#L156),
[wallet approvals](https://docs.polymarket.com/trading/wallets-auth.md).

Mechanism: a dedicated AuthorizationRpc, with its own versioned policy digest,
uses the same two committed balance providers. It checks chain 137 and reads
fixed allowance/isApprovedForAll calls pinned with EIP-1898 requireCanonical
to the last qualified finalized balance block. Both providers must agree on
every selected value. Normal CTF needs its exchange; negative-risk CTF also
needs the NegRiskAdapter. uint256 allowances stay exact in evidence and are
conservatively capped only when converted to engine micro-units. The balance
reader remains balanceOf-only; no arbitrary eth_call interface is exposed.

The signer constructs only a zero-maker/zero-taker order challenge, with a
fixed metadata discriminator, block hash as salt, and a monotonic journal
generation as timestamp. The committed maker, token, exchange and signing
identity determine the remaining fields. Type 0 uses local ECDSA recovery;
type 3 additionally checks nonempty code and ERC-1271 (from the exchange
address) with the existing ERC-7739 wrapper. The ephemeral signer thread
checks the configured key; neither key nor full challenge signature enters
the journal. Persist only context, digest, signature hash/length and selected
RPC evidence with raw response hash/length. Replay verifies context, digest,
binding, response shape and the resulting decision. As with private Prepared,
redacted signature bytes cannot be cryptographically reverified offline.
The challenge proves acceptance of this non-executable challenge only: it is
not proof that a wallet's arbitrary policy or the CLOB accepts a real order.
Unsupported session formats or contract responses hold qualification.

Commit Bind and Begin before loading a key or making requests. Begin clears
the prior result, so interruption, missing credentials or SIGKILL cannot leave
an old success active. A Round must match the pending generation and context;
failed attempts are durable and immediately hold new placement. The RPC round
has the existing 2 s connect / 3 s call / 8 s total bounds, no retry/redirect,
and at most fourteen selected observations. A pair owns its tasks and sockets;
JoinSet cancellation aborts unfinished children. The single journal writer
owns all gate state; no concurrent mutation occurs. Value responses are 4 KiB;
code responses are 64 KiB, stored only as code hash/length. RPC errors and URL
secrets are not persisted. Oversized, mismatching and malformed replies fail
closed. This administrative path allocates and blocks; it is not a hot path.

Authorization validity ends on any changed finalized balance block, failed
attempt, clock rollback, unavailable funds gate, or more than 120 seconds
since the successful read. Explicit Tick records before signing and Prepared
make expiry replayable. Finite allowances cap buy funds after subtracting the
same pending/open/post-block outgoing amounts used by balance reconciliation;
incoming funds never replenish an allowance. Missing CTF approval caps sells
to zero. Existing unbound loopback fixtures stay compatible; binding is
permanent and cannot be undone by deleting a config file. Cancellation and
recovery do not require new permissions or a signing key.

Alternatives rejected: owner() guesses (not equivalent to ERC-1271, especially
with delegated/session accounts); broadcasting an actual order signature to
RPC before Prepared; recording private signatures; treating maxUint256 as a
signed integer; reusing cached success after an interrupted check; adding
general call or transaction methods to the balance RPC boundary. Validation
will cover independent ABI/signature fixtures, two-peer faults, replay
substitution/expiry, finite-allowance accounting and process interruption.

Implementation and validation (Rust 1.93.0, Darwin 27.2.0 arm64): the new
`check-authorizations` command implements the above contract. Twelve zero-amount
EOA/deposit-wallet signatures match py-clob-client-v2 1.0.2 byte for byte across
both CTF exchanges, two block/generation pairs and integer bounds. The four-event
golden journal is generated independently in Python and checks the finite
allowance budget and expiry as well as selected evidence and decision fields.

The workspace passed 315 tests with zero failures and the same two opt-in long
tests ignored. All 51 process scenarios passed; 109 engine/venue release tests
passed. Formatting, all-feature Clippy, debug/release production checks, core and
layer checks, 340 rejecting probes/26 controls, cargo-deny and dependency bounds
passed. No dependency changed (15 direct third-party, 92 total packages in the
normal workspace graph). The broad runs exposed two test clock assumptions:
the old prolonged-pause unit test mixed recorded and real time, and a new crash
test compared state across a deliberately time-recording rejected placement.
Both assertions now respect explicit event time; production timing logic was
unchanged. The failed test stages and release verification were rerun to pass.

All four default-release Python smoke modes passed. The authorization mode
independently checks 28 RPC requests, including exact ERC-1271 calldata against
the Python signature oracle and both negative-risk spenders. It also checks
30 balance reads, 8 receipt reads, 2 authenticated trade reads and 7 authenticated
order calls (one POST, to loopback only). Permission cash budgets progress from
3,000,000 to 700,000 after Prepared, 970,000 after actual 2,030,000 debit,
zero after changing the balance block, then 2,970,000 after a new authorization
read. Settled cash is 7,970,000, shares 5,000,000 and fees 30,000. Recovery/cancel
run without the signing key; only the public fixture key is restored for the
second challenge and removed again. Deleted credentials/config and stopped peers
do not change offline replay. Secret/signature canaries are absent, and default
release ignores fault hooks. See [release_smoke.json](evidence/authorizations/release_smoke.json).

This is local protocol and lifecycle evidence. No operator-controlled wallet
was qualified, no approval transaction or production order was sent, and Linux,
session-key signatures, real-order authorization/accepted hashes, exchange-clock
qualification, heartbeat/kill controls and operational soak remain outstanding.

## Session-key signing (design before implementation, 2026-11-28)

Requirement: an already-authorized deposit-wallet session EOA must be usable
for the same authenticated order, reconciliation and keyless-recovery lifecycle.
Do not infer its role from maker != EOA, change the exchange order hash, fall
back to an owner signature, or send any session authorization/revocation
transaction. Actual live acceptance, current scope/expiry and revocation remain
qualification evidence to obtain; a valid wrapper alone proves none of them.

The journal's structural envelope check must also accept type-3 length 480
before issuing Pending. It remains a structural/economic check, not a signer
role oracle: exact cryptography and committed role are checked by the typed
venue edge before any socket is opened. The old 65/317 lengths remain accepted
for their existing types. No length other than 65/317/480 is added, and no new
request body or private signature is persisted.

The [official session-key contract](https://docs.polymarket.com/trading/session-keys.md)
and the unmodified SDK implementations agree on the outer encoding:
`abi.encode(bytes32(sessionEOA), bytes32(0), bytes(innerERC7739))` followed by
the 32-byte repeated `6492` marker. The signer ID is a left-padded address; the
dynamic offset is 96 and the inner signature is the existing 317-byte wrapper.
The full canonical signature is 480 bytes, including three zero pad bytes.
Both maker and order.signer remain the deposit wallet and signatureType remains
3. L2 authentication and the outer signer ID use the session EOA. Sources:
[TypeScript wallet.ts](https://github.com/Polymarket/ts-sdk/blob/1ba55c0dc2be61194680817618e85280a36c096b/packages/client/src/wallet.ts#L88),
[Python wallet.py](https://github.com/Polymarket/py-sdk/blob/aca3b8fc7bc9a486d8dbc9ca9faaafacca4ed5ef/src/polymarket/_internal/wallet.py#L192).

Add fixed-size no_std signing and strict verification in pm-sign. Verification
recovers the expected EOA from the nested signature, then compares every byte
of a reconstructed canonical envelope; alternate offsets, nonzero reserved
word/padding, wrong signer IDs, trailing bytes and nested session wrappers fail.
No allocator, unsafe code, crypto replacement or release dependency is needed.

Public identity gains an explicit `wallet_signer: "session_key"` option.
Omission preserves owner behavior and byte serialization for existing accounts;
the default owner value is not serialized. A session identity requires type 3
and new authenticated account format 5. Formats 1–4 cannot silently acquire
session semantics. The old binary already refuses format 5. No automatic
in-place journal migration is introduced. Format 5 uses the same redacted
PrivatePrepared encoding, committed send permits, selected authenticated replies
and receipt accounting as format 4. The configured role is passed to the venue's
pre-send verifier; neither signature length nor peer data chooses the mode.
Changing an identity input after initialization cannot change the committed role.

Authorization contexts also bind the role, omitting the owner default in v1
records. Session checks use binding policy version 2 and the 480-byte envelope
around the same non-executable challenge. Owner policy version 1 and all golden
bytes remain unchanged. A v1 binding cannot qualify a session account, and a
v2 binding cannot qualify an owner account. The fixed RPC call set, block pin,
timeouts, response limits, Begin-before-key rule and freshness rules are unchanged.
Scope/expiry are not guessed from the envelope's reserved zero word. ERC-1271
checks are facts about the pinned block, not guarantees about a later real order.

Validation will use the installed, pinned official Python SDK's own wrapper
function with public fixture keys/signatures; no copied wrapping implementation
serves as the sole oracle. Cover both CTF exchanges, BUY/SELL, integer bounds,
zero-amount challenges, malformed/downgraded wrappers, cross-role/account
replay, redaction and crash recovery. Independent Python release peers must
verify actual outbound session signatures and complete the order/receipt/funds
flow. Compatibility is checked against all existing owner fixtures. This change
does not enable production POST, create credentials, grant permissions or claim
that a synthetic session key is authorized by a real wallet.

### Session signing implementation and validation (2026-11-28)

Implemented the fixed-size session wrapper/verifier, explicit public signer role,
format-5 Opening, role-bound typed send edge and authorization-v2 policy. Owner
defaults are omitted from serialization and existing golden files are unchanged.
The first end-to-end test exposed the journal's old 317-only structural limit;
the accepted type-3 sizes now include 480 while exact cryptography and mode remain
the venue verifier's obligation. No new production dependency or unsafe block
was added. Both new golden files reproduce byte-for-byte with the pinned SDK.

Validation on Darwin arm64, Rust 1.93.0 and Python 3.14.8:

- Workspace tests: 319 passed, zero failures, two opt-in tests ignored
  (`random_differential_full` and `kill_full_matrix`).
- Engine fault-injection process suite: 55 passed. Session cases cover four
  placement interruption boundaries, three authorization interruption boundaries,
  invalid/legacy initialization, stale permission invalidation and keyless
  recovery/cancel. Identity-file edits cannot downgrade the persisted role.
- Release tests for engine, venue, signer and journal with all features:
  261 passed, zero failures, `kill_full_matrix` ignored.
- All-feature Clippy, fmt, dependency audit, source/layer checks, production
  debug/release checks and 340 negative compile probes / 26 controls passed.
  The release dependency counts remain 15 direct, 92 total / 81 third-party.
- Rebuilt default release binaries after feature-enabled tests. All five Python
  smoke modes passed: configured, authenticated, balances, authorizations and
  session key. The last mode verifies actual outbound order fields, signature
  and hash against the official SDK and verifies both zero-challenge calldata
  values. It exercises 7 authenticated order calls with exactly 1 loopback POST,
  2 trade reads, 8 receipt reads, 30 balance reads and 28 authorization reads.
  Permission cash follows 3m → 700k → 970k → 0 → 2.97m, with actual final cash
  7.97m, inventory 5m and fee 30k. After keys/configs are removed and RPC peers
  stopped, offline replay is identical. Inner/outer signature and credential
  canaries are absent from the journal, and the default binary ignores injected
  crash-hook environment variables.

The reproducible smoke result is
[`session_release_smoke.json`](evidence/signing/session_release_smoke.json).
Linux, the two opt-in long tests, operator-controlled wallet session grants,
current scope/expiry and real-order accepted-hash qualification were not verified
in this slice. Production POST remains unconditionally held. Exchange clock,
live qualification, heartbeat/kill controls, feed/strategy integration and
operational soak remain part of the unfinished trading-system goal.

## Exchange clock qualification (design before implementation, 2026-11-28)

Requirement: qualify the CLOB clock explicitly, account for whole-second
quantization and round-trip delay, and stop new sends after stale samples,
clock steps or process suspension. Offline replay must apply recorded decisions
without reading a clock or contacting a server. This implements the planned
`pm-clock` and `GET /time` boundaries; market metadata/endDate integration and
the existing production qualification gates remain outstanding.

The [current official contract](https://docs.polymarket.com/api-reference/data/get-server-time.md)
is an unauthenticated GET returning one JSON int64 of Unix seconds. No API
credential, signature, arbitrary URL, redirect, retry or new endpoint is needed.
Only the committed CLOB origin's `/time` is read, with a 64-byte response cap
and the existing 2-second connect / 3-second call bounds. Request cache bypass
headers do not establish server accuracy; the endpoint remains a trusted source.

`pm-clock` is allocation-free no_std integer arithmetic with explicit samples.
A timestamp S describes [S,S+1 second); at receive, extend the upper endpoint by
the entire measured RTT, never by RTT/2. Include 50 ms for paired wall/monotonic
measurement uncertainty and 500 ppm relative clock drift while extrapolating.
Use checked arithmetic throughout. Qualification policy (ours, not an exchange
promise): RTT <= 2 seconds, complete offset interval within +/-5 seconds, width
<= 4 seconds, sample age <= 30 seconds, and wall vs monotonic elapsed disagreement
<= 50 ms. Fresh samples are required after any failure. The pure API also exposes
lower/upper bounds and the plan's conservative deadline calculation; market
endDate must later come from verified metadata, not an invented deadline.
Pauses invalidate a lease when they exceed its age limit or cause wall/monotonic
disagreement; a shorter pause within those limits is not automatically a fault.

`check-clock DIR` permanently binds this additional prerequisite to an existing
format-4/5 account, using its committed public origin and no credentials. Bind,
Begin, Round and Check are separate kind-13 clock decision records with schema
version 1. Begin clears old success before I/O. Round records only selected
seconds, local measurement facts and bounded response proofs, and Check records
explicit wall/elapsed facts. Replay validates/recomputes the recorded decision;
it cannot recreate a runtime lease. Existing account formats/goldens stay intact.

Once bound, each new placement explicitly obtains one fresh sample in the
engine before wallet signing. The sample's process-local Instant anchor never
enters the journal. It is checked after signing and again at the HTTP dispatch
point, after connection/handshake and immediately before send_request. A failed
late guard consumes the committed permit without POST or automatic retry; the
existing uncertain-order hold/recovery rules remain conservative. In-flight
requests cannot be recalled. All new clock decisions are committed before they
affect later placement decisions. Unbound legacy loopback accounts retain their
existing behavior; production placement remains unconditionally closed.

Hyper queues a request for a separate connection driver, so checking only before
send_request is insufficient. The driver also owns a clone of the same
non-serializable lease; a safe AsyncWrite wrapper around the raw TCP stream,
below TLS, rechecks at poll_write, poll_flush and poll_shutdown. A wrapper above
TLS would only guard admission of plaintext: rustls can buffer ciphertext and
flush it later, including error-alert writes initiated by its read path. The
raw-stream guard covers all these writes and handshake writes as well. A queued
request cannot start writing after the lease has expired. Socket reads remain
allowed for in-flight responses; a TLS read requiring a new write may fail.
No production mutex,
new thread or unsafe pin projection is introduced; the stream is Unpin. A
test-only scripted clock exercises expiry between enqueue and actual write.
As with all user-space checks, this is not an atomic real-time guarantee across
arbitrary OS preemption between a check and a socket syscall.

Authentication timestamps use a currently valid runtime interval's midpoint.
Recovery/cancel/trade discovery refresh a bound clock once per command, not
inside header construction; failed clock qualification does not prohibit these
operations and their existing local timestamp is the fallback. This fallback
may be rejected by the server, so it is not a claim of guaranteed cancellation.
No signed input field is silently changed. Tests must cover quantization and
adversarial delay, +/-2-second offsets, overflow, stale/stepped clocks, both
dispatch checks, crash prefixes, redaction and no-key/offline recovery. A public
read of the real endpoint may establish compatibility, never live trading.

Implementation and verification: clock-bound orders obtain a fresh sample before
signing; after signing and again before/within dispatch, the same lease is
checked. The transport guard sits below TLS so buffered ciphertext and writes
triggered by TLS reads cannot evade it. Cancellation and discovery preserve
their existing no-signing-key behavior when time qualification fails. No account
format was migrated, old fixtures remain unchanged, and production submission
remains hard-held. Persisted bounded offsets use i64: using i128 initially
failed the untagged journal deserializer, caught by reloading every golden prefix.

On macOS 27.2 arm64 / Rust 1.93.0: workspace 332 passed / 2 ignored, process
suite 58 passed, selected release engine/venue/clock/sign/journal with all
features 277 passed / 1 ignored. Formatting, all-feature Clippy, pure-core,
layer/self-test, debug/release production, cargo-deny and dependency checks
passed; layer probes report 340 rejections and 26 controls. The default release
binary was rebuilt last. All five previous Python account profiles and both
new clock-bound owner/session profiles passed. The seven-event independent
fixture reproduces byte for byte. Linux CI and long opt-in tests were not run.

The single unauthenticated real-endpoint probe received no HTTP response and
recorded Held/Transport at approximately two seconds; a separate TCP-only
diagnostic also timed out. It is not a successful live compatibility check.
No credentials existed during the time read, no signing key was created, and
offline replay reproduced the failure with zero orders. Full results,
provenance, limits and reproduction commands are in
[clock evidence](evidence/clock/README.md). Market metadata and cutoff gates,
live account qualification, heartbeat/kill and the continuous engine remain
separate outstanding requirements.

## Market metadata and send cutoffs (design before implementation, 2026-11-28)

Requirements: plan 2.1/F42/F57/F72 and 4.7 require an explicit supported market,
outcome-to-instrument mapping, current price/size rules, and independent OMS and
venue checks before new orders. The venue must recheck after queuing and at the
socket. Cancellation and receipt recovery remain available after a market closes.
The scope remains the planned BTC/ETH five-minute markets; other products need
their own fence policy. This does not complete the continuous feed/strategy loop,
closure-distribution research or ExchangeV3 trading support.

Primary evidence changes the routing contract: the official
[API migration guide](https://docs.polymarket.com/migrate/polymarket-v2/api-integrations.md)
selects Gamma `version="v1"` from `clobTokenIds`, and `version="v2"` from
`positionIds`, even when both exist. CTFExchangeV2 uses EIP-712 domain version 2;
Protocol V2 positions require ExchangeV3/domain version 3 and PositionManager
balances/approvals. Those version concepts must not be conflated. A current
public BTC five-minute example is v1; the archived XRP five-minute example and
new open XRP examples are v2. Existing account formats support CTF only. This
slice parses both metadata versions but explicitly holds unsupported settlement
routes; enabling V2 later requires its actual signing/accounting implementation.

`pm-feeds` owns Gamma field names, parsing and its bounded public HTTPS reader.
Use only GET `/markets/{id}` at `https://gamma-api.polymarket.com`, or numeric
HTTP loopback for tests. IDs are canonical positive decimal strings; no caller
path/query, redirects, retries, proxy environment or credentials. The direct
reader reuses the approved hyper/Tokio/rustls versions, 2 s connection / 3 s call
deadlines and verified roots, with a 128 KiB response cap. It has its own small
HTTP edge so Gamma does not pass through `pm-venue`. A new general transport
framework is unnecessary. `/markets?slug=...` defaults to open markets: public
research must use `closed=any` with an identifier when examining closed samples.

Parsing never uses floating-point arithmetic. Use serde_json RawValue for exact
numeric tick/minimum-size lexemes, then existing fixed-point parsers. Outcomes,
prices and identifiers accept either arrays of strings or JSON-encoded arrays,
including mixed shapes. Missing/null/empty required fields, unknown versions,
duplicate or ambiguous outcomes, invalid IDs and inconsistent array lengths
reject the sample and increment a bounded parse-failure counter. Outcome prices
are bounded micro-unit observations including zero/one, never order quantities.
Optional closedTime may be absent/null on an open market; a malformed value
rejects the sample. Preserve its normalized value for later fence work.

Use time 0.3.55 with default features disabled and only parsing enabled for date
validation, with no system-clock/timezone/serde features. Accept explicit RFC3339 timestamps and the
observed `YYYY-MM-DD HH:MM:SS[.fraction]+00` shape; normalize to checked positive
Unix nanoseconds, reject leap seconds and precision beyond nanoseconds. This
avoids a second Gregorian calendar implementation. See DEPS for the dependency
tradeoff and measured graph before acceptance.

The output includes venue-neutral `pm-types::MarketMeta`: instrument, tick,
minimum quantity, window bounds, accepting/active/book/closed flags and optional
closure time. Routing remains an edge fact. A BTC/ETH `*-updown-5m-<start>` slug
must identify an aligned 300-second interval whose end exactly equals endDate;
outcome selection is by exact name, never a fixed Up/Down array index. Other
slugs remain inspectable but unqualified. Immutable binding fixes source market
ID, desired outcome and the account's instrument. An observed end/window or
settlement-route change cannot silently extend an already bound market.

`check-market DIR SOURCE.json` binds the metadata prerequisite to format 4/5.
It also requires/binds the explicit CLOB clock. Bind, Begin, Round, Check and
order-policy decisions are kind-13 facts with their own versioned binding;
Begin invalidates previous success before HTTP. Public raw bodies are persisted
to content-addressed sidecar files before the normalized Round is committed;
filesystem errors stop qualification. Unknown response text never becomes
order instructions or journal diagnostic messages. No private API credentials
are sent to the feed. Replay applies/recomputes recorded facts without current
time or network and restores neither a clock lease nor send authority.

Every bound placement refreshes clock first and metadata second, before key
loading. The clock's 30-second lease therefore also bounds metadata age. Record
checks after acquisition and signing, before Prepared. Use the qualified tick
and minimum quantity, rather than the initialization placeholder. A failed
order policy produces a recorded LocalPolicy rejection without reservation or
Prepared. Account-wide metadata failures hold new orders, not cancellations.

The pure OMS gate uses explicit clock bounds. It requires the lower bound to
have reached the window start; all new sends require upper <= end - 5 s - width.
GTD additionally requires exactly expiration=end+60 s and upper <= end-125 s-width;
FAK/FOK retain zero expiration. Price tick, minimum quantity and instrument must
match. The venue validates the same committed order fields independently, then
constrains its copied clock lease with the absolute window/end/lead-time limits.
The existing below-TLS stream guard rechecks these limits at every write/flush,
covering a pause after venue validation. No mutable shared policy, unsafe code,
new production thread or automatic POST retry is introduced. Already-sent data
and the tiny check-to-syscall OS-preemption interval retain the documented limits.

Tests must include official-shaped v1/v2 samples, mixed arrays, reverse outcome
ordering, missing/empty fields, wrong token/route/window, exact ticks and dates,
closedTime forms, independent early/late gate rejection, +/-2 s clocks, GTD/FAK
boundaries, delayed dispatch, crash prefixes, public reads without credentials,
raw-sidecar durability and offline replay. Existing fixtures and unbound
loopback compatibility remain intact; production placement remains hard-held.

Raw-body storage is part of the market Round contract. Under the journal's
exclusive writer lock, write a generation-specific create-new temporary file,
sync it, rename it to its SHA-256 name, then sync the sidecar directory before
committing Round. Sync the account directory when creating the sidecar directory.
Existing objects must be regular files with the expected bounded bytes. Replay
requires each committed HTTP Round's object and verifies its length/hash and
normalized parse result; missing or corrupted evidence stops replay. This assumes
an operator-owned account directory, not an adversarial concurrent filesystem.
An interrupted Begin or orphan raw object never restores prior qualification.
The recorded per-order decision binds the complete input hash. Reservation
rechecks that decision, the same clock generation/point and the pure policy,
including on replay, so a decision for another input cannot authorize Prepared.

Integration review found that the journal rejects unknown root entries. Reserve
one generic `evidence/` directory in its directory inventory, accepted only as a
real directory, like `backup/`; fresh initialization still rejects nonempty roots.
The journal never interprets application bodies. The engine owns the bounded
content-addressed files in `evidence/` and validates those referenced by its
committed market records. This avoids silently relaxing arbitrary root entries
or putting venue vocabulary into the journal layer. Copy the whole account
directory for backup, including evidence; a journal-only copy cannot replay
committed metadata rounds. Orphan objects have no authority and are retained.

Dependency acceptance rejected the initial chrono candidate: cargo-deny found
[RUSTSEC-2026-0543](https://rustsec.org/advisories/RUSTSEC-2026-0543), marking every
chrono version unmaintained. No exception is added. The replacement is the
maintained `time` crate's explicit RFC3339 parser, avoiding Jiff's broader
Temporal/timezone surface for this fixed input. Disable defaults and enable only
`parsing`; time 0.3.55 supports the pinned compiler (MSRV 1.88). The five normal
packages are time, time-core, deranged, num-conv and powerfmt. Both libraries can
normalize leap seconds, so reject the seconds field `60` before parsing, retain
the existing nanosecond-precision guard and rerun all date/golden/process cases.

### Implemented result and verification

`pm-feeds`, pure `MarketMeta`/OMS rules, `check-market`, durable raw evidence and
the independent venue/stream checks are implemented as designed. Reservation
also binds the complete recorded input and time point. Info derives whether the
last metadata still matches the recorded clock generation; a clock refresh alone
cannot reuse old market qualification. Existing formats and unbound loopback
flows remain compatible. New evidence directories are explicitly part of backup
and replay, with regular-file/directory checks and a completed sync chain on reuse.

The final CI script passed: 352 workspace tests, 63 process tests, no failures;
two existing opt-in workspace tests remain ignored. The all-feature release
selection passed 308 tests, with one existing opt-in test ignored. All-feature
Clippy, core/layer/production checks, dependency audit and all eight Python
default-release smoke profiles passed. The default binary was rebuilt after
fault-injection tests. The 13-event independent fixture reproduces exactly.
The initial Chrono dependency rejection was resolved by replacement, with no
advisory exception. Details, public evidence, executable hash and remaining
limits are in [market evidence](evidence/markets/README.md).

This does not qualify a live trading system. New-protocol ExchangeV3 signing,
PositionManager accounting/authorization, accepted-order and operator-wallet
evidence, continuous feeds, orchestration and heartbeat/kill remain outstanding.
The real direct-network connectivity failure remains unresolved; research HTTP
samples and loopback peers do not count as a successful live Rust connection.

## ExchangeV3 and PositionManager

The subsequent [V3 design](EXCHANGE_V3.md) adds explicit domain-3 accounts and
ledger-specific balances, authorizations, receipts and metadata routing while
preserving the CTF path. Its admission scope is GTD BUY and GTD/FAK/FOK SELL;
collateral-target FAK/FOK BUY remains rejected. The design was written before
implementation and records version compatibility and failure behavior.
See [V3 evidence](evidence/v3/README.md) for independent SDK, RPC and release
checks. This supersedes the preceding slice's V3 implementation gap, not its
live qualification, continuous-feed or operating-service limitations.

## Persistent execution runtime

The [runtime design and operator interface](CONTROL_RUNTIME.md) adds a real
long-lived writer, `pm-ctl` Unix control, durable paused starts and cancel-all
jobs, and a persistent STOP fence under TLS/socket writes. Once an account has
entered service mode, one-shot placement cannot bypass its pause or restart
policy. Existing order-control and account records keep their prior meaning.
The service remains a serial execution runtime: continuous market/strategy feeds,
automatic receipt/funds refresh and the independent full emergency-stop workflow
are still required. See the runtime evidence directory for measured checks.

## Continuous execution accounting

The subsequent [maintenance extension](SERVICE_MAINTENANCE.md) closes the preceding
manual receipt/funds refresh gap. A bounded read worker acquires trade pages,
finalized receipts, balances and wallet authorization while the owner continues
servicing control requests and known orders. Only the owner commits account
changes. Delayed earlier receipts do not starve later confirmed transactions;
restarts recover committed evidence and obtain new scan coverage before placement.
Maintenance enrollment is durable, so removing its configuration cannot disable
the scan gate. Missing signing keys inhibit authorization but do not prevent
receipt accounting or query/cancel. Runtime pause and latched balance-outage
resume remain separate explicit controls. This does not provide continuous feeds,
strategy orchestration, remote orphan reconciliation or full heartbeat/kill.

## Public book observation

The [market-stream extension](MARKET_STREAM.md) adds exact snapshot/delta books,
a bounded continuous public WebSocket reader, independent connection status and
durable input/decision replay. Only the service owner mutates and commits books.
The reader loses readiness on transport loss/backpressure and requests a new
snapshot after invalid input. Replay verifies recorded decisions without network
I/O. Historical books do not grant current-process freshness or order authority.

This closes the public CLOB book input gap for an experimental feature build.
It does not port dual_mm/WVM, supply every external strategy input, cancel
strategy quotes on FeedGap, qualify actual order-write freshness, reconcile
remote orphans or qualify live funds. [Evidence](evidence/market-stream/README.md)
separates local process oracles, public reads, default/enabled dependency graphs
and remaining operational limits.
