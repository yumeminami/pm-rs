# Offline account signing evidence

All keys and credentials here are public synthetic fixtures. They must never
hold funds. These files establish byte agreement, not wallet authorization,
live acceptance, market compatibility or trading performance.

`generate_identity_vectors.py` uses py-clob-client-v2 **1.0.2**. It observes the
actual nested digest passed to eth-account by that client's signing method and
records the full wrapper. The eight cases cover BUY/SELL, normal/neg-risk V2,
nonzero builder/metadata and ordinary/wide uint256 values. The existing M0
fixture also contains seven EOA signatures and one POLY_1271 signature.

`sdk-oracle` calls the unmodified registry version of
**polymarket_client_sdk_v2 0.9.1** through its public `Client::sign` API.
Explicit public credentials and a prefilled neg-risk cache avoid network
requests; its origin is `http://127.0.0.1:1`. The SDK independently computes and
signs the V2 orders. All **16** order hashes and complete signatures agree with
the Python vectors. `sdk_vectors.json` records those outputs. No private helper
was extracted, patched or reimplemented in the comparison tool.

The same unmodified SDK now serializes the signed POST envelopes. The 12 cases
whose salt fits u64 retain the complete JSON; the four wide-salt signing-only
vectors explicitly fail SDK serialization and use `envelope: null`. Engine wire
tests compare all fields of the four ordinary deposit-wallet envelopes with
these outputs, including JSON value types. This caught the mock-only string
`salt`: format 4 now uses the SDK's numeric salt, while legacy replay keeps its
original bytes. Signature/hash agreement alone did not detect this wire mismatch.

The SDK tool has a separate workspace and lockfile. Its dependencies are not in
the engine's release graph. Reproduce with Rust 1.93.0 and Python 3.14:

```sh
python3 -m venv /tmp/pm-signing-python
/tmp/pm-signing-python/bin/pip install py-clob-client-v2==1.0.2 eth-account==0.14.0 eth-abi==6.0.0 eth-utils==6.0.0
/tmp/pm-signing-python/bin/python docs/evidence/signing/generate_identity_vectors.py /tmp/identity_vectors.json
cmp /tmp/identity_vectors.json docs/evidence/signing/identity_vectors.json
CARGO_TARGET_DIR=/tmp/pm-signing-sdk-target cargo run --locked --manifest-path docs/evidence/signing/sdk-oracle/Cargo.toml > /tmp/sdk_vectors.json
cmp /tmp/sdk_vectors.json docs/evidence/signing/sdk_vectors.json
cargo test -p pm-engine --test vectors --locked
```

The normal workspace test checks the stored oracle results without pulling the
SDK graph. Re-running the independent SDK is an explicit evidence check. Source
references: [Python V2 order builder](https://github.com/Polymarket/py-clob-client-v2/blob/main/py_clob_client_v2/order_utils/exchange_order_builder_v2.py),
[Rust SDK 0.9.1](https://crates.io/crates/polymarket_client_sdk_v2/0.9.1), and
[exchange signature checks](https://github.com/Polymarket/ctf-exchange-v2/blob/main/src/exchange/mixins/Signatures.sol).

`release_smoke.json` records the independent stdlib-only account flow on Darwin
arm64. Reproduce after a default-feature release build with
`python3 scripts/smoke_configured_account.py`. It verifies the EOA authentication
address, maker wallet filtering, actual receipt accounting and keyless recovery.

`authenticated_release_smoke.json` records the format-4 run. Reproduce with
`python3 scripts/smoke_configured_account.py --authenticated` after the same
default release build. Python independently verifies the exact POST/DELETE bodies
and GET paths, forwards to the independent mock, and verifies redaction and
receipt accounting. It never connects to production or creates API credentials.
The L2 contract follows the [official API authentication documentation](https://docs.polymarket.com/getting-started/api).

`authorization_vectors.json` adds twelve fixed zero-maker/zero-taker challenges
from the same pinned Python client: EOA and owner-style deposit signatures,
both CTF exchanges, two ordinary block/generation pairs and uint256/u64 bounds.
`generate_authorization_vectors.py` regenerates them offline. Venue tests compare
every digest and signature byte. These challenges cannot pass the scoped CTF
exchange's zero-maker-amount check; they are not accepted-order evidence.

The authorization release smoke uses these Python-produced signatures to check
the entire ERC-1271 calldata received by independent HTTP peers, together with
both negative-risk spender approvals. Its recorded result is in
`../authorizations/release_smoke.json`. Reproduce with the default release build:

```sh
python3 scripts/smoke_configured_account.py --authenticated --balances --authorizations
```

`session_vectors.json` contains fifteen session signatures produced by the
unmodified **polymarket-client 0.20.1**: eight ordinary/wide orders, six zero-amount
challenges and the default-release smoke order. The public session key is `03`
repeated 32 times, distinct from the owner fixtures. The generator first verifies
that this SDK reproduces the old owner's inner signatures, then signs with the
session key and calls its canonical wrapper. Network sockets are disabled during
generation. Tests compare all bytes and reject single-byte mutations throughout
the 480-byte envelope, noncanonical lengths, wrong EOAs and signer-mode downgrades.

Use a separate Python environment because the current client and older V2 client
require different eth-account/eth-abi versions:

```sh
python3 -m venv /tmp/pm-session-python
/tmp/pm-session-python/bin/pip install polymarket-client==0.20.1 eth-account==0.13.7 eth-abi==5.2.0 eth-utils==5.3.1
/tmp/pm-session-python/bin/python docs/evidence/signing/generate_session_vectors.py /tmp/session_vectors.json
cmp /tmp/session_vectors.json docs/evidence/signing/session_vectors.json
/tmp/pm-session-python/bin/python scripts/generate_session_fixture.py
python3 scripts/smoke_configured_account.py --authenticated --balances --authorizations --session-key
```

The SDK wallet file is SHA-256
`a18ee84f3614970e654325b9f5394b21df1188ecb7849c00f00d946501436f26`, identical
to [the pinned official implementation](https://github.com/Polymarket/py-sdk/blob/aca3b8fc7bc9a486d8dbc9ca9faaafacca4ed5ef/src/polymarket/_internal/wallet.py).
The downloaded wheel hash is
`45109077df2b22aafb63879c4dbd292149de63bcadbefbc9686fd7cb71227997`.
The fixture records versions and both wallet/typed-data source hashes.
`session_release_smoke.json` records format-5 results: Python checks the actual
outbound order against this independent SDK fixture and both zero-challenge
calldata values, including inner signatures. It then tests keyless recovery,
cancellation, receipt accounting, balance/allowance refresh and offline replay.
It establishes no live wallet grant, current session scope/expiry, or mainnet
accepted-order hash. See the [official session contract](https://docs.polymarket.com/trading/session-keys.md).

`v3_vectors.json` extends the same pinned SDK oracle to domain version 3 and
ExchangeV3: 27 EOA/owner/session order and zero-amount challenge vectors with full
POST envelopes. `generate_v3_vectors.py` reproduces it with sockets disabled.
The position-ledger integration, unsupported collateral-target BUY boundary and
independent three-mode release flows are documented in [V3 evidence](../v3/README.md).
