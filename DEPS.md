# Release dependencies

## Minimal execution loop

pm-loop adds one core workspace package. Its only dependencies are pm-types and
pm-ledger. It adds no third-party package, worker or lock.

The planned program-layer crate pm-loop-run depends on pm-loop, pm-journal,
pm-venue, pm-feeds and pm-clock. The PR that creates it justifies its threads
here: one journal writer thread, feed reader threads and one sender.
This decision adds no third-party package. pm-loop must never depend on
pm-loop-run. Check with `cargo tree -p pm-loop`.

## Independent recorder

`pm-recorder` adds one program-layer workspace package and no third-party package.
Offline validation/export use existing feed schema validators, codec and fact
archive I/O. The opt-in `capture` feature enables the same existing WebSocket and
reference transports. Endpoint/binding validation is now shared with offline
readers; no protocol or crypto implementation is duplicated. `pm-recorder` is now
a release root; `pm-kill` remains missing. Historical graph counts below describe
their original milestones. The WebSocket-enabled release-budget issue remains
open, with no ceiling or counting scope changed by this addition. See the
[design](docs/RECORDER_DESIGN.md) and [operational boundary](docs/RECORDER_RUNBOOK.md).

Measured on this milestone: default x86_64 Linux normal-edge workspace graph is
98 packages, including 83 external, with 16 direct external dependencies. Enabling
`pm-recorder/capture` gives 113 packages, including 98 external. These are graph
measurements on macOS, not Linux execution results; the original 16/100 ceilings
and whole-workspace counting scope are unchanged.

## Recovery encoding reuse

The recovery-only order-encoding caches use serde_json 1.0.145's `RawValue`.
`pm-engine` now explicitly declares `raw_value`, already enabled in the same
normal graph by mandatory `pm-feeds`. No package, crypto implementation, worker
or lock is added. Both caches own bounded public encodings on the recovery
stack and compare complete values before reuse; account state and snapshots do
not contain caches. See [contracts and bounds](docs/RECOVERY_ENCODING_CACHE.md).

## Recovery SHA-256 backend

The codec now pins `sha2 =0.11.2`, without defaults or extra features, for the
measured ARM64 recovery bottleneck. This MIT/Apache-2.0, no_std dependency is
already in the normal graph through k256 0.14.0, so the substitution adds no
package. Its default backend performs runtime CPU detection and falls back to
software. No assembly build dependency or forced target feature is added.
The signer also reuses the already locked `hmac =0.13.0` and SHA-256 0.11.2
with defaults disabled. Keeping HMAC 0.12 and a second direct SHA-256 version
failed the existing 16-direct-package budget; that rule and its limit are
unchanged. HMAC 0.13 is MIT/Apache-2.0, no_std, and requires Rust 1.85. Its
separate `KeyInit` import is the only wrapper API change. Historical milestone
counts below describe their original graphs. See the
[contract and validation design](docs/RECOVERY_SHA256.md).

The resulting default workspace graph measured by `scripts/dep_count.sh` has
16 direct third-party package versions and 97 normal-edge packages for the
x86_64 Linux target, including 83 third-party packages. Both original ceilings
pass and aws-lc-rs is absent. This is graph inspection on macOS, not Linux
execution or a complete release-root qualification; pm-kill and pm-recorder
remain absent. The lockfile removes the old SHA-256 and HMAC package entries.

## Authenticated portfolios

Format-6 engine accounts add bounded instrument qualification and scoped control
commands using existing crates. One read worker and one account writer serve all
instruments; no additional task, thread or external runtime package is introduced.
The independent portfolio signing oracle uses the same pinned Python SDK as the
existing V3 fixtures and is not part of release dependencies. See
[account and qualification design](docs/MULTI_INSTRUMENT_ACCOUNT.md).

## Shared execution account

The existing engine paths now use one account container for the private ledger
and managed orders. Adapter metadata uses three concrete generic instantiations;
there is no new external dependency, feature, task or thread. Financial commits
revalidate a fixed-size projection before updating either owner. Reservation sums
use checked wide arithmetic, and existing resident/history limits remain in force.
See [ownership and compatibility design](docs/SHARED_EXECUTION_ACCOUNT.md).

