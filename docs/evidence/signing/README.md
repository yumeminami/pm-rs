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
