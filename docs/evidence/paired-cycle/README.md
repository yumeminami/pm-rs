# Multi-window paper lifecycle evidence

This is local paper integration based on `77041ff`, not production qualification.
See the [runbook](../../PAIRED_CYCLE_RUNBOOK.md), [design](../../PAIRED_CYCLE_DESIGN.md)
and [build/check identities](validation.json). The fixed-market stream proof remains
part of the same gate. No real credentials, signed orders or transactions are used.

The independent Python process fixture supplies HTTP metadata/results, WebSocket
reference/books and real `pm-ctl` commands to a real engine process. Its account
starts with a previous-window normalized input prefix: ten simulated Up shares at
0.4 leave 6,000,000 exposure cash micros and an unresolved position. The running
service reads the matching public-shaped result and, after its explicit model delay,
credits 10,000,000 once. It then discovers and quotes the current window against
the same account. A second ten-share fill leaves 12,000,000 exposure cash while
settled cash is still 16,000,000. These are accounting examples, not investment
returns or evidence that the strategy has an edge.

- [Debug](cycle-debug.json) and [release](cycle-release.json): discovery, strict
  identity rejection, subscription removal/restoration, preserved reference
  connection, operator pause, slow HTTP with a responsive control socket,
  conflicting-result pause, and offline recovery/resimulation. The HTTP peer sleeps
  1.3 seconds while the test invokes INFO; recorded response time is one sample,
  not a latency SLO. Offline commands must not issue any further public GETs.
- [Crash](cycle-crash.json): SIGKILL after the payout record commits and before
  publication; offline recovery has exactly one original fill and one payout.
  This profile does not run the separate metadata/slow-HTTP/conflict cases.
- [Real wall-clock boundary](rollover.json): the service crosses an actual five-minute
  boundary, credits the second simulated winning position, reaches 22,000,000 settled
  cash micros and quotes the next market. This supplements the shorter CI profiles,
  which seed the earlier window offline. The reference/model/account parameters and
  every feed are synthetic; price shrink is forced to the midpoint for deterministic
  scenarios and the process matcher is optimistic.

Thirteen added Rust cases cover core terminal redemption, fees and rounding,
overflow/deficits and unrelated provisional debits; exact-window discovery and an
actual public response; result units, provenance, malformed/ambiguous bodies and
origins; two-window profit/loss, metadata age, atomic admission, outcome ordering,
same-instant subscription selection, and preservation of an initialized reference
tracker/history across replacement. Source strategy calculations are unchanged.
Checks and repeated test-result counts are recorded in `validation.json`; counts
across profiles are not counts of unique tests.

All six final gates passed locally on Darwin arm64. Rust pass-event counts were
495 (default), 432 (market stream), 562 (manual paper), 433 (strategy components),
544 (normalized paired) and 569 (paired stream/cycle). Each gate reports the two
existing opt-in ignored tests. All six prior normalized paired scenarios and both
durable crash prefixes matched their earlier evidence in debug/release/fault builds.
The 1,047 model and 1,409 policy comparison outputs retained their earlier hashes.
No Cargo manifest/lock input changed. Default dependencies remain 16 direct / 100
total; the optional stream graph remains 18 / 115. The default release binary was
restored after feature checks; all artifact sizes and hashes are in `validation.json`.

One intermediate release process run failed the assertion that the reference TCP
peer remained the same during metadata fencing. Its temporary journal was already
removed, so the cause is **unresolved**. The assertion was retained. Failure reports
now preserve source state, peer close reasons and journal fault codes. One isolated
rerun and three repeats concurrent with the default gate passed on the same release
binary. Retrying does not establish a fix or a stability guarantee; sustained runs
must capture and explain any recurrence. This is separate from the corrected
subscription timestamp race, which has a deterministic regression case.

A real Gamma response was captured at `2026-11-28T15:33:48.336722+00:00`, 4,773
bytes, SHA-256 `8747c16b5492654e02eabdd9f619312e82945820549e982fe30e08a496cf70a3`.
The fixture is parsed without rewriting the response. The real result endpoint
returned HTTP 403 for the recorded condition; its end-to-end compatibility remains
unverified. The documented result schema is exercised with synthetic peers only.

Subsequent evidence: the [public resolution compatibility milestone](../public-resolution/README.md)
records a successful real Rust GET through explicit local CONNECT routing and the
fix for the response's omitted `market_type`. The HTTP 403 above remains the result
of this original milestone, not the current transport qualification.

No Linux/Docker execution, real reference entitlement, live signing/placement,
chain redemption, seven-day shadow run or fill calibration is established. The
two existing opt-in long tests remain skipped. Inventory closure assumes the paper
matcher has ended execution intake at expiry; it is not an instruction to discard
late real executions. Journal/order/registry bounds still limit experiment length.
