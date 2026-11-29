# Authenticated market rollover

Design base `bad2bc0`, 2026-11-29. The required next behavior is one running
authenticated account discovering current/next BTC/ETH windows, admitting their
tokens, qualifying funds, replacing subscriptions and trading the next window.
Balances, reservations, inventories, order identities and execution history must
not reset when a window changes. Paper/live continue to use the shared policy,
OMS, risk and ledger; lifecycle market construction and HTTP workers should also
be reused where their contracts are identical.

Use the existing bounded public lifecycle parser and request allowlist. Persist
the original bounded discovery reply, receipt/queue times and concrete decisions
in the automation transaction. Admission validates window, identity, settlement
route, token uniqueness and account capacity before publishing either token.
An old identity cannot be rebound. Closure stays latched; old, unavailable or
conflicting metadata holds quoting. Public resolution is not a cash receipt.
This change must not manufacture redemption credits from a public result.

New instrument records start with zero inventory and no balance/authorization
qualification. The existing read worker enrolls and rotates over them; their
actual account-wide cash and allowance constraints remain shared. Replay performs
the same registration on a data-only preview, with no discovery, credentials or
send authority. A discovery-driven bootstrap records opening, strategy enrollment
and discovery together before returning an initialized account.

Keep policy quote deadlines separate from signed GTD expiry. Live LocalPolicy
requires GTD expiry at the actual market end plus 60 seconds and disallows new
maker sends inside its existing 125-second deadline. Apply those exact shared
market checks before Prepared and through the existing venue's final write gate.
Metadata and checked exchange-clock readiness are explicit prerequisites, not
inferred from a public book. V3 budget FOK remains held under the current profile.

Only active/future-window books occupy reader slots; retained workers keep their
generation and queue ownership when indices change. Commit the new binding set
before publishing readers, clear removed projections, and require fresh snapshots
for added readers. Restart pauses, invalidates session readiness and queries sent
orders before explicit resume. The sole engine owner commits all state; bounded
HTTP workers return data only.

Prove actual discovery, account registration, automatic qualification and signed
execution across windows with independent loopback protocol peers; also prove
old-window cancellation, unknown-order holds, no ID/fund reset, restart and offline
replay. Retention beyond the current resident bounds, authenticated redemptions,
full revival/quarantine, parameter deployment, long runs, Linux and remaining
release roots stay in the full project scope. Do not call rollover alone completion.


## Running the bounded cycle

Build `pm-engine` and `pm-ctl` with `--features auto-strategy`. Use the existing
strategy JSON schema with `markets: []`, a positive declared cash amount and
`optimistic: false`. Prepare a source JSON with the normal `version`, private
reference `credentials_file`, `reference` configuration, `markets: []`, and:

```json
{
  "cycle": {
    "gamma_origin": "https://gamma-api.polymarket.com",
    "data_origin": "https://data-api.polymarket.com",
    "market_endpoint": "wss://ws-subscriptions-clob.polymarket.com/ws/market",
    "quote_delay_s": 0,
    "quote_cutoff_s": 20,
    "settlement_delay_ms": 1000
  }
}
```

The cycle member above belongs inside the complete source JSON. Optional
`market_proxy` and `lifecycle_proxy` retain the existing bounded loopback CONNECT
contracts. `settlement_delay_ms` is retained in the shared policy but does not
authorize live redemption or credit balances.

```sh
pm-engine auto-cycle-init DIR STRATEGY.json SOURCES.json IDENTITY.json CLOB.json
pm-engine serve DIR SERVICE.json
```

Put the same source object in `SERVICE.json` as `strategy_sources`; keep its paths
relative to the service file. Normal authenticated transport and maintenance are
required. Initialization discovers each symbol's current market, validates route,
identity and policy, and commits genesis plus enrollment together. It does not
submit orders. The service starts paused, enrolls discovered instruments in the
existing balance/authorization worker, refreshes clock qualification and discovers
current/next markets every two seconds in rotation. Resume through the usual
`pm-ctl` command after inspecting qualification and startup query status.

Metadata is usable for at most 30 seconds and must be rediscovered after restart.
Clock checks run before dispatch; clock samples refresh every ten seconds and
before authenticated placement. Discovery HTTP work runs on one bounded worker;
existing clock/signing/placement calls and reader shutdown can block the owner up
to their timeouts. This is not a real-time latency guarantee. The one source
owner preserves matching reader queues when subscription indices change.

GTD wire expiry is market end + 60 seconds, independently of the policy's quote
cutoff. The existing market check prevents new maker orders within 125 seconds
of market end. Existing maker orders still follow normal quote/cancel rules.
Metadata identity, tick or minimum-size conflicts latch a hold; this version has
no in-place operator override of that identity. Missing or stale metadata only
removes quote authority; it cannot remove a sent order's financial hold.

## Acceptance and remaining scope

The fixture `scripts/smoke_automation_service.py --cycle` uses real clocks, public
synthetic keys, actual loopback HTTP/WebSocket protocols, and a separate pinned
SDK signature oracle. It includes bootstrap, source loss during qualification,
pause/cancellation uncertainty, SIGKILL recovery, receipt accounting, automatic
new-instrument enrollment and a real five-minute boundary. It checks that
next-window orders preserve the previous window's cash/inventory and that all
history resimulates offline without keys or network. See the retained evidence
under `docs/evidence/automation-cycle/` for actual outcomes and hashes. Release
passed the complete scenario. The original Debug run exceeded its 60-second
offline INFO deadline. The subsequent [recovery work](AUTOMATION_RECOVERY.md)
retained and profiled a 37 MB corpus, reduced redundant digest/summary work, and
passed a fresh complete Debug cycle under the same deadline. Its old-corpus
Debug timing margin is small; log growth and total recovery time still require
work. See [measurements and limitations](evidence/automation-recovery/README.md).
The subsequent [streaming recovery change](AUTHENTICATED_STREAMING_RECOVERY.md)
bounds raw-frame and automatic-repair buffers. It preserves the complete history
and existing holds. That slice did not yet reclaim authenticated history.

Resident limits remain 128 markets, 256 instruments and 512 orders. Subsequent
authenticated history work reclaims terminal orders and verified executions;
optional [market retirement](AUTHENTICATED_MARKET_RETIREMENT.md) now removes resolved,
reconciled empty markets from the registry and maintenance schedules, retaining
cold identities and shared cash. Reaching a limit with unresolved obligations still
holds new work. Journal size and recovery duration need sustained measurements;
this does not establish indefinite unattended operation. Public resolution does
not redeem shares or make pending capital spendable. The
[read-only receipt importer](AUTHENTICATED_REDEMPTION.md) supports complete external
Router redemptions for PositionManager holdings, with durable
[request/result scheduling](AUTOMATION_REDEMPTION.md) and verified cost release.
Additional required routes and actual external-tool integration remain open.
Production qualification, Linux deployment, sustained resource measurements and
full quarantine/revival remain outstanding.

Existing paper histories retain their older execution assumptions for replay
compatibility. Sharing the policy and account code does not establish realistic
fill calibration or parity of all live market qualification rules. A matching
explicit paper execution profile remains part of the full goal.

R12: admission, source identity replacement and the final send gate are one
observable behavior. The added code is split by ownership: pure lifecycle facts,
source workers, atomic bootstrap and engine dispatch. No new generic venue trait,
independent financial account or public-result settlement path was introduced.
