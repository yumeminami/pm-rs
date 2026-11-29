# Automatic redemption requests and receipt results

Design before implementation, base `e839bf8`, 2026-11-29.

## Required behavior

Rebuild plan section 2.6 keeps chain submission in the existing external Python
tool, after operator approval. The running Rust owner must publish durable
RedeemRequest work, accept RedeemResult transaction identities, verify receipts
and reuse the recovered cash. An offline import requiring service shutdown is
not this lifecycle. No new transaction sender, signer, SDK or financial account.

Use the existing public resolution parser and bounded lifecycle worker for ended
markets. Public resolution is a scheduling hint only. It cannot value inventory,
credit cash or complete work. Retain a resolution in cycle state, reject early or
conflicting results, and preserve existing discovery digests when no resolution
has been observed. Each discovery rotation includes at most one old resolution,
with an independent rotating cursor over unresolved markets. At two symbols the
rotation is at most five jobs, keeping the nominal discovery cadence independent
of the 128-market backlog. Network/owner delays still trigger ordinary stale gates;
this is not a wall-clock latency guarantee.

## Durable work and authority

One request per market binds wallet, exchange, market/condition, both market
instruments, exact positive inventory amounts and creation time. Its stable ID hashes that complete request
under a domain separator. At creation, require the supported PositionManager
route, recorded resolution, terminal affected orders, no pending financial
evidence and fresh reconciled balances matching the entire inventory. Preserve
the existing conservative account-wide pending-work checks. Freeze requested
instruments against new order reservations. Bound the outbox by the existing
128-market registry; retention remains separate required work.

Persist the request before exposing it. Querying the outbox never generates a
new request identity. Export only work without a result, with the same qualified
inventory still present and fresh balances. Each runtime Start clears the derived
set of instruments read in this session. Only a newly accepted balance Round can
restore that instrument's export eligibility, so even recent pre-crash samples
cannot re-export. Reconstruct the set in journal order during replay; no wall-clock
comparison substitutes for this session boundary.
An external tool must deduplicate the stable request ID and obtain operator
approval; reading this outbox is not authorization to submit a chain transaction.

A session-bound local control command records a request ID, transaction hash,
operator UID, approval reference and time. Exact transaction retries do nothing;
changed transactions are refused. Record the result before returning success or
starting RPC acquisition. Once a result exists it is never exported again, even
while its receipt is missing, unfinalized or invalid. Such cases remain held and
visible; do not automatically launch a replacement transaction.

Add a fair redemption lane to the existing single read worker. It uses the
account's bound providers and the existing eight-second receipt budget. Returned
evidence must name the queued transaction and cover every requested position and
amount, as well as pass the complete existing redemption verifier. A batch may
cover multiple requests only when each overlapping request names that transaction.
Only the serial owner commits the existing money record and applies conversion.
Validation failures leave work pending; write/commit failures stop the owner.
Refresh balances/authorization after credit; existing discrepancy latches and
explicit resume rules remain in force.

## Crash, replay and observability

Add a distinct versioned kind-13 work record; old readers must reject it. Reuse
the existing kind-13 verified conversion record for money. Completion is derived
from the submitted transaction's committed conversion, avoiding a second commit
that could lose completion after money was credited. Empty work state is omitted
from legacy summaries/digests; include nonempty work in snapshots and replay.
No callback interleaves validation, append, sync and application.

Expose stable work/status through INFO and an explicit export query. Read failures
and result age are diagnostics, never money authority. Bound records, queue and
poll intervals. Keep pending/result work across SIGKILL, and run deterministic
replay without credentials, RPC or external-tool invocation.

## Verification and remaining scope

Exercise request creation from resolved lifecycle state, fresh/stale balance
exports, conflicting results, wrong transactions and amounts, unavailable RPC,
exact retry, next-instrument cash reuse, and restart at request/result/money commit
boundaries. Use actual local control and RPC protocols in both build profiles;
retain commands, failures and hashes. Existing old-corpus output must stay exact.
No live chain transaction is needed for these tests.

CTF adapters, AutoRedeemer, partial conversion, correcting a reported transaction
without definitive failure proof, market/instrument retirement, sustained runs,
Linux execution and live qualification remain required follow-up scope. This
integration does not make the whole trading-system goal complete.

## Operator workflow

Build with `--features auto-strategy` and run the existing cycle service with
continuous maintenance. The owner polls resolution for ended markets and records
eligible work while paused or running. There is no new chain sender. List exportable
work and inspect its persistent state:

```sh
pm-ctl redeem-requests SOCKET
pm-ctl info SOCKET
```

The first response contains `data.version = 1` and `data.requests`, each with a
64-character lowercase `request_id` and its immutable `request`. Addresses,
conditions and instruments are byte arrays; `shares_micros` is an integer, not
a decimal price. Convert an instrument to the external tool's decimal ID using
`int.from_bytes(bytes(instrument), 'big')`. Do not substitute market payouts for
the requested amounts. Both legs are fenced, including a zero-inventory leg
which is omitted from the positive-position list.

After the external tool's operator approval and transaction submission, report
the resulting hash using the current INFO `runtime.session`:

```sh
pm-ctl redeem-result SOCKET SESSION CONTROL_REQUEST_ID REDEMPTION_REQUEST_ID 0xTRANSACTION_HASH APPROVAL_REF
```

The service persists the peer UID, approval reference and hash before responding.
Repeating the same request/hash is harmless; a different hash is rejected. A
prior confirmed transaction that does not cover this request is also rejected.
INFO `redemption_work` reports `requested`, `receipt_pending` or `confirmed`.
The receipt lane continues while runtime placement is paused. Its faults show
the request ID and latest attempt time; the original submission time remains in
the work record. Pending or invalid results never reappear in the export query.

A reported hash may be pending, reverted, wrong or on an unsupported route. Such
work remains pending without a replacement. Correcting it requires the separate,
not-yet-implemented definitive-failure workflow. An RPC balance discrepancy does
not authorize replacement or income. After a verified conversion, ordinary
balance/authorization refresh is still required, including explicit
`resume-balances` if a discrepancy already latched a pause. Runtime `resume`
remains separate.

After restart, unsubmitted work keeps its ID but is not exportable until new
session reads reconcile the same full inventory. Submitted work remains pending
and resumes receipt acquisition. An old executable cannot read the new resolution
and work records; preserve an appropriate executable with the journal. Market
and instrument retention remain bounded at 128 and 256 respectively, so this
change does not establish indefinite unattended operation.

The local acceptance entry points are `scripts/smoke_automation_service.py
--cycle --redemption` (actual service/control/WebSocket/RPC protocols and rollover)
and `scripts/smoke_redemption_work.py` (SIGKILL on both sides of all three commits).
Both use synthetic transactions and public fixture keys, with no live sends.
The reproducible two-profile recipe is:

```sh
PM_REDEMPTION_WORK_LEGACY_ENGINE=/path/to/e839bf8/pm-engine \
PM_AUTO_SDK_PYTHON=/path/to/pinned-sdk/bin/python \
PM_REDEMPTION_WORK_EVIDENCE_DIR=/tmp/redemption-work-evidence \
bash scripts/ci_redemption_work.sh
```

The CI job is configured for Linux; local macOS results do not establish a Linux
execution result. The [local acceptance record](evidence/automation-redemption/README.md)
includes source and binary hashes, process results, recovery measurements and
retained failures.
