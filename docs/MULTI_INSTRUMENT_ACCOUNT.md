# One authenticated account, multiple instruments

Design base `0bcef5c`, 2026-11-29. Plan section 2 requires the paired strategy's
instruments to share cash, OMS, risk and execution accounting in both adapters.
The common execution account supports this, but authenticated initialization,
reservation checks and qualification still select one opening token. Routing
strategy legs into independent authenticated accounts would duplicate cash.

## Contract and owner

Add explicit engine account format 6 with a bounded, immutable instrument list
(up to 256, matching the paired account's instrument bound). Format 6 retains
one identity, CLOB binding, execution account, receipt index, runtime and clock.
It requires authenticated configuration and accepts the existing owner or
session signer policies. Older account formats retain their exact schemas and
single-instrument behavior. Older readers must refuse format 6.

Each instrument owns its tick, market metadata, balance reconciliation,
authorization challenge and optional book history. A primary instrument retains
legacy summary fields; other instruments are explicit portfolio entries. Neither
per-instrument object owns money. All reservations spend the same ledger cash;
SELL inventory and share holds always select the order's instrument.

Balance and authorization decisions bind an explicit instrument in format 6.
Legacy records omit that field. Applying evidence recomputes against its bound
instrument and rejects unregistered or mismatched targets. Chain snapshots add
cash effects across all instruments, but share effects only for the selected
instrument. Post-snapshot cash debts also aggregate account-wide. Missing receipt
provenance cannot be hidden by selecting another instrument. Authorization binds
the selected token, qualified block, generation, wallet and signer.

All bound balance trackers constrain the shared cash ceiling. An unqualified
bound tracker holds the account until its reconciliation recovers; an initial
lower cash reading clamps every instrument immediately. Instrument-specific
challenge refreshes remain independent. Format 6 additionally retains each
tracker's last verified allowance and operator approval as shared restrictions:
new orders take the minimum cash ceiling and require every observed operator
approval for SELL. Begin/failure cannot erase a previously observed restriction.
Only a successful later read from that tracker replaces it. This is deliberately
conservative when one tracker cannot refresh; a different token cannot bypass a
known account-wide revocation. Legacy tracking records omit this retained field.

The existing serial runtime remains the sole writer. Its read worker already
carries an immutable instrument in each balance job and authorization context;
completion must use that identity. Maintenance rotates over configured
instruments, retaining bounded one-job-in-flight execution. No new thread,
external dependency, credentials, or send-permit mechanism is introduced.

## Interface and verification

Provide authenticated portfolio initialization and instrument-specific balance,
authorization and market commands through the existing engine. Existing command
forms continue to select the primary instrument. Existing placement, cancellation,
receipt verification and recovery use this same account and typed journal sends.
Production placement remains subject to the existing qualification gate.

Verify two instruments spending one cash pool, independent SELL inventories,
wrong-target evidence, stale or pending qualification, receipt-block cuts across
instruments, bounded initialization and credential-free recovery. Use the actual
signed loopback transport for process checks, not only account helper tests.
Retained base executables must still read all pre-format-6 fixture histories in
both writer directions with identical decisions and balances.

This closes the account and qualification prerequisite for common automatic
strategy dispatch. The shared automatic service/dispatch loop, durable automatic
strategy sends, complete revival/quarantine policy, real execution calibration,
sustained operation, Linux and remaining release artifacts stay in the full goal.

## Running a bounded portfolio

Use the existing identity and CLOB configuration formats. A portfolio file is:

```json
{"version":1,"instruments":[{"token":"1234","tick":"0.01"},{"token":"5678","tick":"0.01"}]}
```

These identifiers are synthetic examples. The first entry is the primary
instrument used by legacy command forms and top-level INFO fields. All IDs must
be unique after integer parsing; the list is immutable for this account.

```sh
pm-engine init-portfolio DIR CASH_MICROS PORTFOLIO.json IDENTITY.json CLOB.json
pm-engine reconcile-balances DIR TOKEN PROVIDERS.json
pm-engine check-authorizations DIR TOKEN PROVIDERS.json
pm-engine check-market DIR TOKEN SOURCE.json
pm-engine place-clob DIR CLOB.json INPUT.json
pm-engine info DIR
```

Both balance and authorization tracking must be bound and qualified before a
format-6 instrument can place an order. The order's `token` selects inventory,
tick and qualification; reservations still reduce the one cash/allowance pool.
`serve` with maintenance binds and polls every configured instrument. The same
service command places either leg and owns all durable sends. `info` adds an
`instruments` array and `portfolio_qualified`; its primary fields retain their
old meaning. There is still no automatic strategy dispatch in this service.

A latched balance pause uses the existing approval-reference rule, scoped to the
instrument that needs resuming. In a running service use
`pm-ctl resume-balances SOCKET SESSION REQUEST_ID APPROVAL_REF TOKEN`; with the
service stopped use `pm-engine resume-balances DIR TOKEN APPROVAL_REF`. Omitting
the token in either existing command form still selects the primary instrument.

Account format 6 is new; an older executable refuses it. Formats 1–5 keep their
original serialization and primary-instrument qualification semantics. Format-6
balance, authorization, market and book records require an `instrument` byte
array. Replay rejects a missing scope, a scope in an older format or an unknown
instrument before applying the record. Raw market bodies remain content-addressed
and are verified against the selected instrument's binding during recovery.

The immutable list is an initial authenticated portfolio, not dynamic live
market registration. Common strategy dispatch and live instrument registration/
rollover are subsequent integration work. Loopback evidence does not qualify a
funded production account. Build and process results are bound in
[the evidence manifest](evidence/multi-instrument/validation.json) and described
in [the validation notes](evidence/multi-instrument/README.md).