## Shared order lifecycle

`pm-oms` now depends on the existing pure `pm-risk` and `pm-ledger` crates so one
order can own lifecycle state and consume canonical financial transitions.
These are two workspace edges in the lockfile, with no new third-party package
or feature. The owner performs fixed-size copies and checked transitions without
allocation, I/O, clock reads or threads. Keeping risk publicly mutable beside a
separate order state was rejected because adapters could close funds without
the corresponding OMS transition. See [design](docs/SHARED_ORDER_LIFECYCLE.md).

## Shared order risk

`pm-risk` now consumes `pm-ledger`'s canonical execution transition as a normal
core dependency; it was already a development dependency. This binds risk
progress to the same order, instrument and execution terms as the money owner,
instead of retaining three sets of mutable financial counters in the engine.
Both crates remain `no_std`, without I/O or serialization. This adds no external
package and does not change Cargo.lock. The per-order risk state is fixed size;
existing account/order capacities still bound its residency. See the
[ownership and compatibility design](docs/SHARED_ORDER_RISK.md).

## Experimental continuous public book

`pm-engine/paper` depends on `market-stream` and adds no packages. Its pure matching
module remains under pm-oms; default dependency limits are unchanged. The pending
market-stream exception also applies to the paper build.
The measured macOS arm64 paper release executable is 8,783,096 bytes with
`debug=1` symbols; [paper validation](docs/evidence/paper/validation.json) records
the build hash, graph and restored default executable. No capacity/latency claim
is inferred from executable size.

`pm-engine/market-stream` enables two exact optional edge dependencies:
`tokio-tungstenite =0.30.0` (MIT, default features disabled, `handshake` only) and
`futures-util =0.3.34` (MIT OR Apache-2.0, defaults disabled, `sink` and `std`).
They supply maintained WebSocket framing/upgrade and the sink/stream extension
traits used to drive it. They are std edge dependencies; the bounded integer
book adds only `alloc` to the existing no_std pm-types core.

The reader reuses the existing Tokio runtime, ring-backed tokio-rustls and
webpki-roots configuration. It does not enable tungstenite's default connection
or TLS feature stacks. An explicit numeric-loopback HTTP proxy uses the already
present Hyper CONNECT implementation and keeps TLS end-to-end. No proxy, TLS or
HTTP crate is added by that routing option. aws-lc-rs remains absent.

Measured normal-edge workspace graphs for x86_64 Linux are:

| Build | Direct external | External packages | Including workspace |
| --- | ---: | ---: | ---: |
| Default | 16 | 86 | 100 |
| Explicit market-stream feature | 18 | 101 | 115 |

