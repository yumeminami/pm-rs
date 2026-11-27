# Order state table (Python baseline)

Pinned sources:

- live-probe: `yumeminami/polymarket@fbfaab16f9b1fa41137a2128de4c4acb075f4261`
  (PR #5 tip; also `/opt/live-probe/current`).
- Running Manager / `execution.py` / `livetrade.py`:
  `yumeminami/polymarket@7f2e451478aff4d66dfe4faa00c8e530625c798e`
  (Ireland `unified-20261125-r4`).
- Current `origin/main` engine (not deployed):
  `yumeminami/polymarket@203494de3a9bc29f1b77d5cdb28d19f5f572fd70`.

Line numbers below are against those SHAs. This is an evidence table
of what the Python code actually does. It is not the design file
`STATE_TABLE.md` called for in plan §6 PR-1.

## 1. live-probe (`fbfaab1`)

### 1.1 State vocabularies

Venue wire statuses are mapped in
`live_probe/clob_adapter.py:43-48`:

| Venue `status` (after stripping `ORDER_STATUS_`) | Adapter / ledger state |
|---|---|
| `LIVE`, `OPEN` | `OPEN` |
| `MATCHED`, `FILLED` | `FILLED` |
| `CANCELLED`, `CANCELED`, `CANCELED_MARKET_RESOLVED` | `CANCELED` |
| `REJECTED`, `INVALID` | `REJECTED` |

Ledger vocabulary, `live_probe/ledger.py:9-10`:

```
TERMINAL = {ABSENT, REJECTED, CANCELED, FILLED}
VENUE_STATES = TERMINAL | {OPEN}
```

`TrackedOrder` starts in `UNKNOWN` (`ledger.py:82`). `UNKNOWN` and
`NOT_FOUND` are **not** in `VENUE_STATES`. `validate_view`
(`ledger.py:34-35`) raises `ProbeError("unexpected venue order state")`
if a view with either of those states is applied to the in-run ledger.
That is the realrun4 halt: a lookup that could not be classified as a
venue state failed closed.

Trade (fill) statuses, `live_probe/exchange.py:6-7`:

```
PENDING_TRADE_STATES = {MATCHED, MINED, RETRYING, MATCHED_NOT_BROADCASTED}
TRADE_STATES         = PENDING ∪ {CONFIRMED, FAILED}
```

A late `FAILED` after a pending status is treated as a void
(`ledger.py:261-264`) and may allow a terminal state to change from
`CANCELED`/`FILLED` without being called a contradiction.

### 1.2 In-run ledger transitions

```mermaid
stateDiagram-v2
    [*] --> UNKNOWN: Ledger.add(intent)\nledger.py:219
    UNKNOWN --> OPEN: acknowledge(OPEN)\nledger.py:229-230
    UNKNOWN --> REJECTED: apply_readback(view=REJECTED)\nledger.py:296
    UNKNOWN --> FILLED: apply_readback
    UNKNOWN --> CANCELED: apply_readback
    OPEN --> OPEN: apply_readback / note_open_or_accepted
    OPEN --> FILLED: apply_readback
    OPEN --> CANCELED: apply_readback
    OPEN --> REJECTED: apply_readback\n(forbidden if already acknowledged present as OPEN + ABSENT)
    FILLED --> FILLED: unchanged terminal
    CANCELED --> CANCELED: unchanged terminal
    REJECTED --> REJECTED: unchanged terminal
    UNKNOWN --> ABSENT: apply_readback only if never acknowledged
    note right of UNKNOWN
        ABSENT is not a successful submit ack
        (ledger.py:225-226, probe.py:780-781).
        acknowledge(REJECTED) at ledger.py:227-228
        does not set order.state; the order
        stays UNKNOWN until apply_readback.
    end note
```

Important rules:

- `acknowledge` refuses `ABSENT` (`ledger.py:225-226`). A submit
  response must be acceptance (`OPEN`, or immediately `FILLED` /
  `CANCELED` if the adapter ever returned those) or `REJECTED`.
- `acknowledge(REJECTED)` at `ledger.py:227-228` only skips
  `note_open_or_accepted`. It does not assign `order.state`, so the
  tracked order stays `UNKNOWN`. The only assignment of `REJECTED`
  is `order.state = view.state` in `apply_readback` (`ledger.py:296`).
  A POST "rejected" body is not a terminal ledger state until
  readback. Verified at pinned SHA
  `fbfaab16f9b1fa41137a2128de4c4acb075f4261`.
- `apply_readback` copies `view.state` onto the tracked order
  (`ledger.py:294-296`) after `validate_readback`.
- An order that was `OPEN` or `acknowledged_present` cannot later be
  proved `ABSENT` (`ledger.py:259-260`).
- `ABSENT` or `REJECTED` plus any trade evidence is a hard error
  (`ledger.py:266-267`).
- A proven terminal state cannot change, except the voided-fill case
  above (`ledger.py:263-265`).
- Partial fills are not a separate ledger state. They are `OPEN` (or
  still `UNKNOWN` until ack) with `filled_micro > 0`. `FILLED` requires
  `filled_micro > 0` and a full match (`ledger.py:54-56`,
  `clob_adapter.py:1005-1006`).

### 1.3 Submit outcomes (`clob_adapter.submit_post_only`, `probe._submit`)

`submit_post_only` (`clob_adapter.py:834-934`) makes a single
`POST /orders` attempt. Outcomes:

| Outcome | Adapter result | Probe journal / ledger |
|---|---|---|
| HTTP 400 + collateral fields | `CollateralRejected` | journal `submit_collateral_rejected`; view `REJECTED`; halt `collateral_rejected` (`probe.py:783-790`) |
| HTTP 400 + classified rejection | `OrderView(..., "REJECTED")` | `acknowledge(REJECTED)` journals the view but leaves the ledger `UNKNOWN` until `apply_readback` (`ledger.py:296`) |
| Retryable non-acceptance (425/429/503, or classified body) **before or with** `NotAccepted` | `NotAccepted` | temporary `_nonacceptance[id] = OrderView(..., "ABSENT")` (`probe.py:801`); may retry; if backoff exhausted, returns `None` → probe reports `REJECTED` unless a storage fault makes it `UNKNOWN` (`probe.py:872-873`) |
| HTTP error after the wire permit, not classified as rejection / not-accepted | `AmbiguousSubmit` (`clob_adapter.py:884-891`) with sanitised `detail` (`cause`, `entered`, `http_status`, `body`) | journal `submit_unknown`; halt `ambiguous_submit`; return `"UNKNOWN"` (`probe.py:850-863`) |
| Any other exception after permit | `AmbiguousSubmit` (`clob_adapter.py:895-899`), `cause` = exception class | same `submit_unknown` path |
| Batch row `success=true` and `status` maps to `OPEN` with the expected `orderID` | `OrderView(..., "OPEN")` | `submit_response` + `acknowledge(OPEN)` |
| Documented post-only rejection envelope (success=true, empty ids, known error string) | rewritten to failure, then `REJECTED` (`clob_adapter.py:908-922`) | `REJECTED` |
| Any other response shape | `AmbiguousSubmit` `cause=ResponseShape` (`clob_adapter.py:928-934`) | `submit_unknown` / `UNKNOWN` |
| Journal cannot persist `submit_response` | — | return `"UNKNOWN"` (`probe.py:865-867`) |

`AmbiguousSubmit` means "the sole post attempt may have been
accepted" (`clob_adapter.py:141-146`). The in-run ledger keeps the
reservation in `UNKNOWN` and fail-closes. Cleanup / `probe_stop` must
then prove the order flat or never-existed.

realrun4 was an `AmbiguousSubmit` (no `submit_response`) followed by
"unexpected venue order state" on readback, because the exact lookup
could not be classified as a `VENUE_STATES` value. After `fbfaab1`, a
literal HTTP 200 null/empty body becomes `NOT_FOUND` and can feed the
never-existed proof; it still cannot be applied as a ledger venue
state.

### 1.4 Exact lookup (`get_order`) and the 200-null lesson

`_decode_wire_body` (`clob_adapter.py:456-463`) returns `None` only
for a literally empty body or `b"null"` with optional ASCII
whitespace. A JSON `null` produced any other way (`ValueError`), or
any other 200 payload, is not this case.

`get_order` (`clob_adapter.py:1144-1185`):

| Wire result | `OrderView.state` | `lookup_detail.outcome` |
|---|---|---|
| HTTP 200, body is literal null / empty | `NOT_FOUND` | `null_body` |
| HTTP 404 | `NOT_FOUND` | `http` + status 404 |
| Parsed row, same id, mapped `_ORDER_STATES` | that state (`OPEN` / `FILLED` / `CANCELED` / `REJECTED`) | `ok` |
| Parsed row, id mismatch | `UNKNOWN` | `mismatch` |
| Any other HTTP status | `UNKNOWN` | `http` |
| Other exceptions (including unparseable 200) | `UNKNOWN` | `exception` |
| HTTP 401 | re-raised `AuthenticationExpired` | `exception` |

Protocol comment at `exchange.py:101-102` still says "`NOT_FOUND` only
means this lookup returned 404". After `fbfaab1` it also means "200 +
literal null/empty body". The comment was not updated.

Source of the 200-null behaviour, as recorded in the rebuild plan
§2.1 / §3.3 and in the `fbfaab1` commit message: the Nautilus
client helper `send_get_optional` treats a 200 with a null body as
"not found". That is third-party source, not a live authenticated
measurement in this PR.

### 1.5 Never-existed (cleanup only, `cancel-own-orders`)

`runner.py:36-40`, `_never_existed` at `runner.py:476-551`. An order
may be treated as never-existed only when **all** of these hold:

1. The exact lookup is `NOT_FOUND` for the same id (`runner.py:539-541`,
   and the first-state gate at `runner.py:739`).
2. `N = 3` complete open-order page scans are empty (no items, no
   foreign ids, `cursor_complete`), with gaps of 5.1 s, spanning at
   least 10 s (`NEVER_EXISTED_READS/GAP/SPAN`).
3. A complete fills scan for the window contains no trades (and no
   foreign ids).
4. The market is closed, or at least 60 s have passed since submit
   (`_age_or_closed`, `runner.py:461-464`).
5. No journal / recovery / lookup-detail evidence shows the order was
   ever accepted (`_lookup_accepted`, `runner.py:530-531`; positives
   accumulated from open/trade pages). A later positive observation
   demotes the order out of the set (`runner.py:864-868`).

If any gate fails, the order stays unverified and a scoped cancel is
attempted. This path is **not** used to resolve an in-run
`UNKNOWN` reservation into `ABSENT`.

### 1.6 Cancel

`clob_adapter.cancel` (`clob_adapter.py:942-944`) posts
`OrderPayload(orderID=...)` through the SDK cancel helper and expects
`{canceled: [...], not_canceled: {...}}` (`clob_adapter.py:949-957`).
A parse failure is swallowed into a generic exception path (not a
ledger state of its own). The probe journals `cancel_attempt`
(`probe.py:876-878`). There is no `CANCEL_REQUESTED` ledger state in
live-probe; presence is determined by subsequent open-order and
exact-lookup evidence.

Closed-market cancel reply: not captured live. The adapter accepts
the same `{canceled, not_canceled}` shape regardless of market
status. A closed-market reply that does not match that shape would
fail parsing and would not, by itself, prove cancellation.

## 2. Running Manager (`7f2e451` / Ireland r4)

`execution.py` `PolymarketBroker` is a thin wrapper around
`/opt/poly-maker/livetrade.py` (same SHA as `7f2e451:livetrade.py`).

There is no explicit enum. In-memory `self.orders[oid]` exists or it
does not. Exec-log / poll use venue strings.

```mermaid
stateDiagram-v2
    [*] --> accepted: submit() stores oid\nand logs status=accepted\nexecution.py:295-304
    accepted --> partial: poll() size_matched increased\nlogs fill, stays in self.orders
    accepted --> gone: poll sees FILLED/CANCELED/CANCELLED\nexecution.py:395-396
    partial --> gone: same terminal set
    accepted --> canceled_log: cancel() pops immediately\nlogs status=canceled\nexecution.py:410-419
```

Behaviours that the later `main` tree deliberately changed:

| Topic | r4 `7f2e451` (`execution.py`) | Risk |
|---|---|---|
| Submit exception | `except Exception: return None` (`:277-278`) | Caller may think nothing was sent. |
| Missing `orderID` | `recover_order(client, token, side, price)` (`:279-281`) | Ownership inferred by price/token, not by a prepared id. |
| `get_order` error during poll | `continue` (`:369-371`) | Order is skipped for that tick; loop still looks healthy. |
| Cancel | `self.orders.pop` then `cancel_orders` (`:410-419`); log `status="canceled"` | A timeout is treated as canceled; reservation is dropped. |
| Recognised terminal | `FILLED`, `CANCELED`, `CANCELLED` only (`:395`) | `LIVE` / `MATCHED` stay in `self.orders` (partial via `size_matched`). |
| `MATCHED` | not treated as terminal | Cumulative `size_matched` can still produce fills. |

PaperBroker (same file) uses exec-log statuses `open`, `filled_taker`,
`taker`, `maker`, `canceled`. Those are paper-sim events, not CLOB
wire states.

## 3. `origin/main` Manager (`203494d`, not deployed)

`execution.py` here is the fail-closed evolution of the r4 broker.
Ireland is **not** running this code. It is recorded because it is
the current main-engine source a Rust port should not ignore.

```mermaid
stateDiagram-v2
    [*] --> reserved: begin_submission / trial.reserve\nbefore the first network call
    reserved --> prepared: prepare_submission + durable oid
    prepared --> submission_uncertain: record stored, POST not confirmed\nexecution.py:408-409
    submission_uncertain --> accepted: POST receipt id matches prepared oid\nexecution.py:421-424
    submission_uncertain --> quarantined: POST exception, receipt mismatch,\nor unresolved_submissions()
    accepted --> cancel_requested: cancel() checkpoints flag,\nkeeps the order\nexecution.py:723-732
    cancel_requested --> gone: poll sees FILLED/CANCELED/CANCELLED
    accepted --> partial: poll size_matched delta
    accepted --> gone: terminal snapshot
    partial --> gone: terminal snapshot
```

Notable rules, with line refs at `203494d`:

- "Never infer ownership by matching price/token after an ambiguous
  submit" (`execution.py:390-391`). `recover_order` is gone from this
  `submit`.
- A prepared identity is journaled *before* POST (`:407-409`).
  `submission_uncertain=True` until the receipt id equals the prepared
  oid (`:421-424`) or a later exact `get_order` snapshot confirms it
  (`:642-657`).
- Recognised venue statuses for a prepared lookup are
  `LIVE`, `MATCHED`, `FILLED`, `CANCELED`, `CANCELLED` (`:494-495`).
  Terminal for dropping the in-memory order remains
  `FILLED` / `CANCELED` / `CANCELLED` (`:658`).
- `cancel` does not pop the order. It sets `cancel_requested=True`,
  checkpoints, and on exception logs "cancel outcome unknown ...
  retaining order" (`:723-737`). The exec-log status is
  `cancel_requested` (`:744`), not `canceled`.
- `get_order` failure records a reconciliation error, quarantines the
  strategy, and if the submit is still uncertain, journals
  `GET_exception` (`:633-639`). The loop does not pretend to be
  healthy.
- Unresolved submissions block new submits (`:363-364`).

## 4. Lessons for the Rust OMS

1. **HTTP 200 + literal `null`/empty body is a not-found candidate,
   not `Unknown` and not a crash.** Only the literal forms in
   `_decode_wire_body`. Any other unparseable 200 stays `Unknown`.
   Nautilus `send_get_optional` is the third-party source; a live
   authenticated confirmation is still an M2 measurement (plan §3.3).
2. **`NOT_FOUND` is not a ledger venue state.** The never-existed
   proof is a cleanup predicate with independent gates (empty open
   book × 3 over ≥ 10 s, no trades, market closed or ≥ 60 s, no
   acceptance evidence). Realrun4 failed because a lookup exception
   was pushed into the in-run path as "unexpected venue order state".
3. **`AmbiguousSubmit` is first-class.** A lost or unclassifiable POST
   must reserve and quarantine, not recover by price/token (r4 does
   the latter; `main` and live-probe do not).
4. **Cancel ack is not terminal.** `main` and live-probe keep
   reserving until a terminal snapshot or a complete never-existed
   proof. r4 logs `canceled` and drops the reservation immediately.
5. **`MATCHED` on the order object is not the same as a fill.** The
   adapter collapses venue `MATCHED` → ledger `FILLED` for *orders*,
   while trade rows have their own pending set (`MATCHED`, `MINED`,
   `RETRYING`, …). A Rust state table should keep those layers apart
   (this is also why plan §2.1 spends time on FAILED / revival).
6. The deployed engine (`7f2e451`) and current `main` (`203494d`)
   disagree on (3) and (4). A port that "matches Python" needs to say
   which tree it is matching. The live-probe at `fbfaab1` is the
   stricter, tested cleanup path.
