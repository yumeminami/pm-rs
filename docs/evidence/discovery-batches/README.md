# Authenticated discovery batches

Base `e9b7111`. [Design and contracts](../../AUTHENTICATED_DISCOVERY_BATCHES.md).
The read worker now fetches one response for up to 512 due orders sharing a
wallet, asset and cursor. Per-order discovery records, receipt accounting and
the 30-second coverage gate remain. Completion age includes owner-side work.
No dependency, journal schema, order capacity or production placement gate changed.

## Verified behavior

Both Debug and Release passed all 51 venue tests and all 166 all-feature engine
library tests. All 73 independent-process engine scenarios passed. Workspace
all-feature Clippy, minimal `auto-strategy` Clippy, formatting, design comments
and default/Release production lint checks for the two changed crates passed.
This is the relevant regression set, not a new whole-workspace CI run.

The 13 new cases (four venue and nine engine) cover shared authenticated reads,
explicit maker/taker allocations and sides, unrelated orders, duplicate or changed
scope, error redaction, 512-member admission, interleaved assets/cursors, failed
and delayed responses, cyclic cursors, orders signed during a pending read, and
restart after only one member's page was committed. A real worker reads two
orders' fills in one HTTP request; replay preserves both allocations.
The 513-order scheduling fixture uses a manual portfolio account; it does not
change automation's resident-order limit.

A canceled order remains in subsequent scans. After an empty pass, a newly
discovered 0.01-share fill restores 4,400 micro-units of cash hold and becomes a
receipt job. Scan freshness does not clear that financial debt. Another order
in the same response receives no invented fill. New orders and failed/cyclic
members cannot borrow another member's coverage.

## Isolated request measurement

Apple M4 / Mac16,12, 16 GiB, macOS 27.2 ARM64, Rust 1.93.0. The same synthetic
response has 512 distinct taker orders, one one-share allocation per order.
After all builds/tests finished, one exact test was run per profile with no
concurrent build or profiler. These are single local observations, not percentiles.

| Profile | Fetch plus projection | HTTP requests | Test-process peak RSS |
|---|---:|---:|---:|
| Debug | 956 ms | 1 | 9.70 MiB |
| Release | 81 ms | 1 | 8.00 MiB |

The previous scheduler issued a separate request for each selected order; the
new test verifies 512 results from one actual request. This does not establish
a 512-fold latency improvement. JSON is decoded once, but allocation projection
still walks the rows per order. RSS includes the test peer and fixture, not a
production engine. Owner-side journal cost and continuous network performance
are separate limits.

## Independent service flows and compatibility

Four Python CLOB/RPC oracle runs passed: Debug owner signing, Release session
signing, a cyclic-page recovery run, and a fault build killed after execution
evidence commit. Each automatically discovers and verifies receipts, books a
later receipt before an unavailable earlier one, restarts, then sells. Each sends
exactly two POSTs and finishes with cash 10,260,000, inventory 500,000 and fees
40,000 micro-units. Duplicate receipts do not book twice; removed signing keys
do not prevent receipt recovery; durable credential/signature canaries are absent.
These are controlled synthetic fills, not trading returns.

The frozen previous Debug and Release engines each read the corresponding new
service journal with exactly equal INFO output and unchanged PMJ hashes. All
four new-binary runs also replay after the peers stop. The helper's new
`--previous-binary` option reproduces that cross-read check.

## Failed development trials and remaining work

`trials/` retains the initial missing-argument compile failure, fixtures that
had not qualified portfolio balances / had a noncanonical origin, an obsolete
serial-scan assertion in the restart test, and test-indexing Clippy failures.
Those fixtures/assertions and the test-only lint annotation were corrected;
the final suites above passed. A local static-check invocation also selected an
unavailable Python path; final checks used the existing Python 3.14 tool wrapper.
No runtime deadline or financial assertion was relaxed to obtain these results.

Authenticated history retirement and cold lookup for late new executions are
still missing; automation can still reach its 512-order limit. Instrument/fill
history, 72-hour sustained operation, realistic fill calibration, Linux qualification
and live venue acceptance remain open. This change does not resolve the earlier
[large-history Debug recovery failures or intermittent proxy timeout](../order-segments/README.md).
No production orders or private production credentials were used.

`validation.json` records source-file hashes relative to the base commit, frozen
engine hashes, test counts, commands, machine details and all 25 raw artifact
hashes. The source manifest SHA-256 is
`fd2581e6c65287e143c66b8bd092013cf2f11eaa199b64264e39af04d46afd79`.
