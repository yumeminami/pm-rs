# Effective parameter validation

Local validation on 2026-11-29 (Asia/Shanghai), based on `777c21b`. The source patch,
toolchain, binary identities, gates and limitations are recorded in
[`validation.json`](validation.json). This is uncalibrated paired paper evidence;
no real credentials, venue orders or wallet transactions were used.

## Same account, two asset profiles

The [debug](offline-debug.json) and [release](offline-release.json) offline proofs
use real CLI processes and independent synthetic amounts. Both start with 20
collateral units, buy 10 BTC Up shares at .45 with rate .05 and 5 ETH Up shares at
.45 with rate .01. Fees are .123750 and .012375; remaining cash is 13.113875.
Setting both future rates to zero does not rewrite those fees at finality. A new
cost limit of 1 preserves both positions and prevents further orders.

Each immutable `777c21b` binary creates and reads the old prefix. The new readers
recover and resimulate that prefix identically; old readers refuse the new event.
The proof also exercises malformed documents, duplicate fields, stale comparisons,
exact-event retries, pause requirements and A→B→A rejection. Debug/release produce
the same final state and effective fingerprint, after three applied revisions.
All [six original scenario reports](legacy-scenarios.json) remain identical apart
from executable hashes in both build profiles.

## Running service and durable commit

The [debug](stream-debug.json), [release](stream-release.json) and
[fault injection](stream-crash.json) proofs use independent local WebSocket peers,
real engine/control processes and an existing provisional 10-share position.
They change base quote quantity to 3 in the same paused account, resume and observe
two live 3-share quotes, lower the cost limit below existing exposure, and retain
the position and 6 units of cash through restart. Invalid requests do not consume
control IDs. Offline normalized configuration is refused after streaming starts.

The fault proof kills after `after-paired-parameters-commit`: the journal contains
the update but the control client has no successful reply. Offline recovery and
the restarted service recover revision 1 exactly; subsequent updates and complete
resimulation agree. The original fill-commit kill case also remains covered.
The stream gate separately reruns cycle discovery/payout compatibility in
[debug](cycle-debug.json), [release](cycle-release.json) and
[crash](cycle-crash.json) modes; those are regression checks without parameter edits.

Rust tests independently verify asset-specific fees and reservations, unchanged
old-fill finality and reversal, size/risk behavior, raw schema bounds, UID/session/ID
checks, ABA, parameter-hash tamper refusal, and parameter revisions surviving 65
market windows, archival and journal reconstruction. Manual paper rejects paired
configuration commands. The default live service explicitly rejects both paired
parameter actions; its existing default regression gate is also rerun.

## Reproduction and limits

Use the commands in [the runbook](../../PAIRED_PARAMETERS.md). For the exact
cross-version proof, supply a retained `777c21b` executable built with
`paired-paper`; its recorded hash must match the corresponding report. The
paired gate also runs the deterministic parameter scenario without requiring an
old executable. The stream gate includes the parameter control/crash scenarios.

The largest long-log/160-market/5120-fill process stresses and a real wall-clock
rollover were not repeated for this change. The new 65-window parameter archival
test and existing 140-market owner test ran in debug and release. No Linux host,
real sustained feed entitlement, real-fill calibration, shared paper/live strategy
execution or standalone strategy/configuration packages are established here.
The two opt-in long random/full-kill tests remain ignored by their existing gates.
No new dependency, thread, queue, background watcher or unsafe block was added.
