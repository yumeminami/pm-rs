# Bounded discovery commit groups

Design before implementation, base `dda7e59`, 2026-11-29.

## Observed failure and required behavior

The existing 513-order scheduler assertion failed twice in parallel workspace
tests. An isolated instrumented run took 13.301 s: seeding 4.871 s, first
512-member preparation 2.024 s, first completion 2.016 s, second preparation
1.889 s and second completion 1.930 s for 487 members. No build or profiler ran
alongside it. The scheduler currently commits every Start and Page separately.

The ordinary capacity helper starts its clock after preparation. Actual service
admission starts before preparation, so the two owner phases already exceed the
unchanged three-second result deadline before HTTP acquisition is counted. The
failure is not evidence that serial tests qualify a full real read. This path
serves resident per-order scans; history-enabled automation uses its separate
asset-scoped path, which already commits one page event. Do not change that path.

Keep three seconds for admission through result publication and thirty seconds
for head-pass coverage. Keep every order's cursor, head-pass and fault authority
independent; canceled orders and newly arriving orders retain existing treatment.
No stale result, oversized batch or changed scope may confer freshness.

## Mechanism and ownership

Group the existing kind-6 records, preserving their order and schema. Limit a
group to 32 records and 2 MiB of encoded frames, below the journal's existing
4 MiB round limit. Preflight all input membership, context and individual frame
sizes before the first append. Batch IDs are distinct and resident; the helper
does not open or modify historical order leases. Reuse the same scope validator
as ordinary application/replay. Economic merge conflicts remain durable alarms.

Serialize one candidate at a time; retain bounded lengths and at most 32 record
references. Batch preflight adds no copies of accounts, linear reservations or
discovery maps; the existing per-order merge behavior is unchanged.
Re-serialization after preflight is deterministic because the records are
immutably borrowed. Validate the writer's empty-round boundary before beginning.

Only the serial Engine owner appends, syncs and applies each group. The read
worker remains immutable and cannot access the account or journal. No callback,
message processing or other owner mutation interleaves preflight and apply.
Distinct order IDs make each record's scope independent of earlier group members;
the shared alarm can only latch. Apply the group's state only after successful
commit. Commit/application errors stop this owner; there is no retry that reuses
a failed writer. No new threads, synchronization primitives or send permissions.

Group Start records before issuing the read. Group result records and evaluate
freshness only after their group commits and applies, using the original
admission instant. If the deadline expires, record faults without refreshing age.
Keep the existing discovery crash hooks and add an explicit pre-group-commit
boundary. Ordinary single-order commands retain their behavior.

## Crash and compatibility contract

A kill before commit leaves buffered records unapplied; a kill after sync but
before apply is recovered by ordinary per-record replay. A partial disk write
may leave a valid prefix; existing journal recovery handles it. Restart grants
no scan freshness and requires a new head pass. A group is not a new atomic
business transaction, and the format must not pretend that torn prefixes vanish.
Old readers must accept the new journals and produce identical account state.
No balance, fee, reservation, trading qualification or receipt rule changes.

## Alternatives and validation

Increasing deadlines would hide work; moving the clock past preparation would
omit real admission age. Extra workers do not remove serial sync cost. Replacing
all old accounts with the history format changes a separate compatibility
contract. Use the writer's existing group-commit capability instead.

Compare staged timings on the same frozen test executable shape before/after,
without a concurrent build or profiler. Exercise an actual 512-order HTTP read
from the real admission boundary. Check malformed/duplicate member refusal,
record and byte bounds, expired and cyclic scans, cancellation/late-fill holds,
partial publication, kill before/after sync and legacy-reader parity. Run both
profiles and the previously failing parallel suite. Preserve failures and report
host limitations; this does not establish Linux or sustained-operation readiness.

## Operator and reproduction notes

There is no new account format or operator setting. Resident-order maintenance
uses grouped commits automatically. Accounts with authenticated history continue
to use their existing asset-scoped discovery path. A failed read or expired
result still holds placement until the existing fresh-coverage rules pass.

Run `bash scripts/ci_discovery_commits.sh` with `PM_DISCOVERY_LEGACY_ENGINE` pointing
to a frozen pre-change `auto-strategy` CLI. Set `PM_DISCOVERY_EVIDENCE_DIR` to
retain reports. The recipe builds and freezes Debug and Release before isolated
measurement, explicitly runs the ignored 512-order HTTP and process fixtures,
then checks three SIGKILL boundaries and exact legacy-reader parity. Build an
alternate source checkout with its own `CARGO_TARGET_DIR`; a shared target can
reuse an executable from the wrong source root.

The 512-order HTTP fixture declares a 1,000-row limit and returns 512 rows through
the real read worker. Admission age starts before Start-record publication and
ends after page publication; it includes fixture HTTP and parsing. These local
measurements are not internet latency or a sustained-service percentile. The
33-order large-record oracle separately checks byte-bound splits against exact
sequential journal bytes; it is not a single 33,000-row HTTP response.

[Measurements, process recovery and retained failures](evidence/discovery-commits/README.md).
