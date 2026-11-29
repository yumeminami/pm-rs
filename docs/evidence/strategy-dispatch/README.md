# Recorded strategy dispatch validation

Base `ebe45e0`. The [manifest](validation.json) binds source changes, commands,
retained executables, final binaries and reports. The new feature runs the same
valuation and ordered policy loop on the authenticated execution account.
Planning owns no separate paper account, simulated money or send capability.

The final workspace CI passed with 556 test-pass occurrences and two configured
stress-test skips. All-feature release engine tests passed 145; the minimal
`auto-strategy` feature passed eight focused tests. These sets overlap and are
not a unique-test total. All-feature Clippy passed with warnings denied.

The focused tests verify shared qualified cash, exact hold upgrades, revocation
without adding back clipped funds, local waiting-taker consumption, retained sent
cancel risk, failed-preview isolation, explicit V3 FOK hold, and replay/resimulation.
Unsigned orders cannot receive execution facts or observations. Discovery and
receipt commands reject them before credential/provider reads or journal writes.

The [debug process](authenticated-debug-crash.json) and
[release process](authenticated-release.json) both generate two BUY maker orders
from policy inputs. An independent pinned official SDK verifies each actual
signature and envelope with sockets disabled during verification. A warmed
oracle process keeps SDK import time outside the source-freshness window; the
engine's two-second book gate is unchanged. Neither request is an input order
copied from an SDK vector. The peer separately checks its price, quantity,
expiration, owner, maker instruction and HMAC.

Both orders reserve 816,384 cash micros in one account. Independent receipts
contain four fills totaling 2,000,000 shares, 760,000 purchase cash and 4,000 fees.
Final ledger cash is 9,236,000; remaining qualified allowance is 4,236,000; each
instrument owns 1,000,000 shares. Three real SIGKILL boundaries cover before and
after committing the policy-generated reservations, and after committing a POST
response. Uncommitted reservations disappear, committed reservations recover,
restart abandons only unsigned work without reusing IDs, and sent orders are
queried without another POST. Unsigned recovery issues no exchange lookup.
Credentials are removed before final policy resimulation.

[Paper compatibility](paired-compatibility.json) preserves all six complete
baseline scenario results and passes 12 old-prefix/new-continuation reader checks.
[Execution compatibility](execution-compatibility.json) alternates both writers
for account formats 1–5, compares both readers and checks that reading does not
change the journals. The old executable refuses strategy-enrolled histories.

This is a recorded-input dispatch path. Continuous authenticated strategy feeds,
`serve` integration, live market rollover, bounded long-run retirement, full
revival/quarantine, operational calibration, Linux, pm-kill/pm-recorder and live
qualification remain open. V3 automatic takers remain held pending an explicit
cash-budget risk profile; existing share limits are unchanged. No production
credentials or orders were used. See the [contract](../../STRATEGY_DISPATCH.md).
