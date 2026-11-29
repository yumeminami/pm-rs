# FVM implementation target

User direction, 2026-11-29: continue until the Rust system reaches FVM's level.
Base `12e6bc1`. This remains an active implementation goal, not a completed claim.

The local FVM research identifies FairValueMachine and distinguishes observed
fills from unobserved orders and private strategy. `FAIRVALUE_BEHAVIOR.md` and
`output/fairvalue_behavior/replication_status.json` under the user's
`workspace/fvm-research` / `workspace/fvm-deep` record that behavioral replication
has not passed. Their historical BTC maker / ETH taker proportions are observations,
not proof of the target's current policy. The pinned r4 Python functions in this
repository are our implementation baseline, not FVM's private source code.

## Completion dimensions

| Capability | Current evidence | Work still required |
| --- | --- | --- |
| Pricing and dual-leg decisions | Pinned Python component comparisons; shared policy; observed-state audit; one legacy recorded window correctly held on unavailable input | Qualified real-input comparison with ready valuations and independently frozen strategy evaluation |
| Different BTC/ETH settings | Shared document in paired and authenticated owners; paused control update, signed-size change and crash recovery | Deployment provenance and parameter selection on recorded/forward inputs |
| Maker and taker execution | Authenticated V3 automatic budget FOK and paired cash-budget simulation; pinned SDK amounts/signatures, improved-price accounting, durable taken state and crash recovery | Live acceptance and independent fill calibration |
| Reusable money | Verified fill/redemption, explicit strategy cost release, crash recovery and next-window signatures under a tight cost ceiling | External tool integration and additional required redemption routes |
| Continuous market operation | Automatic discovery and rollover; authenticated order/execution and opt-in closed-market history; 132-window capacity, commit-boundary crashes and both continuous service profiles | Bounded recovery time, sustained resource measurements and backlog/reconciliation operation |
| Operations | Durable control/read maintenance; independent bounded continuous recorder; bounded capture-to-strategy adapter with explicit chronology; native Linux process/recovery acceptance under resource limits | Qualified reference access and ready real-input evaluation, production supervision/metrics, independent emergency shutdown, full reconciliation/revival and sustained runs |
| FVM-level trading result | Not established | Same input/clock and risk constraints, independent fill calibration and fresh evaluation data |

Implement and validate the remaining capabilities in the existing shared account.
Do not reset accounts at window boundaries, enlarge resident limits to hide growth,
infer fills from proposals or represent synthetic returns as strategy performance.
Maintain the existing research holdout boundaries; consumed historical samples are
development data. Engineering completion and trading-result qualification are
separate requirements. The user's direction does not supply missing observations
of FVM's private decisions or remove the need for forward validation.

The [authenticated parameter milestone](evidence/automation-parameters/README.md)
connects the existing per-symbol contract to the running owner. The
[cost-release milestone](evidence/automation-cost/README.md) now releases only
verified converted holdings' original costs, retaining exact money and old replay.
The [automatic budget taker milestone](evidence/automation-budget-taker/README.md)
connects V3 FOK through the same account with explicit cash/fee and nominal share
targets. It also retains taken state across order retirement/late receipts and
waits for post-latency depth instead of repeatedly discarding pending takes.
The [closed-market milestone](evidence/authenticated-market-history/README.md) reclaims qualified
resolved assets, completed work and scheduler entries while preserving shared cash
and cold identities. It does not bound journal growth or recovery time. The
[paired budget milestone](evidence/paired-budget-taker/README.md) connects the same
cash/fee contract to the paper owner without changing legacy share-order logs.
The [recorded-input audit](evidence/recorded-strategy-audit/README.md) now exposes
actual sequential policy inputs through the same owner. The historical recorder
sample has mismatched spot topic provenance, batched reference arrivals and
five-second truncated HTTP books. Its comparisons only exercise unavailable
valuations, so ready-model real-input parity remains open. Obtain qualified
continuous observations rather than fitting around these missing inputs, and
continue measured recovery and sustained operation. Production release still requires the project's
actual execution and operational qualification.

The [independent recorder](RECORDER_RUNBOOK.md) now follows current/next markets,
records raw public books and exact validated reference facts, and preserves
receipt clocks and observed connection interruptions. A complete file means clean
closure only. Books-only operation addresses the old five-second polling gap but
cannot supply missing Chainlink spot/TWAP input. The [bounded recorded-data
adapter](CAPTURE_REPLAY.md) connects complete reference/book observations to the
same owner and audit. Ready real-input comparison and independent fill calibration remain next work; no
reference access or FVM-level behavior is inferred from synthetic feed tests.
The [capture-replay acceptance](evidence/capture-replay/README.md) compares 93
ready model calls and 508 conditional policy calls on one frozen synthetic tape
in both profiles, including inventory and source faults. This closes the wiring
gap; the real books-only tape is explicitly rejected before creating an account.
The [first real capture and repeat](evidence/continuous-recorder/README.md) exposed
and corrected recorder queue backpressure. The repeat retained 231,330 entries
across rollover with zero observed transport gaps or shutdown discards, but still
reported invalid book observations and had no reference input. Acquisition
coverage is now measurable; strategy qualification remains unestablished.

The [native Linux acceptance](evidence/linux-native/README.md) now verifies both
profiles in an isolated unprivileged systemd unit, with the same frozen account
digest as macOS. Each profile completes 731 Rust tests; a separate 2,200-attempt
SIGKILL matrix checks 1,934 existing journals without a recovery violation.
Two portability defects were fixed: packaged replay's dependence on the caller's
Git directory, and serial libtest output breaking crash-harness message framing.
Existing Python services remain unchanged. This is bounded synthetic/offline
acceptance, not deployed trading supervision, sustained operation or FVM-level
trading qualification. Independent emergency shutdown and reconciliation remain
implementation work alongside the missing real-input and calibration evidence.
