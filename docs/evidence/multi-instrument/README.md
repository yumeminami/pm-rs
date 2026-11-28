# Authenticated multi-instrument account validation

Base `0bcef5c`. The [manifest](validation.json) binds the source patch, binary
hashes, test logs and process reports. Format 6 uses one cash/receipt/order owner
with bounded, instrument-specific qualification. No real credentials or orders
are used; production placement remains held.

The final workspace CI passed with 556 test-pass occurrences and two configured
stress-test skips. The all-feature engine library passed 137 tests, the focused
OMS/risk/ledger run passed 84, and the release supplement passed 127. These sets
overlap and are not a unique-test total. Clippy passed with warnings denied.

Ten focused tests cover initialization bounds, shared cash and allowance,
SELL inventory isolation, cross-instrument receipt-block cuts and debts, missing
provenance, wrong-target evidence, independent authorization generations,
credential-free reconstruction and fair maintenance selection. Cross-instrument
cash constraints, allowance revocation and operator approval remain effective
through another token's stale read, Begin, failed challenge and recovery. Erasing
the retained shared restriction from a decision fails replay comparison.

The new process fixture compares actual signed requests against
[42 independent SDK vectors](../signing/portfolio_vectors.json), generated with
sockets disabled by the same pinned SDK used for the existing V3 oracle.
It places both BUY legs before settlement, refuses a third order using their
shared remaining allowance, and refuses a SELL on an instrument that has not
received inventory. Both instruments settle BUY and SELL receipts and reconcile
against independent cash/inventory amounts. The final account has 10,940,000
cash micros and zero inventory in both instruments; total cash fees are 60,000.
Market bodies are independently bound for both outcomes and replayed from one
content-addressed object. The older reader must refuse format 6 without changing
the journal. Credentials are removed before the final offline reconstruction.

[Debug EOA](portfolio-debug.json) adds a response-commit SIGKILL and verifies no
resend, plus continuous maintenance across both instruments.
[Release EOA](portfolio-release-eoa.json) also exercises maintenance;
[release owner](portfolio-release-owner.json) and
[release session](portfolio-release-session.json) verify both wallet-signing roles.

The existing [debug](compatibility-debug.json) and [release](compatibility-release.json)
compatibility fixtures run both old/new writer directions for formats 1–5,
compare both readers at every prefix and check refused SELL attempts. Additional
signed [FAK](authenticated-debug-budget.json), [EOA](authenticated-release-eoa.json),
[FOK](authenticated-release-session.json) and [crash](authenticated-crash.json)
fixtures retain the prior schema and credential-free recovery checks.
[Paired](paired-release.json) and [manual paper](manual-paper-release.json)
results compare to the previous complete scenario outputs; debug variants add
crash boundaries. The [stream service](stream-release.json) verifies parameters,
reconnection and restart using a separately built offline binary.

The manifest contains all build and process commands. To regenerate the oracle,
use the separate pinned Python environment described in the
[signing evidence](../signing/README.md):

```sh
python docs/evidence/signing/generate_portfolio_vectors.py /tmp/portfolio-vectors.json
cmp /tmp/portfolio-vectors.json docs/evidence/signing/portfolio_vectors.json
```

Common automatic strategy dispatch, live instrument rollover, complete
revival/quarantine, real fill calibration, sustained funded/entitled-feed
operation, Linux and the remaining planned release artifacts are still open.
See [design and command contract](../../MULTI_INSTRUMENT_ACCOUNT.md).
