# Real public results and replay-compatible settlement

The public result for `btc-updown-5m-1795879800` omits `market_type`. The old
parser required it and kept the paper position unresolved. The official
[response schema](https://docs.polymarket.com/api-reference/markets/get-resolution-state)
makes it optional/nullable. Policy 2 uses validated standard CTF Up/Down metadata
for this missing fact; all other condition, payout, provenance, time and conflict
checks remain. [Design and migration contract](../../PAIRED_RESOLUTION_COMPAT.md).

Both public endpoints were read using the Rust `LifecycleClient` used by the
service. Direct requests timed out from this host, also reproduced by direct curl.
An explicit credential-free numeric-loopback CONNECT proxy succeeded with verified
TLS to the fixed public origins. The service now accepts that route through
`cycle.lifecycle_proxy`. It ignores environment proxy variables. A local peer
cannot substitute plaintext results, request credentials, redirect or stall beyond
the connection/call bounds. No order or chain transaction was sent.

## Evidence boundary

- [Public capture](capture.json): exact raw HTTP bodies, statuses, local receipt
  times, normalized metadata, parser result and transport. No cookies or headers
  are retained. The result is `[0,1000000]` at 2026-11-28T15:35:30Z, block 98116434;
  the market ended at 15:35:00Z. Its body SHA-256 is
  `818400f54bd7d49f4e76b854476856120580adceaaa0dc7a8d29f3ddbf23afb4`.
- [Debug accounting](accounting-debug.json) and [release accounting](accounting-release.json):
  the original open-market discovery is used unchanged at its original captured
  receipt, 15:33:48.336Z. The new public result uses its actual receipt. Reference
  history, books, trades and account parameters are **synthetic**, with an optimistic
  matcher. The newer Gamma response describes the now-closed market and is checked
  against the original identity; it is not rewritten to admit a closed market.
- [Builds and checks](validation.json) records source/binary identities, gate
  outcomes, the unchanged six old paired scenarios and local stream/crash results.
  Counts across profiles are repeated test passes, not unique tests.

Two independent accounts each start with 10 collateral units, then buy ten shares
at 0.4 with zero simulated maker fee:

| Position | Cost | Credited payout | Final cash | Realized PnL |
| --- | ---: | ---: | ---: | ---: |
| Down (winning) | 4 | 10 | 16 | 6 |
| Up (losing) | 4 | 0 | 6 | -4 |

The prior `98d5582` binary creates a policy 1 journal containing a rejected real
result. The new binary recovers and resimulates that prefix identically. A durable
policy upgrade does not reprocess the rejected result. Only a later observation
settles it. Six malformed/conflicting-shape observations before acceptance leave
funds locked. Repeating the accepted result does not duplicate credits. The old
binary refuses the upgraded journal. Recovery and resimulation agree after payout.
The separate archived-market test upgrades an existing policy 1 history, accepts
an unchanged result without a type, and halts on a changed historical payout.

Local streaming peers now also omit `market_type`. The service must upgrade the
seeded old account before payout, and the crash profile kills after the payout
record commits and before publication. These peers use synthetic authentication;
they do not establish a real reference-feed subscription.

## Reproduce

```sh
cargo build -p pm-engine --features paired-paper --locked
cargo run -p pm-feeds --example lifecycle_probe --locked -- btc-updown-5m-1795879800 http://127.0.0.1:7890 > /tmp/capture.json
python3 scripts/smoke_public_resolution.py --binary target/debug/pm-engine --capture /tmp/capture.json
bash scripts/ci_paired_stream.sh
scripts/ci.sh
```

Omit the proxy argument when direct routing works. The public probe needs no account
or credentials. To reproduce the cross-binary upgrade, add `--legacy-binary` pointing
to a `98d5582` binary built with `paired-paper`. Without `--capture`, the accounting
script is completely offline and uses the checked result fixture with a deterministic
recorded-input clock. It is included in paired debug/release CI.

This qualifies one public schema/transport path and simulated accounting, not live
trading. The indexer is not a chain-finality proof. No Linux run, real Chainlink
entitlement, sustained live feeds, fill calibration or strategy profitability is
established. The existing optional full random-differential and exhaustive kill
matrix remain outside this run. The prior optional wall-clock rollover and largest
archive stress were not repeated because this change does not alter their machinery.
