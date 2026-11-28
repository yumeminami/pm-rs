# ExchangeV3 and PositionManager (design before implementation, 2026-11-28)

Historical scope below describes the initial V3 slice. The subsequent
[explicit budget implementation](BUY_BUDGET.md) admits schema-1 collateral-budget
FAK/FOK BUY; share-target FAK/FOK BUY remains rejected. Live qualification
restrictions still apply.

## Contract and scope

Gamma protocol `v2` positions settle through ExchangeV3, EIP-712 domain version
`3`, and the PositionManager ledger. CTF markets retain their original exchange,
domain `2`, balances and permissions. Updating the binary must not migrate an
existing account, reinterpret its token, or change any old signature/journal
bytes. Account `protocol_version` names the **exchange signing version**, not
Gamma's version. An explicit new identity must pair version 3 with ExchangeV3;
version 2 remains paired with either CTF exchange. One account binds one ledger.

This slice enables GTD BUY and GTD/FAK/FOK SELL for an explicitly configured
ExchangeV3 account. FAK/FOK BUY is rejected before key loading and also at the
wire boundary: its target is collateral, while the existing engine's order
progress and risk reservation are share-based. Silently accepting those orders
would incorrectly classify improved-price fills as overfills. A later change
must introduce explicit collateral-budget progress/reservation semantics before
that admission restriction can be removed. This restriction does not change old
CTF replay. GTC remains outside the engine's supported order kinds.

New-order production transport remains disabled. No transaction submission,
allowance mutation, CLOB balance-cache mutation, live keys or live orders are
part of this implementation. RPC authorization remains fixed read-only calldata.

## Primary evidence

The [API migration](https://docs.polymarket.com/migrate/polymarket-v2/api-integrations.md)
specifies the domain change, trading ID selection, BUY collateral target versus
GTD share target, and separate fees. The
[contract migration](https://docs.polymarket.com/migrate/polymarket-v2/contract-integrations.md)
and [address table](https://docs.polymarket.com/resources/contracts.md) specify
PositionManager balances/operator checks and pUSD allowance to ExchangeV3.

Inspected official contract revision
`741f8bbe88c3f29a1c55d1248a3dd411f622f111` in
[polymarket-v2-external](https://github.com/Polymarket/polymarket-v2-external/tree/741f8bbe88c3f29a1c55d1248a3dd411f622f111):
`src/exchange/Exchange.sol`, `OrderStructs.sol`, and
`src/positionManager/PositionManager.sol`. The signed Order ABI and OrderFilled
topic/data ABI are unchanged. ExchangeV3 emits actual collateral/shares and a
separate collateral fee, including taker net spend after refunds. Its
`_validateOrder` rejects zero maker amount before execution, preserving the
non-executable authorization challenge. PositionManager inherits the standard
two-argument ERC1155 balance/approval reads. A source revision is interface
evidence, not a proof of deployed bytecode or live order acceptance.

## Mechanism and persistence

* Make the signing domain version explicit in `pm-sign`. The crypto layer
  accepts only 2 or 3; venue/account code validates the version/address pair.
  Owner, EOA and session signatures all use the same explicit domain. Never
  retry a failed signature with a different domain or signer mode.
* Centralize the approved exchange-to-position-ledger mapping in `pm-venue`.
  Preserve CTF public constants. No configurable arbitrary contract addresses.
* Add an explicit position ledger to balance provider binding and evidence.
  Missing fields mean legacy CTF and are omitted when serializing CTF, so old
  fixtures and commitments stay byte-identical. PositionManager uses balance
  binding version 2; CTF keeps version 1. The policy hash includes the selected
  shares contract. Evidence, binding and immutable account must all agree.
* Build authorization policy from the same ledger selection. The maker's pUSD
  allowance spender is ExchangeV3; SELL reads PositionManager approval to that
  spender. V3 never requests the CTF negative-risk adapter. Signature-mode
  versions remain 1/2 and the nested balance binding distinguishes ledgers.
  Reject binding/challenge mismatches before issuing HTTP and during replay.
* Allow ExchangeV3 receipts only at the explicitly expected exchange address;
  retain all existing transaction, order hash, wallet, instrument, side, metadata,
  canonical finalized block and two-provider checks. Reuse the verified identical
  event ABI, without computing executions from limit prices or combining fees.
* Enable the existing PositionManager metadata route only for the matching new
  identity. Retain outcome/ID selection, closure latch and clock/send cutoffs.
  New identities require authenticated account format 4/5. Legacy account
  formats and signing vectors retain their original meaning.

No new threads, locks, unsafe code or dependencies are needed. The existing
exclusive journal writer owns each command. RPC rounds remain bounded at eight
seconds with each request pinned to the agreed finalized block hash. Crypto
remains deterministic, allocation-free and I/O-free; HTTP edges retain their
existing allocations, task cleanup and timeout behavior.

## Alternatives and failure analysis

Changing just the signing domain or globally replacing CTF_TOKEN would allow
cross-ledger evidence reuse. Inferring the ledger from an arbitrary token value
is also invalid; both ledgers use uint256 identifiers. Instead the explicit
identity, policy commitment and evidence carry the choice independently and
must match. A stale config, swapped witness, wrong operator/contract, mismatched
domain or unsupported order kind must fail closed without fallback. Existing
disagreement, stale balance and unconfirmed execution holds remain unchanged.

## Validation plan

Generate independent offline V3 order and zero-amount challenge vectors using
the unmodified pinned official Python SDK, including EOA/owner/session,
BUY/SELL, large integers and domain-confusion negatives. Keep network sockets
disabled during generation. Assert exact digests/signatures and old fixture
compatibility. Test balance/authorization request targets and cross-ledger
rejection. Exercise V3 receipt decoding with separate fees and wrong exchange
rejection. An independent loopback HTTP flow must check the actual outbound
wire, authorization calldata, finalized balances, settlement and keyless replay.
Run the repository checks, relevant release tests and default-release smoke.
Document what remains unqualified: live acceptance/deployed wallet permissions,
cache refresh, continuous feeds, lifecycle services, Linux and soak testing.

## Implemented result

The explicit V3 path, position-ledger evidence bindings and admission limits
above are implemented. CTF golden data was not regenerated. The final CI script
passed 360 workspace tests (two existing opt-in tests ignored) and 63 process
tests. The all-feature release selection passed 316 tests (one existing opt-in
test ignored). All-feature Clippy, core/layer/production checks and the dependency
audit passed; no dependencies were added. The current workspace normal-edge
graph remains 16 direct dependencies and 99 total packages including workspace
members, and is not a complete release graph for the still-missing services.

All 27 SDK vectors reproduced byte-for-byte. Three independent V3 default-release
flows and eight previous CTF/clock/market flows passed. The V3 round trip ended
with 10.46 pUSD, zero shares and 0.04 pUSD of explicit fees from a 10 pUSD opening
balance. It verified keyless recovery, idempotent receipts, finalized balance and
authorization refresh, closed metadata holds and offline replay. See
[evidence and executable hashes](evidence/v3/README.md). These results do not
remove any of the live qualification and missing-service limits listed above.