This is a workspace superset; pm-kill and pm-recorder are still missing release
roots. The optional build exceeds the plan's 16 / 100 budget and is experimental,
pending the exception procedure in [plan section 3.2](docs/RUST_REBUILD_PLAN.md#32-依赖表完整).
No default feature or dependency limit is raised. Testing/auditing this feature
does not approve it as a default production build.

Rejected alternatives are handwritten WebSocket parsing (another framing,
fragmentation and control-message implementation to audit), a broad SDK/client
stack (unnecessary surface and cost), and replacing working cryptographic or
calendar primitives simply to make the package count look smaller. Keeping a
separately compiled prototype makes the implementation, dependency cost and
public-network evidence reviewable before a promotion decision.

The macOS arm64 release engine is 7,522,280 bytes by default and 8,353,816 bytes
with the feature: +831,536 bytes (11.05%), with the repository's existing
`debug=1` release symbols. [Validation and binary hashes](docs/evidence/market-stream/validation.json)
record the corresponding default build, platform, exact graphs and checks.
This is executable file size, not resident memory or a Linux size measurement.

## Executable engine integration

The first engine follows the planned direct hyper HTTP/1.1 connection API,
Tokio current-thread runtime and serde edge parsing. There is no pool, redirect
handler or retry layer. Hyper is pinned at 1.7.0, hyper-util at 0.1.17 (Tokio
adapter only), http-body-util at 0.1.3, and Tokio at 1.54.1 (rt/net/time only).
That first milestone had no TLS and rejected every non-loopback numeric address.
The receipt reader now enables the TLS configuration described below; order
submission remains numeric-loopback-only.
JSON uses serde 1.0.228 and serde_json 1.0.145. These are MIT/Apache-2.0 crates.
hex 0.4.3 (MIT/Apache-2.0) handles edge encoding, avoiding another handwritten
hex codec. Core crates gain no new dependencies.

pm-sign uses k256 0.14.0 (ecdsa, no defaults), sha3 0.10.8, hmac 0.12.1 and the
existing sha2 0.10.9, all without default features. It is no_std and has no I/O.
RustCrypto owns curve operations, RFC6979 and low-S signing; Python fixtures
check the original eight V2 digests and complete signatures, plus eight expanded
POLY_1271 vectors covering both exchanges, sides, nonzero metadata and uint256
boundaries. Both order and nested digests and every wrapper byte are covered. base64
0.22.1 was initially dev-only for the HMAC oracle. Authenticated trade discovery
uses the same pinned base64 crate at the venue edge for API secrets and HMAC
headers, reusing pm-sign's primitive rather than writing another encoder.

The integration audit rejected the initial k256 0.13.4 and Tokio 1.48.0 pins.
[RUSTSEC-2026-0387](https://rustsec.org/advisories/RUSTSEC-2026-0387.html)
requires crypto-bigint >=0.7.6, outside elliptic-curve 0.13's permitted range;
k256 0.14 upgrades that curve stack. Its newer digest dependencies initially
coexisted with the core's older SHA-256 pin; the measured recovery change above
now reuses that newer SHA-256 and the already locked HMAC version.
[RUSTSEC-2026-0386](https://rustsec.org/advisories/RUSTSEC-2026-0386.html)
requires a patched Tokio line. No advisory is suppressed. Signer byte vectors,
process crash tests and cargo-deny gate these upgrades.

`scripts/dep_count.sh` on this integration reports 11 direct third-party
dependencies, 81 packages in the workspace normal-edge graph including 71
third-party packages; aws-lc-rs is absent. The full release-root measurement
remains incomplete because pm-ctl, pm-kill and pm-recorder do not exist yet.
This graph is a superset for the currently implemented binaries, not evidence
that the complete trading system fits a budget it has not yet exercised.

The execution-accounting component adds pm-venue, reusing the existing serde,
serde_json and hex pins for bounded trade-page parsing. It adds no third-party
package. The new settlement ledger uses alloc's BTreeMap with an explicit row
capacity and remains no_std. Format-2 engine integration now consumes normalized
executions, verified CTF V2 receipts and bounded authenticated CLOB discovery.
The discovery reader reuses pm-sign and promotes the existing base64 0.22.1 pin
to a normal venue dependency. At that milestone the workspace graph had 14 direct
third-party dependencies, 91 total normal-edge packages (81 third-party), with
aws-lc-rs absent. Live account/order integration remains pending.

Configured signing promotes the already locked zeroize 1.9.2 (MIT/Apache-2.0)
to a direct pm-engine dependency. Its Zeroizing wrapper clears file input and
decoded key buffers; k256's ecdsa 0.17.0 SigningKey Drop clears its scalar.
The pure signing layer gains no dependency. This replaces an optimizable manual
fill(0), without claiming locked memory, elimination of compiler copies or crash
dump protection. API credentials remain separate from the signing-key loader.
No package is added to the locked normal-edge graph by this promotion. The
current measured graph has 15 direct third-party dependencies and 91 total
normal-edge packages (81 third-party); aws-lc-rs remains absent.

The independent signing comparison now runs the unmodified official SDK 0.9.1
against 16 public vectors. Its separate evidence-tool lockfile contains 464
package entries, including optional/platform entries, rather than the earlier
planning estimate of about 243 crates. This is an offline test tool under
docs/evidence/signing/sdk-oracle, with its own workspace; neither the SDK nor
alloy enters the root workspace graph or release lockfile. Its dependencies are
not covered by the root release cargo-deny result and it uses public keys only.

## What R2 counts

The metadata reader adds `pm-feeds` and time =0.3.55 with default features
disabled and only `parsing` enabled, for explicit RFC3339/epoch conversion.
No now, local-offset, macros, formatting, wasm or serde feature is requested.
The [published time crate](https://docs.rs/time/0.3.55/time/) is MIT/Apache-2.0
and supports Rust 1.88, below the workspace's pinned 1.93. Normal edges add time,
time-core, deranged, num-conv and powerfmt. This replaces hand-written calendar
validation; Jiff's broader Temporal/timezone API was unnecessary for this input.
Existing HTTP/TLS crates are reused. serde_json enables raw_value for exact
numeric lexemes, with no new package. Core dependencies remain pure.

Dependency acceptance rejected the initial chrono 0.4.45 candidate because
cargo-deny found [RUSTSEC-2026-0543](https://rustsec.org/advisories/RUSTSEC-2026-0543):
all chrono versions are unmaintained. Chrono is removed from the root graph;
no advisory exception or relaxed policy is added. Tests continue to reject leap
seconds before the library can normalize them and reject excess precision.

After that replacement, the measured x86_64 Linux normal-edge workspace graph
is 16 direct third-party dependencies, 99 total packages and 86 third-party
packages. Cargo-deny passes with its existing policy and aws-lc-rs is absent.
This is close to the current 16/100 limits; future additions must be measured.
The optional time-macros package is locked but is absent from normal edges and
is not enabled. pm-ctl, pm-kill and pm-recorder remain missing release roots;
the inventory is a workspace superset, not a completed four-binary release graph.

Exchange-clock qualification adds the planned workspace crate `pm-clock`, with
no dependencies or allocator and the same pure-core lint policy. Both engine
and venue depend on it. The bounded `GET /time` reader reuses hyper/TLS/serde;
its fixed-origin, no-authentication endpoint was already listed in the plan.
The dispatch-time stream guard owns a copy of a process-local time lease and
adds no production mutex, unsafe code, retry loop or third-party package.
At the clock milestone the normal-edge graph included one additional in-repository
package: 15 direct third-party dependencies, 93 total normal-edge packages and
81 third-party packages on the x86_64 Linux graph. Cargo-deny passed and
aws-lc-rs remains absent. Missing release roots still prevent a full-system
dependency claim; this graph count is not a Linux execution result.

Receipt retrieval adds the planned TLS pair: tokio-rustls =0.26.6 with defaults
off and ring/tls12 enabled, and webpki-roots =1.0.11 (Mozilla trust anchors).
The venue reuses the engine's hyper, hyper-util and Tokio versions. Direct
connection handshakes retain explicit deadlines and avoid a retry/pool layer.
This rejects a new reqwest stack, host-dependent trust stores and hand-written
TLS. No core dependency changes. aws-lc-rs must remain absent.

The locked TLS addition measures 13 direct third-party dependencies and 90 total
normal-edge packages on x86_64 Linux (80 third-party). aws-lc-rs remains absent.
webpki-roots 1.0.11 licenses its root data under CDLA-Permissive-2.0; its section
2.1 requires the license text alongside shared data. The repository retains
that text in LICENSES/CDLA-Permissive-2.0.txt and release vendor archives must
retain the crate's LICENSE. The cargo-deny permission is scoped to this exact
package/version; no vulnerability is ignored. Other new TLS packages use the
existing MIT/Apache/ISC allowlist.

On Darwin 27.2.0 arm64 with Rust 1.93.0 and the existing release profile
(debug=1, no stripping), the default-feature pm-engine executable grew from
2,115,976 bytes at 8e49d5a to 4,452,168 bytes. The 2,336,192-byte delta includes
the complete receipt/TLS integration, not just the TLS libraries. It is a size
measurement, not a throughput or latency claim.

Plan 3.2 calls a crate a direct third-party dependency if it is outside this
repository and listed under `[dependencies]` in a release binary's Cargo.toml.
The release binaries are pm-engine, pm-ctl, pm-kill and pm-recorder.
Dev and test dependencies are excluded because they do not ship.

The release ceilings are ≤16 direct and ≤100 transitive (ours).
Headroom is for a justified need. Before exceeding either ceiling, record the
rationale, alternatives and size here. The reviewer approves and Dali re-checks.
Review release graph changes on every lockfile change to catch feature creep.

## Measurement

Run the plan 3.2 count from the workspace for the x86_64 Linux release target.

```sh
cargo tree -p pm-engine -p pm-ctl -p pm-kill -p pm-recorder -e normal --target x86_64-unknown-linux-gnu --prefix none | sed 's/ (\*)//' | sort -u | awk 'NF {n++} END {print n+0}'
```

This counts distinct nonblank normal-tree output lines, including workspace packages.
Use the manifests to check the direct ceiling. Keep the tree count as R2
evidence. Until the four binary packages exist, the command has no complete
graph to measure. A missing package is never evidence of a zero count. Until then
`scripts/dep_count.sh` (P4) measures the whole workspace normal-edge graph,
a superset of the release graph. It applies the 100-package ceiling to the
full tree count and reports the third-party subset separately. With the E1 mock the x86_64 Linux workspace tree contains
4 workspace packages and 10 third-party packages, totaling 14/100. On aarch64 Linux,
cpufeatures also depends on libc, bringing the total to 15/100. The workspace
has two direct third-party dependencies. The mock is a test package outside
the four release roots.

## M0 ledger

| Scope | Entry | Reason |
|---|---|---|
| Release third-party | 1 direct, 8 in the x86_64 Linux tree, 9 on aarch64 Linux | Only pm-codec depends directly on sha2. |
| SHA-256 | sha2 =0.10.9 (default-features = false) in pm-codec | The long-lived 0.10 line of RustCrypto's most widely used SHA-256 crate. It supports no_std without alloc and costs 8 packages in the x86_64 Linux tree. Licenses are MIT OR Apache-2.0, except generic-array (MIT only). version_check 0.9.5 is a generic-array build-dependency and is excluded from both normal trees. One pin serves pm-codec and later pm-sign. A hand-written FIPS 180-4 implementation would need its own audit, about 120 lines of crypto code and 700 lines of vectors and differential tests for no benefit. The only default feature is std, which enables digest/std. pm-codec disables defaults and leaves the optional oid feature off. |
| Test layer | sha3 =0.10.8 (default-features = false), only in pm-mock-exchange | RustCrypto, MIT OR Apache-2.0. Keccak256 supplies Ethereum padding for the independent EIP-712 V2 encoding. NIST Sha3_256 uses different padding. |
| Dev only, planned | trybuild | The journal PR tests that invalid SendPermit use fails to compile (2.2). |
| Host tool | cargo-deny | Installed in user space on the dev host. CI checks policy without linking the tool. |

At M0, one SHA-256 implementation was planned for request_sha256, segment SHA-256
and later pm-sign. The recovery change above supersedes that shared version pin.
RustCrypto sha2 and a smoke test of NIST vectors in pm-codec replace P6c's separate
implementation PR, full CAVP suite and differentials. P9 adds incremental
update/finalize when segment hashing needs it. Release use of Keccak is planned in pm-sign.

The mock owns its EIP-712 encoding and shares no hash code with future pm-sign.
Its sole direct dependency, sha3, adds two packages to the workspace tree:
sha3 and keccak. The 0.10 line reuses digest from sha2 =0.10.9. Using sha3 0.12
would introduce a second digest line (0.11). The existing deny.toml license
policy covers these additions. The mock uses std::net and small HTTP/1.1 and
JSON codecs for the known CLOB shapes.

## Before hand-writing a primitive

For hashing, crypto, Keccak/EIP-712, encodings such as hex and base64, CRC and
similar primitives, first look for a mature crate. Propose its exact version,
direct and transitive package counts, license and no_std status in the PR.
Hand-written code requires a recorded reason, such as the lack of a mature
no_std crate or a shipped wire format. The CRC32C framing shipped in P7 stays.

## Plan 3.2 inventory

The plan projects 14 direct dependencies. The table separates intended
features and consumers so a later PR can explain the cost of a graph change.

| Consumer | Dependency and features | What we get / what we pay / why enough / rejected alternative |
|---|---|---|
| Pure core and std I/O | Core uses only sha2 (pm-codec, =0.10.9, default-features = false). Std I/O has no third-party dependencies. | Deterministic formats / hand-written codecs / inputs are specified / serde in core and a TOML parser. |
| feeds, venue, control | tokio (rt, net, time, sync, io-util), current_thread | Network I/O / a runtime / one event loop suffices / building our own loop. |
| Same | hyper 1 (client, http1), hyper-util (tokio only, TokioIo), http-body-util | HTTP/1.1 and raw replies / we manage connections / client::conn::http1 suffices / reqwest, a hand-written HTTP parser and the legacy pooled client. |
| Same | tokio-rustls (ring, tls12), webpki-roots | TLS with pinned roots / root updates require a build / hosts agree / aws-lc-rs, OpenSSL and the host trust store. |
| feeds, recorder | tokio-tungstenite (connect, rustls-tls-webpki-roots) | WS framing / a protocol dependency / framing stays at the edge / hand-written WS parsing. |
| Edge parsing | serde, serde_json | Venue JSON / edge dependencies / raw evidence survives parsing subject to F76 / hand-written JSON parsing. |
| sign, venue (combined inventory) | sha2, hmac, base64 | Auth headers, digests and manifest SHA / small primitives / signing keeps the narrower allowlist in DESIGN / implementing SHA-256 in the signing stack. |
| sign | k256 (ecdsa), sha3 | secp256k1 and Keccak-256 / crypto dependencies / SigningKey already uses transitive zeroize / alloy, a separate zeroize dependency and implementing curve arithmetic. |
| Test sigcheck | polymarket_client_sdk_v2 =0.9.1 (clob only) | Independent signature comparison / SDK graph in tests (about 243 crates, never in the release graph) / vectors cover the boundary / rejected: Python 1.0.2 vectors alone (one implementation family only, no second opinion) and a hand-written second signer (we would be testing our own reading of the spec twice). |
| Tests and fuzzing | proptest, cargo-fuzz (pinned nightly), trybuild (dev only) | Property, fuzz and compile-fail checks / separate test tools, a nightly toolchain for fuzz, dev-only graph growth / release graph stays small / rejected: proptest -> our own seeded xorshift loops against an inline slow reference (M0 uses these, no dependency); cargo-fuzz -> the same seeded loops until the nightly PR; trybuild -> hand-run `rustc` compile-fail scripts and `compile_fail` doctests, which cannot check the diagnostic or run in the one CI entry point. |

## Release bundle

Generate vendor contents from the four release roots with cargo vendor and a
filter over the package list before the count. A workspace lockfile also covers
the signature oracle. CI rejects any polymarket_client_sdk_v2 or alloy* in vendor.
Verify the filtered release bundle builds offline so filtering cannot hide a missing crate.

## TLS

Select ring alone. Require empty inverse-tree output for `cargo tree -i aws-lc-rs`.
Exercise both WS and HTTPS connection setup when transport lands. Competing TLS
providers have caused connection-time panics or hangs (plan 3.2, PA-8).

## Strategy paper pack

The pack adds zero third-party dependencies. The core uses pm-types and alloc
for integer values and bounded state. The program design reuses pm-feeds for
public inputs and the workspace's existing serde and serde_json for disk
formats and the `sha2` workspace pin (=0.11.2) for journal and card hashes.
Python's standard library generates the normal CDF table, which
ships as Rust constants.

`OKX_PUBLIC_PROXY` is an optional egress knob for public OKX requests in
`pm-feeds`. The strategy pack unit leaves it unset.
