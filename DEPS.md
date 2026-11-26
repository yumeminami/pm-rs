# Release dependencies

## What R2 counts

Plan 3.2 calls a crate a direct third-party dependency if it is outside this
repository and listed under `[dependencies]` in a release binary's Cargo.toml.
The release binaries are pm-engine, pm-ctl, pm-kill and pm-recorder.
Dev and test dependencies are excluded because they do not ship.

The release ceilings are ≤16 direct and ≤100 transitive (ours).
Headroom is for a justified need. Before exceeding either ceiling, record the
rationale, alternatives and size here. The reviewer approves and Dali re-checks.
Review release graph changes on every lockfile change to catch feature creep.

## Measurement

Run the plan 3.2 count from the workspace for the Linux release target.

```sh
cargo tree -p pm-engine -p pm-ctl -p pm-kill -p pm-recorder -e normal --target x86_64-unknown-linux-gnu --prefix none | sed 's/ (\*)//' | sort -u | awk 'NF {n++} END {print n+0}'
```

This counts distinct nonblank normal-tree output lines, including workspace packages.
Use the manifests to check the direct ceiling. Keep the tree count as R2
evidence. Until the four binary packages exist, the command has no complete
graph to measure. A missing package is never evidence of a zero count. Until then
`scripts/dep_count.sh` (P4) measures the whole workspace normal-edge graph,
a superset of the release graph. It applies the 100-package ceiling to the
full tree count and reports the third-party subset separately. At M0 the tree
contains 3 workspace packages and 0 third-party packages. The direct
third-party count is also 0.

## M0 ledger

| Scope | Entry | Reason |
|---|---|---|
| Release third-party | 0 | The M0 crates need only std and workspace crates. |
| SHA-256 | In-tree in pm-codec | Follow FIPS 180-4 and verify against official test vectors. Use `#![no_std]` + alloc from the start. |
| Dev only, planned | trybuild | The journal PR tests that invalid SendPermit use fails to compile (2.2). |
| Host tool | cargo-deny | Installed in user space on the dev host. CI checks policy without linking the tool. |

M0 needs SHA-256 before pm-sign exists for request_sha256 (paired with request_len)
and later for segment SHA-256. The engine builder computes sig_sha256 with
pm-codec and supplies it for diagnostics. It never authorises cancellation.
pm-sign must not call pm-codec's hasher. pm-journal calls pm-codec on raw slices.
Adding sha2 to either crate in M0 would spend dependency budget early and violate the
“Pure core and std I/O | None” inventory entry. The M1b+ sign/venue entry for sha2,
hmac and base64 rejects implementing SHA-256 in the signing stack. Keccak (sha3)
stays in pm-sign. pm-sign must use sha2 and must not call pm-codec's SHA-256.
Two implementations after M1b are an accepted cost. The in-process differential
checks that both produce identical digests.

The separate `m0-codec-sha256` PR lands after P6b and before P9. Treat the in-tree
digest as crypto code. pm-codec uses `#![no_std]` + alloc from the start. Limit the
implementation to 120 code lines excluding tests and fixtures. Use no unsafe code
and allow no indexing or arithmetic panics (use chunks_exact, iterators, `wrapping_*`
and rotate_right). Provide incremental update/finalize for segment hashing. Prefer
updating the digest as records are appended to avoid a whole-segment reread on the main loop.

Copy the full official NIST CAVP SHA256ShortMsg.rsp, SHA256LongMsg.rsp and SHA256Monte.rsp
(Monte Carlo) from the NIST archive into fixtures as hex text with the archive URL and
copy date. Preserve the originals without regeneration and assert every pair. The three
FIPS 180-4 examples alone are insufficient. Cover 0, 1, 55, 56, 57, 63, 64, 65, 119,
120 and 128 bytes, 1 MiB (journal maximum payload), and one million 'a' bytes.
For messages up to 1 KiB, check update/finalize at every byte split. For larger
messages, test in-range splits at each block boundary −1/0/+1 and at offsets
55/56/63/64/65 from the starts of the first and last blocks. Also feed each
large message in fixed chunks of 1, 7, 63, 64, 65 and 4096 bytes.

Require two dev/test-only differentials on identical inputs: Python hashlib.sha256
(including empty, short and long buffers), and committed sha256sum/openssl dgst
fixtures regenerated and compared by a CI script like `scripts/check_*.sh`. From M1b,
also compare in-process against sha2 as a dev-dependency outside the R2 release count,
like trybuild. Keep the oracle tooling out of release builds. Run external tools in
the harness or CI only: pm-codec tests must never spawn a process (std::process::Command is banned).

## Plan 3.2 inventory, not yet added

The plan projects 14 direct dependencies. The table separates intended
features and consumers so a later PR can explain the cost of a graph change.

| Consumer | Dependency and features | What we get / what we pay / why enough / rejected alternative |
|---|---|---|
| Pure core and std I/O | None | Deterministic formats / hand-written codecs / inputs are specified / serde in core and a TOML parser. |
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
