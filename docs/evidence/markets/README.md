# Market metadata and send cutoffs

This slice connects a public market read to order policy and actual dispatch.
It is not a continuous market-data service, trading strategy, settlement-fence
study or production acceptance test. New production POSTs remain hard-held.

This records the original metadata slice. The subsequent
[ExchangeV3 slice](../v3/README.md) enables the PositionManager route for explicit
domain-3 accounts within its documented order-kind limits. The public captures
and historical results below retain their original meaning.

## Public evidence and version routing

On 2026-11-28 the public Gamma list API supplied the exact archived JSON bodies
in `recent-closed-market.json`, `closed-market.json` and `open-markets.json`.
`market-provenance.json` records URLs, byte lengths, hashes and selected fields.
Research acquisition used Python's verified HTTPS and the machine's configured
network/proxy path; it does not establish that the Rust direct reader can reach
the production endpoint. No credentials or order requests were involved.

The [market schema](https://docs.polymarket.com/api-reference/markets/get-market-by-id.md)
and [list endpoint](https://docs.polymarket.com/api-reference/markets/list-markets.md)
support the public fields and `closed=any` research query. The samples preserve
encoded string arrays, real position arrays, fractional closedTime and null
closedTime. The BTC five-minute example is v1/CTF; the XRP examples are v2 and
are not qualified BTC/ETH markets. `fixtures/market_ctf_5m.json` and
`market_position_5m.json` are reserialized first objects extracted from list
responses, **not verbatim HTTP response bodies**. The generator verifies the
archived hashes before extracting them.

The official [API migration guide](https://docs.polymarket.com/migrate/polymarket-v2/api-integrations.md)
selects `clobTokenIds` for Gamma v1 and `positionIds` for v2, including when both
fields exist. The [contract migration guide](https://docs.polymarket.com/migrate/polymarket-v2/contract-integrations.md)
requires ExchangeV3/domain version 3 and PositionManager for the new positions.
Existing CTFExchangeV2/domain version 2 accounts cannot silently reuse their
signing, balances or allowances. This implementation parses both versions and
holds the unsupported route. ExchangeV3 remains required future work.

## Local validation

```sh
python3 scripts/generate_market_fixture.py
scripts/ci.sh
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test -p pm-engine -p pm-venue -p pm-feeds -p pm-oms -p pm-clock -p pm-sign -p pm-journal --release --all-features --locked
# Restore the production configuration after tests with fault injection:
cargo build -p pm-engine -p pm-mock-exchange --release --locked
python3 scripts/smoke_market.py
```

The offline Python generator supplies 13 explicit metadata decisions with
independently calculated mappings, input hashes, raw bodies and historical clock
prerequisites. Every committed prefix replays identically without network or a
runtime lease. Tests cover selected fields, mixed/reversed arrays, exact decimal
and date parsing, new-version routes, closure latching, immutable context,
input/clock substitutions and missing/corrupt raw objects.

The independent HTTP reader tests exercise exact unauthenticated paths, origin
restrictions, redirects, malformed bodies, bounds and deadlines. OMS and venue
checks independently reject late sends. A fresh clock can still cross a market
deadline after enqueue; zero bytes then reach the peer. The TLS test also buffers
ciphertext first and confirms the constrained raw stream rejects its later flush.

Process tests qualify with both credential files removed, use a 0.001 tick that
differs from the initialization placeholder, reject local policy before key
loading, invalidate earlier successful metadata, and recover every acquisition
crash prefix. Cancellation remains usable after closure. The Rust mock verifies
order transport/recovery, but does not model real FAK matching semantics.

`scripts/smoke_market.py` uses an independent Python-only peer and existing public
official-SDK session vectors. It checks every signed order field and wrapper byte,
Python HMAC and corrected timestamps. Its FAK reply is ambiguous until lookup
confirms zero-fill cancellation; it does not simulate a resting FAK. No live
orders, real keys or wallet transactions are used. Unknown orders retain the
existing recover-before-cancel rule: this peer confirms a terminal zero-fill FAK
on lookup, after which cancel is a no-op. The process tests separately exercise
an actual DELETE for an acknowledged order after market closure. This distinction
was caught by the release smoke; the state machine was not relaxed to pass it.

The dependency audit rejected Chrono as unmaintained
([RUSTSEC-2026-0543](https://rustsec.org/advisories/RUSTSEC-2026-0543)). It was
replaced with pinned time 0.3.55, no default features and only RFC3339 parsing.
The existing date/precision, replay and process tests pass with that replacement;
no advisory exception is used. The measured graph is 16 direct / 99 total normal
packages (86 external); the three planned control/kill/recorder roots are absent.
These counts are not Linux execution evidence.

## Measured result (2026-11-28)

On Darwin 27.2.0 arm64, Rust 1.93.0, Python 3.14.8:

- `scripts/ci.sh`: passed, including 352 workspace tests (0 failures, 2 existing
  opt-in tests ignored) and all 63 process tests.
- The release selection above, with all workspace features: 308 passed,
  0 failed, 1 existing opt-in test ignored.
- All-feature Clippy and formatting passed. Core purity, layer rules/self-tests,
  debug/release production checks, dependency audit and graph limits passed.
  Layer probes rejected 340 forbidden cases and accepted 26 controls.
- The default release binary was rebuilt last. All seven previous Python smoke
  profiles and the new market profile passed; their outputs are retained in
  `regression_smokes.json`. `release_smoke.json` records the new flow alone.
- The market profile performed 7 public time reads and 5 metadata reads,
  one local FAK POST, one terminal lookup, zero DELETEs and zero live orders.
  It verified two content-addressed raw objects and identical offline replay
  after removing source/account/credential configuration and stopping its peer.

Default release executable SHA-256:
`b33b8e2b8a0c58153308e82e24ed0c1b7bbe2871a27d7255cc74c20dd679ff73`.
Size is 6,984,600 bytes with the existing release profile (`debug=1`, no stripping);
this is not a latency or throughput measurement. The independent market golden
fixture reproduces byte for byte, SHA-256
`a3f2491a33a728c0b263d0c0280917da3cc93f1657afe35b48c6c517713129ab`.
`validation.json` records commands, log hashes, test counts and build provenance.

The ignored tests remain `random_differential_full` and `kill_full_matrix`;
the release selection includes only the latter. Linux CI, long soak runs,
live endpoint compatibility and operator wallet/accepted-order qualification
were not established. No new direct-network probe was retried after the earlier
clock connectivity failure. ExchangeV3/PositionManager, continuous feeds and
strategy/control/kill orchestration remain required work. FAK/FOK matching,
partial fills and actual venue quantity semantics still require live protocol
qualification; these tests establish input/dispatch policy, not matching behavior.
