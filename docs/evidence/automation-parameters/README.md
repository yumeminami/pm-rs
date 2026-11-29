# Authenticated effective parameter acceptance

Local macOS validation, 2026-11-29, base `12e6bc1`. The
[manifest](validation.json) binds the source patch, frozen binaries, commands,
reports and retained failures. Production executables use `auto-strategy`;
separate test executables include fault injection.

The running owner now records complete BTC/ETH profiles through current-session
control after pause and definitive order drain. Parameter changes preserve the
same account, inventory and old execution amounts. A revision's fingerprint
includes its predecessor, sequence and time, preventing stale/ABA updates.

| Check | Result |
| --- | --- |
| Engine/control, all features, Debug and Release | Each 296 passed, 0 failed, 7 ignored |
| Engine/control, default features | 99 passed, 0 failed, 2 ignored |
| Clippy, all targets, warnings denied | Default, auto-strategy, paired-paper and all features passed |
| Real SIGKILL at parameter commit | Both sides passed in each profile; committed revision survives and stale retry appends nothing |
| Actual service and control client | Both profiles passed, 10 signed loopback orders each, all independently checked by pinned SDK |
| Shared schema extraction | Existing paired scenario has identical opening/final state hashes, effective fingerprint, money and fees with the frozen pre-extraction reader |

The service scenario first exercises disconnect/cancel and restart recovery,
then books two synthetic fills. While paused it changes BTC quantity from one to
two shares and configures ETH for three. After resume, the two new BTC signed
orders each contain 2,000,000 share micros. Their total cash hold is 1,616,384
micros until definitive cancellation. Cash remains 9,196,000, old fees 4,000 and
inventory 1,000,000 per old leg. Removing the parameter file, killing the process
and restarting preserves revision one and does not resend orders. Offline replay
and resimulation agree without credentials; journal bytes remain unchanged.

Service signatures in this scenario cover BTC. The separate funded four-token
owner tests exercise BTC/ETH quantities, different shrink and fee settings,
shared cost room, lower limits retaining inventory, current session/pause/drain
requirements, cold pending work, stale/no-op/ABA refusal and exact resimulation.
No claim is made that these synthetic profiles match current deployment fees or
FVM's private settings.

The crash matrix verifies byte-identical old/new INFO before the first update
using the frozen `12e6bc1` reader. That reader rejects the new parameter event.
The paired compatibility check uses a reader that already supports paired
parameters; it verifies that extraction of the shared schema preserves behavior
and hashes, rather than claiming a pre-parameter reader can read new events.

Retained failures: the initial focused test compilation incorrectly called
`unwrap()` on a `Micros` value. The first Debug and Release service attempts
compared all response data, including changing stream and maintenance
diagnostics, and failed before applying parameters. The fixture now compares
the six effective-parameter fields; both full v2 scenarios passed. Those failures
remain in the logs and failure-state JSON files. No production behavior was
changed to accommodate that diagnostic comparison.

The existing authenticated-strategy CI recipe now includes these service and
crash checks. Local components were executed; the wrapper and Linux job were not.
Other ignored capacity/HTTP fixtures were not repeated. These results establish
local accounting, revision and recovery behavior, not live placement approval,
real-fill calibration, sustained operation or FVM-level profitability. Verified
redemption cost release, authenticated instrument retirement and V3 taker risk
integration remain active implementation work.
