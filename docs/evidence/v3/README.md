# ExchangeV3 / PositionManager evidence

This records the initial V3 slice at `e5795a0`. Subsequent explicit FAK/FOK BUY
budget support and its separate validation are recorded in
[budget evidence](../budget/README.md); the historical results below are retained.

This slice qualifies an explicit **local protocol path**, not a live trading
account. No real keys, credentials, approvals or orders were used. The engine's
production placement gate remains closed. Design and admission limits are in
[EXCHANGE_V3.md](../../EXCHANGE_V3.md).

## Verified interface

`protocol_sources.json` records inspected official source URLs, revision and
hashes. The ExchangeV3 contract uses domain `3`, the existing signed Order ABI,
the existing seven-word OrderFilled data and a separate cash fee. Its zero-maker
amount rejection keeps authorization challenges non-executable. PositionManager
supplies ERC1155 balances and operator permissions; pUSD BUY allowance uses the
ExchangeV3 spender. CTF permissions and holdings stay separate. Source inspection
is not a verification of proxy implementation bytecode or live wallet grants.

An account must explicitly pair `protocol_version=3` with ExchangeV3 and use
authenticated format 4/5. Its balance binding/evidence and authorization policy
carry the PositionManager ledger. Missing ledger fields retain the old CTF
interpretation; version/address/ledger mismatches fail closed. Receipt execution
IDs have an `exchange-v3` prefix, while CTF keeps its old bytes and prefix.

GTD BUY and GTD/FAK/FOK SELL retain share-based size/progress accounting. FAK/FOK
BUY targets collateral and is rejected until a collateral-budget model exists.
The venue rechecks this even for an otherwise valid committed signature: order
kind and expiration are unsigned envelope fields. No alternate signing domain
or ledger is tried on failure.

## Independent signing and wire oracle

`../signing/v3_vectors.json` contains **27** deterministic vectors from unmodified
**polymarket-client 0.20.1**: EOA, owner and session signing; BUY/SELL; ordinary and
wide integers; six smoke orders; nine zero-amount challenges at three block and
generation pairs. Keys `02`/`03` repeated 32 times are public test keys and must
never hold funds. Sockets are disabled during fixture generation.

The generator calls the SDK typed-data, signature-wrapper and POST serializer
functions, and eth-account's standard EIP-712 encoder/signer. It does not copy
the Rust hashing implementation. It pins the package and checks the wallet and
typed-data source hashes against the previous SDK evidence. Fixtures include
full hashes, signatures and serialized envelopes. SDK 0.20.1 omits `postOnly`
when false; the engine emits that explicit false default. Tests compare every
other value/type exactly and check this difference explicitly.

Rust verifies all digest/signature bytes, challenges and mode lengths; changing
domain version, exchange or chain invalidates the signatures. Old CTF golden
fixtures continue to pass without regeneration. Additional checks cover
cross-ledger evidence/binding substitution, erased ledger fields, RPC calldata
targets, negative-risk-adapter exclusion, receipt exchange isolation and V3
metadata selection with both ID fields present. A committed V3 metadata sequence
replays with its raw evidence and without process-local send authority.

## Independent default-release flow

`scripts/smoke_v3.py` uses Python stdlib HTTP servers and saved SDK fixtures.
It checks the actual Rust POST/HMAC body and each read-only authorization call,
including complete owner/session challenge signatures. Two local RPC witnesses
check PositionManager/pUSD targets, the selected maker, spender, position ID and
canonical finalized block pins. They are deterministic test peers, not two
independent real-world operators.

The flow starts with 10 pUSD, buys five shares for 2 pUSD plus a 0.03 pUSD fee,
then sells them for 2.5 pUSD less a 0.01 pUSD fee. Expected final state is
**10.46 pUSD, zero shares and 0.04 pUSD total fees**, using actual receipt amounts
rather than the 0.44 limit price. It also checks:

* FAK/FOK BUY rejection without a signing key or outbound POST;
* delayed-order recovery and settlement with the signing key removed;
* idempotent receipt re-import, balance reconciliation and authorization
  invalidation whenever the finalized balance block changes;
* historical closed V2 metadata holds, terminal cancellation without DELETE,
  redacted journals, and identical replay after keys/configs and servers vanish.

The trading portion is deliberately not bound to a live five-minute window.
Positive V3 market-route/window decisions are deterministic Rust tests; the
Python metadata phase uses a historical public position market relabeled as a
synthetic BTC fixture and confirms its closed hold. Neither establishes current
market availability or live fill behavior. Results and executable hashes are in
`release_smokes.json`; check totals and limitations are in `validation.json`.

Final validation: CI passed **360 workspace tests and 63 process tests**;
the all-feature release selection passed **316 tests**. Existing opt-in ignored
counts are two in the workspace and one in the release selection. All-feature
Clippy, dependency audit, layer checks/probes and production-boundary checks
passed. All **three V3** and **eight prior** default-release smoke profiles passed.

Reproduce with the pinned toolchain and SDK environment documented in
[signing evidence](../signing/README.md):

```sh
python docs/evidence/signing/generate_v3_vectors.py /tmp/v3_vectors.json
cmp /tmp/v3_vectors.json docs/evidence/signing/v3_vectors.json
cargo test -p pm-engine -p pm-venue --all-features --locked
cargo build -p pm-engine -p pm-mock-exchange --release --locked
python3 scripts/smoke_v3.py --mode eoa
python3 scripts/smoke_v3.py --mode owner
python3 scripts/smoke_v3.py --mode session
```

No dependency, unsafe code or concurrency mechanism was added. The existing
RPC size/deadline limits and journal locking remain in force. Live domain/hash
acceptance, real wallet/session permissions and scope/expiry, CLOB cache refresh,
collateral-target buys, continuous feeds, operating services, Linux execution
and long soak tests remain outstanding. Earlier direct-network connectivity
failure was not reclassified by these loopback results.
