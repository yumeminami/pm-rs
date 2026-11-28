# Persistent execution runtime evidence

Validated on macOS 27.2 arm64 with Rust 1.93.0, 2026-11-28. All accounts, keys,
venues and receipts in these runs are synthetic/public fixtures. No live order
was submitted. Design and operator usage: [CONTROL_RUNTIME.md](../../CONTROL_RUNTIME.md).

## Results

`scripts/ci.sh` passed: 378 workspace tests, 70 process tests, zero failures.
The two existing opt-in tests (`random_differential_full`, `kill_full_matrix`)
remain ignored. All-target/all-feature Clippy passed after the final source
changes. The selected release libraries and stop integration tests passed 80
tests. Dependency/audit/layer/production checks passed; the graph is 16 direct
external, 86 external total, 100 including workspace packages. No limit was raised.
See [validation.json](validation.json) for counts, environment and log digests.

The seven new process tests cover a retained writer lock, peer/socket validation,
explicit pause/resume and stale sessions, automatic queries, cancel-all across
SIGKILL, runtime-control commit crashes, one-shot bypass refusal, STOP/clear,
slow/malformed clients, and authenticated EOA/wallet-owner/session-key modes.
Canceling after private-key removal succeeds and credential/signature canaries
remain absent from the authenticated journal. Replay rejects altered runtime
decisions and false cancel-all completion. An expired queued request leaves the
journal unchanged.

The stream tests cover an already-pending plain write and ciphertext buffered
inside TLS before STOP publication or approved clear. Pre-publication bytes
remain in flight; later bytes are blocked. Held POST permits are refused before
connect after either STOP or a generation-changing clear. Stop-file tests cover
stale ids, corrupt/symlink entries, changed roots, audit failure, lock contention
and a constructed interrupted-clear image. These are not power-loss hardware tests.

## Default release processes

Build default-feature binaries, then run:

```sh
cargo build --release -p pm-engine -p pm-ctl -p pm-mock-exchange --locked
python3 scripts/smoke_runtime.py
python3 scripts/smoke_v3.py --mode eoa --buy-kind GTD
python3 scripts/smoke_v3.py --mode owner --buy-kind FOK
python3 scripts/smoke_v3.py --mode session --buy-kind FAK
```

[release_smoke.json](release_smoke.json) records three service sessions, real
SIGKILL, oversized-frame refusal, stale clear refusal, STOP exit 78, and successful
shutdown cleanup. A separate process holds the shared write lock while `pm-ctl`
tries to publish STOP: no latch appears until the guard drops, then publication
succeeds. The venue received exactly one POST and one DELETE; no restart reposted.
This run made four GETs (poll timing can change that count). Final cash is
10,000,000 micros and held cash is zero. Binary SHA-256 and size are recorded.

The three [EOA GTD](v3_eoa_gtd.json), [wallet-owner FOK](v3_owner_fok.json), and
[session-key FAK](v3_session_fak.json) regressions use that same default release
engine. Each independently checks SDK wire bytes/challenges, PositionManager
RPC targets, actual receipts/fees, keyless recovery, offline replay, idempotent
receipt accounting and secret canaries. Each makes exactly two POSTs and two
GETs. GTD ends at 10.46 collateral / zero shares; budget FOK/FAK end at 10.26
collateral / 0.5 shares, with 0.04 collateral fees.

## Scope not established

This is a persistent serial execution service, not completed M0–M3 qualification.
Linux/cross-uid runtime tests, disk/power-loss qualification, load/latency/soak
evidence and rotation/archival remain missing. Automatic receipt, balance and
authorization refresh in the service, continuous feeds/strategy, heartbeat,
and the independent pm-kill SIGSTOP/cancellation/in-flight-settlement workflow
remain work. A STOP latch is not proof of cancellation. Production POST remains
closed by the existing hard gate; resume has no override for it.
