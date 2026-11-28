# Public resolution compatibility

Design, 2026-11-29. Scope: condition-result parsing for paired paper accounts.
No live finality or redemption authority changes.

## Observed defect and contract

Public `GET /v2/resolutions?condition=...` now succeeds from this host. The response
for `btc-updown-5m-1795879800` omits `market_type`; it reports `[0,1000000]`, block
98116434 and resolution time 2026-11-28T15:35:30Z, after the market's 15:35:00Z end.
The original parser rejects this row because it requires an explicit `BINARY`.
The official [resolution schema](https://docs.polymarket.com/api-reference/markets/get-resolution-state)
makes `market_type` optional and nullable. Its absence alone does not prove a
non-binary market, but neither does an array of two payouts prove supported routing.

Cycle policy 2 accepts omitted/null `market_type` only for a previously validated
Gamma standard CTF market with two distinct, nonzero instruments and Up/Down labels.
An explicit type must still be `BINARY`. Other routes retain the explicit-type
requirement: normalized PositionManager metadata currently does not retain the
original negative-risk flag. This change must not infer that missing information.
Condition equality, `status=resolved`, `resolution_source=reported`, exactly two
integer payouts in [0,1000000] summing to 1000000, positive block, nonzero transaction,
decimal log index and valid resolution time all remain mandatory. The owner still
checks expiry <= resolution <= receipt, freshness and prior payout conflicts.
Closed flags, outcome prices and reference prices never authorize settlement.

## Replay and upgrade

Keep `parse_resolution` and policy 1 semantics unchanged. Add a metadata-bound
parser used by policy 2 for both resident and archived markets. Raw response bytes
continue to be journaled; no extra network read or time source enters the reducer.

The service starts new cycles with policy 2. For an existing policy 1 account it
commits `CycleStart` with otherwise identical policy fields and version 2. This is
the only allowed policy change. It retains the account, history, halt state,
and all accepted/rejected old observations; it neither retries nor reparses old
response bytes. Normal clock-driven advancement of already accepted payouts still
applies, as it does on every input. A subsequent observed reply uses the new parser. A downgrade or
any simultaneous configuration change is rejected. Identical policy retries remain
idempotent. The policy version already participates in the state digest, and old
readers reject version 2 at this input, so another record schema is unnecessary.
Restart/control barriers and payout model delay stay unchanged.

Changing the original parser globally was rejected: an old rejected response could
become a payout during recovery, violating both accounting and recorded digests.
Adding a separate compatibility boolean was rejected because the existing policy
version already supplies an explicit, durable interpretation boundary.

## Validation and resource bounds

No dependencies, core types, thread ownership, queues, TLS or request deadlines
change. Parsing remains bounded by the existing 128 KiB response limit. Metadata
comes from validated admission or verified journal/archive reconstruction, not
untrusted caller claims about routing. Unknown explicit types and unsupported
missing-type routes fail closed.

The first real Rust probe failed to connect directly. Independent direct curl
requests to both public origins timed out; ordinary curl used the configured
credential-free `http://127.0.0.1:7890` proxy. Extend lifecycle transport with an
optional, explicit `lifecycle_proxy` in the service sources. Reuse the existing
bounded CONNECT implementation, now also compiled without market-stream features.
Only numeric loopback HTTP proxies without credentials, query or fragment are
accepted, and only for both fixed public HTTPS origins. CONNECT exposes the fixed
host:443. Invalid explicit ports are rejected instead of silently selecting a
default port (the URI library returns `None` for both absent and invalid ports).
The tunnel then uses the existing certificate/hostname verification for every HTTP
request and response. The combined call retains the three-second deadline, with
two seconds for connection/CONNECT. No environment proxy is read. Direct mode is
unchanged. Failed/refused/stalled CONNECT becomes the existing transport fault.
Redirects and fallback to plaintext remain unsupported. This is transport routing,
like `market_proxy`, not a change of data authority; it does not change the durable
policy or replay. Validate it before starting the service or committing inputs.

Capture actual public replies with the same Rust `LifecycleClient` as the running
service; a standalone read-only example takes only an exact market slug and uses
the fixed public origins and an optional explicit loopback proxy. Do not preserve
cookies or credentials. Record local
receipt time, status, raw body and hashes. It performs two bounded GETs and no
account, signing, order or redemption operations.

Test absent/null/present types, malformed/provenance/identity/payout cases, both
outcome orders and unsupported routes. Prove a real previously captured discovery
plus a new public result can settle synthetic paper inventory exactly once. Verify
old-binary rejection, new recovery/resimulation of an old rejected prefix, explicit
upgrade, and post-upgrade recovery. Exercise archived-result conflicts under the
new parser. Existing policy 1 golden reports must stay identical. Local streaming
peers omit the field too, so service startup, migration and crash recovery exercise
the actual compatible shape. Real fills and long-duration feeds remain separate
qualifications; this evidence does not establish profitability.
