# M0 Python baseline evidence

This directory is the Helm · Operations M0 evidence pack for
`yumeminami/pm-rs`. It maps the M0 items in
`docs/RUST_REBUILD_PLAN.md` (v6.3) that this PR can deliver without
Ireland writes, restarts, real keys, or a live authenticated probe.

The plan does not prescribe filenames under `docs/evidence/`. Files
here follow the four-item brief (baseline pin, signing/HMAC vectors,
order-state table, redacted public protocol samples).

## Index against the plan

| Plan item | Where | Notes |
|---|---|---|
| §6 M0 item 5: export signing and HMAC vectors, salt range, and endpoint paths from Python 1.0.2 | [`signing_hmac_vectors.json`](signing_hmac_vectors.json), generator [`scripts/generate_signing_vectors.py`](scripts/generate_signing_vectors.py) | `py-clob-client-v2==1.0.2`. Throwaway keys only. Deterministic. Salt-generator range is documented in the JSON. Every path constant from `py_clob_client_v2.endpoints` is listed. |
| §6 M0 item 6: pin the Python baseline commit | [`python_baseline_pin.md`](python_baseline_pin.md) | Pins `yumeminami/polymarket` `origin/main` and PR #5 tip, plus read-only Ireland evidence. |
| §3.3 signature / HMAC byte-identity (needed before M1 `pm-sign`) | [`signing_hmac_vectors.json`](signing_hmac_vectors.json) | These are the Python-side fixtures. Rust `pm-sign` comparison is M1, not this PR. |
| §3.3 / §2.1 `GET /data/order/{hash}` HTTP 200 + literal `null` body | [`order_state_table.md`](order_state_table.md) (lesson) | Parser rule is in the live-probe adapter at PR #5 tip `fbfaab1`. No new live authenticated probe was run (needs user approval; M2 in the plan). |
| §3.3 closed-market cancel reply shape, to be written into `STATE_TABLE.md` | [`order_state_table.md`](order_state_table.md) and [`protocol_samples.md`](protocol_samples.md) | Documented from py-clob-client-v2 1.0.2 source only, not from a live cancel against a closed market. The design file `STATE_TABLE.md` is a separate design-PR deliverable and is not created here. |
| §3.3 market close / last-trade vs `endDate` distribution | — | Assigned to Sage · Research in the plan. Not in this PR. |
| Public CLOB / Gamma / Data API / market WS shapes | [`protocol_samples.md`](protocol_samples.md), [`protocol_samples/`](protocol_samples/) | Unauthenticated public endpoints only. No Ireland log export. |

## What this PR is not

- Not a merge of PR #5 into `yumeminami/polymarket`.
- Not a deploy, restart, or config change on Ireland (V8 remains frozen).
- Not a live authenticated query, not a new probe run, and not an
  export of Ireland logs.
- Not the design document `STATE_TABLE.md` (plan §6 PR-1).
- The vectors use throwaway keys generated in the script. They are
  not, and must not be treated as, owner keys.

## How the vectors were produced

1. A fresh isolated venv at `~/m0-vectors-venv` on rd001, not the
   shared Ireland or rd001 project venvs.
2. `pip install py-clob-client-v2==1.0.2`.
3. Codex (low reasoning) drafted `scripts/generate_signing_vectors.py`.
   The Codex sandbox cannot write on rd001, so the diff was applied
   with `git apply`.
4. The script was run twice; the two JSON outputs were identical.

After any `py-clob-client-v2` bump, regenerate the vectors with this
generator (same pinned inputs) and diff them against the committed
JSON. Do not bump the client pin without a reviewed digest/HMAC
diff.

## Signature notes

In `py-clob-client-v2` 1.0.2, V2 EIP-712 `Order` does **not** include
`expiration`. The field is absent from `CTF_EXCHANGE_V2_ORDER_STRUCT`
and from the message built by
`ExchangeOrderBuilderV2.build_order_typed_data`. It lives on the
`OrderV2` object and in the outer POST envelope only, so
`v2_buy_normal` and `v2_buy_normal_exp` share the same digest. V1
*does* sign `expiration` (`CTF_EXCHANGE_ORDER_STRUCT`).

The four `version=1` vectors (`v1_buy_normal_fee0`,
`v1_buy_normal_fee100`, `v1_sell_negrisk_exp`,
`v1_buy_normal_nonce7`) are **legacy** V1-exchange fixtures. Do not
use them as golden inputs for production V2 signing. They are marked
`"legacy": true` in the JSON.
