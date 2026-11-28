# Collateral-budget verification

The implementation contract is [BUY_BUDGET.md](../../BUY_BUDGET.md). This evidence
concerns offline and loopback behavior. It does not qualify production order
acceptance, actual GET response formatting, fee schedules, wallet/session scope,
or continuous service operation. No live orders or approval transactions are sent.

## Independent oracle

`polymarket-client==0.20.1` performs protected market-order preparation, signing
and POST serialization without modifying SDK arithmetic or cryptography. Only
external market metadata is supplied by a fixture; socket creation is disabled.
The generator records SHA-256 for SDK market, rounding, typed-data and wallet
modules. Six signed requests cover EOA, deposit-wallet owner and session-key
signing, each with FAK and FOK. Twenty-four rounding cases cover the four engine
ticks and budgets from 0.01 to 1,000,000,000.34; 18 are accepted and six fail the
next-ask protection test. Inputs with sub-cent cash are deliberately rejected by
the engine rather than silently truncated as by the SDK.

```sh
python docs/evidence/signing/generate_budget_vectors.py /tmp/budget-vectors.json
cmp docs/evidence/signing/budget_vectors.json /tmp/budget-vectors.json
```

This requires the pinned SDK and its signing dependencies, as used by the V3
oracle. Reproduced artifact SHA-256:
`2ec7f1b4badc58ad70a675485401f5accd9b3927d9728f7635899273cdc4bea2`.

## Money and recovery

The independent Python HTTP peer checks actual HMAC/SDK POST bytes, selected
PositionManager and ExchangeV3 RPC calldata, and finalized two-provider receipts.
A 2.20 pUSD budget at 0.43 signs a 5.1162-share minimum. The BUY actually obtains
5.5 shares at 0.40, spending the full 2.20 pUSD plus 0.03 pUSD fees. The subsequent five-share GTD SELL
receives 2.50 pUSD less 0.01 pUSD fees. Expected closing state from 10 pUSD:
10.26 pUSD, 0.5 shares and 0.04 pUSD recorded fees. Delayed acceptance stays
unknown until keyless GET recovery. Duplicate receipts must be idempotent.

```sh
cargo build --release -p pm-engine --locked
python3 scripts/smoke_v3.py --mode session --buy-kind FAK
python3 scripts/smoke_v3.py --mode session --buy-kind FOK
```

Default-release coverage includes both budget kinds under all three signer
modes, plus all three existing GTD profiles. Fault-injection coverage uses a
separate binary, kills the actual BUY process after response commit, removes
its key, and completes GET/receipt recovery without resubmitting the order:

```sh
cargo build -p pm-engine --features fault-injection --locked
python3 scripts/smoke_v3.py --binary target/debug/pm-engine --mode session \
  --buy-kind FAK --crash-at after-response-commit
```

Rust tests additionally cover cancellation without fills, partial cancellation,
missing execution/discovery holds, a LIVE observation at the signed minimum,
overspend, fee and price breaches, reversal, unknown input schema, CTF rejection,
tick/minimum checks, journal reservation mismatches, venue budget-proof removal,
and altered/missing gross-cash counters. Durable-prefix tests finish interrupted
response/execution folds and compare keyless offline replay summaries.

Budget inputs retain the account format but introduce explicit budget schema 1;
legacy inputs and execution decisions omit every new field. Existing CTF and
V3 GTD fixture bytes are not regenerated or reinterpreted.

## Results, 2026-11-28

On macOS 27.2 arm64 with Rust 1.93.0, final `scripts/ci.sh` passed:
369 workspace tests and 63 process tests, with no failures. The affected-crate
release selection passed 198 tests. All-feature Clippy, core purity, production
build checks, dependency audit, 340 rejected layer probes/26 controls, and
43 rejected layer self-tests/3 controls passed. No dependencies were added.

All nine default-release HTTP flows and both actual SIGKILL flows passed. Each
recorded exactly two POSTs, two GETs and no DELETE, including crash recovery.
Both budget kinds finished at 10.26 pUSD and 0.5 shares under all signer modes;
the three legacy GTD profiles retained 10.46 pUSD and zero shares. Keys and
credentials were removed before final offline replay, with secret canaries
absent from the durable files.

Machine-readable results: [validation.json](validation.json),
[release_smokes.json](release_smokes.json), [crash_smokes.json](crash_smokes.json).
The default release binary SHA-256 is
`b72724bacb0e3ab3a01f49c3f10a17cec51c840c35768234fe2c28f5f220af18`.
Optional `random_differential_full` and `kill_full_matrix` were not run. There
was no Linux execution or extended soak, and no live acceptance or actual
budget-order GET response capture. The earlier direct-network failure remains
unresolved. Continuous feeds, service orchestration and operational controls
remain incomplete; these local results do not establish industrial readiness.
