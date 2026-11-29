# Authenticated lifecycle evidence

Base: `bad2bc0`. This change connects public current/next-market discovery,
atomic account bootstrap/admission, automatic qualification and book replacement
to the existing authenticated strategy owner. It separates quote cutoff from GTD
wire expiry and retains the existing OMS and actual-write market checks.

## Observed outcomes

- Release engine: 151 tests passed. Four new cases cover registration without
  cash/hold reset, credential-free replay, invalid/stale/conflicting discovery,
  closure/restart fences and the qualified maker deadline.
- Full default `scripts/ci.sh` passed: 556 pass occurrences and two configured
  skips across its invocations, not 556 unique tests. All-feature and minimal
  `auto-strategy` Clippy passed with warnings denied.
- Release process scenario passed a real five-minute boundary. Ten maker POSTs
  were independently verified by the pinned SDK, with no duplicate identity.
  Four finalized receipt allocations booked 800,000 gross cash and 4,000 fees:
  cash ended at 9,196,000; the old market retained 1,000,000 shares per outcome.
  Both new-window orders used market-end-plus-60 expiry and shared the same
  account. Pausing retained 816,384 for the unconfirmed new pair until evidence.
- The fixture rejected a conflicting bootstrap before any PMJ account record;
  initial and dynamically discovered instruments qualified through maintenance.
  It checked source loss before Prepared, paused restart without resending,
  credential deletion, exact offline resimulation and old-reader rejection.
- Debug completed the running scenario through rollover, financial assertions
  and shutdown, but offline `info` exceeded 60 seconds. Its complete scenario
  is **not passed**, and offline resimulation was not reached. The fixture's
  temporary account was deleted on failure; no claim about its eventual replay
  result or exact log size is made. Release's successful replay does not resolve
  this recovery-performance limitation.
- Static continuous execution still passed. Recorded-input compatibility passed
  three SIGKILL boundaries and exact prior-reader comparison. Six paper scenarios
  and twelve cross-reader checks passed; the paper lifecycle worker also passed
  its independent crash/payout/offline recovery scenario with the prior reader.
  Rebuilding from the final production source reproduced both tested binaries.

## Failed trials and corrections

The first cycle assertion expected exactly 816,384 immediately after startup
queries and DELETEs. `restart-scan-diagnostic.json` shows 816,384 before the kill
and 1,224,576 during restart: the additional 408,192 belonged to an older canceled
order with an unfinished discovery cursor. Both current orders kept their full
holds. `OrderData::discovery` and `OrderRisk::hold` deliberately reserve that
uncertainty. This was an incorrect fixture barrier, not evidence of lost funds.
The static fixture hit the same asynchronous boundary. The final fixture checks
each current order's hold, allows additional conservative holds while old scans
are unfinished, and then waits for their completion before comparing totals.
No engine financial gate was weakened.

The initial short-run RPC fixture also froze finalized block time, unsuitable
for crossing a five-minute window under the existing freshness policy. The cycle
fixture now advances distinct finalized blocks with immutable hashes/timestamps,
while retaining both execution anchors and exact per-block balances. Its cancel
count is relative to the actual preceding count: a filled order need not receive
another DELETE. Intermediate runs stopped during fixture development are not
counted as accepted.

Both subsequent cycle trials reached the next-window resume command but the
fixture supplied prose with spaces as an approval ID. The existing client rejected
it with `invalid control request`. The final fixture uses `fixture-next-window`.
These failed logs are retained. Patch files reconstruct relevant preliminary
fixtures from the final script; the earliest one was reconstructed from the
recorded edits. Their hashes and the final fixture hash are retained separately.

The final debug timeout is a remaining limitation, not another fixture-barrier
correction. Its 60-second deadline was already longer than the 20-second default
used by short histories. Do not count a future timeout increase as a performance
fix. The previous turn's unresolved recorded-CLI preliminary timing failure is
also not declared fixed by this change.

## Scope and reproduction

See `validation.json` for commands, binary/source hashes and artifact hashes.
All credentials, keys, reference data and chain/CLOB peers were synthetic and
local. Production placement remains held. No Linux run, sustained production
qualification, exchange acceptance, external audit or profitability is shown.
Authenticated order/market retirement, bounded log recovery, realistic paper
execution calibration, full quarantine/revival and redemption remain in scope.
