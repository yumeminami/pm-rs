# Redacted protocol samples

Public, unauthenticated captures only. No Ireland log export. No
credentials. Arrays are trimmed to a representative prefix; `_trim`
or `*_total` records the original length. Third-party profile fields
(`name`, `pseudonym`, `bio`, `profile_image`,
`profile_image_optimized`, and the same names in camelCase) have been
stripped from every file under `protocol_samples/`. Each JSON file
sets `"redacted": true`.

Captured from the bot box (not Ireland) at the times recorded in each
file (Asia/Shanghai and UTC). Token used for CLOB book / price /
market samples:

`32338220190071351435772801779725302244575775216413325951443816017994629993401`

Condition:
`0xa467b14d51f01b957109d9cbb1d6c124fab2a089d52ed8f471d23c2812e743b7`

(an active public Gamma / CLOB market at capture time).

## Public REST

File: [`protocol_samples/public_rest.json`](protocol_samples/public_rest.json)

Capture: **2026-11-27 23:45:45 Asia/Shanghai** (2026-11-27T15:45:45Z)
for the CLOB / Gamma samples; Data API v2 was captured in the same
session immediately afterwards (same minute).

| Key | URL | Status | What the body shows |
|---|---|---|---|
| `clob_ok` | `GET https://clob.polymarket.com/ok` | 200 | short OK payload |
| `clob_time` | `GET /time` | 200 | server unix time |
| `clob_version` | `GET /version` | 200 | CLOB version string |
| `clob_book` | `GET /book?token_id=...` | 200 | `{market, asset_id, timestamp, hash, bids, asks, min_order_size, tick_size, neg_risk, last_trade_price}`; bids/asks trimmed to 3 |
| `clob_price_buy` / `clob_price_sell` | `GET /price?token_id=...&side=buy\|sell` | 200 | `{price: ...}` |
| `clob_midpoint` | `GET /midpoint?token_id=...` | 200 | `{mid: ...}` |
| `clob_spread` | `GET /spread?token_id=...` | 200 | `{spread: ...}` |
| `clob_tick_size` | `GET /tick-size?token_id=...` | 200 | `{minimum_tick_size: ...}` |
| `clob_neg_risk` | `GET /neg-risk?token_id=...` | 200 | `{neg_risk: bool}` |
| `clob_fee_rate` | `GET /fee-rate?token_id=...` | 200 | `{base_fee: ...}` or similar fee object |
| `clob_last_trade_price` | `GET /last-trade-price?token_id=...` | 200 | last trade price object |
| `clob_markets_by_token` | `GET /markets-by-token/{token_id}` | 200 | `{condition_id, primary_token_id, secondary_token_id}` |
| `clob_market_by_condition` | `GET /markets/{condition_id}` | 200 | market metadata including `tokens`, `minimum_tick_size`, `neg_risk`, `enable_order_book`, `end_date_iso`, `version` |
| `gamma_markets_one` | `GET https://gamma-api.polymarket.com/markets?closed=false&active=true&limit=1` | 200 | one Gamma market object (description/image dropped) |
| `gamma_market_by_id` | `GET https://gamma-api.polymarket.com/markets/559651` | 200 | same market by numeric id |
| `data_api_trades` | `GET https://data-api.polymarket.com/trades?limit=5` | **410** | v1 retired; body names `https://data-api.polymarket.com/v2/` and the docs URL. Retained as a migration sample. |
| `data_api_v2_trades` | `GET https://data-api.polymarket.com/v2/trades?limit=5` | 200 | `{data: [...], pagination: ...}` envelope, snake_case fields (`proxy_wallet`, `token_id`, `condition_id`, `size`, `price`, `timestamp`, `transaction_hash`, …). Trimmed to 3 rows. |
| `data_api_v2_positions` | `GET /v2/positions?user=<public proxy_wallet>&limit=5` | 200 | same envelope. The address was taken from a public v2 trade row, not from any of our wallets. |
| `data_api_v2_trades_by_user` | `GET /v2/trades?user=<same>&limit=3` | 200 | user-filtered trade feed |

## Public market WebSocket

File: [`protocol_samples/public_ws_market.json`](protocol_samples/public_ws_market.json)

- URL: `wss://ws-subscriptions-clob.polymarket.com/ws/market`
- Subscribe: `{"type":"market","assets_ids":[<token_id>]}`
- Capture: **2026-11-27 23:46 Asia/Shanghai** (see file timestamps)
- First message: a one-element list containing a book snapshot,
  `event_type= "book"`, fields
  `{market, asset_id, timestamp, hash, bids, asks, tick_size, event_type, last_trade_price}`.
  Bid/ask arrays trimmed to 3 levels (`bids_total=14`, `asks_total=137`).
- Second message in the capture window was a WebSocket empty/None
  frame after the snapshot (recorded as `null`). No user-channel
  (authenticated) messages were requested.

## Authenticated endpoint shapes (from source and docs only)

These were **not** called live. Shapes below come from
`py-clob-client-v2==1.0.2` (`py_clob_client_v2/endpoints.py`,
`headers/headers.py`, `order_utils/model/order_data_v2.py`,
`signing/hmac.py`). Label: **source, not captured**.

### Headers

L1 (EIP-712 ClobAuth, used to create/derive API keys),
`create_level_1_headers`:

```
POLY_ADDRESS, POLY_SIGNATURE, POLY_TIMESTAMP, POLY_NONCE
```

L2 (HMAC-SHA256 over `timestamp + method + path [+ body]`, body only
if present; `'` is rewritten to `"`), `create_level_2_headers`:

```
POLY_ADDRESS, POLY_SIGNATURE, POLY_TIMESTAMP, POLY_API_KEY, POLY_PASSPHRASE
```

Concrete L1/L2 header vectors (throwaway creds, fixed timestamp) are
in [`signing_hmac_vectors.json`](signing_hmac_vectors.json).

### Order submit (`POST /orders`, L2)

`order_to_json_v2` builds:

```json
{
  "order": {
    "salt": 0,
    "maker": "0x...",
    "signer": "0x...",
    "tokenId": "...",
    "makerAmount": "...",
    "takerAmount": "...",
    "side": "BUY",
    "expiration": "0",
    "signatureType": 0,
    "timestamp": "...",
    "metadata": "0x00...00",
    "builder": "0x00...00",
    "signature": "0x..."
  },
  "owner": "0x...",
  "orderType": "GTC",
  "deferExec": false,
  "postOnly": false
}
```

`orderType` is `GTC` / `FOK` / `GTD` / `FAK`. It is **not** in the
V2 EIP-712 struct (see the FOK envelope vector). Single-order
`POST /order` also exists (`endpoints.POST_ORDER`).

Expected success row, as parsed by the live-probe adapter
(`clob_adapter.py:923-925`): a list of one object with
`success=true`, `orderID` matching the signed hash, and `status`
mappable to `OPEN` (typically `LIVE`). Rejection and ambiguous
shapes are in [`order_state_table.md`](order_state_table.md).

### Exact lookup (`GET /data/order/{id}`, L2)

Path constant: `endpoints.GET_ORDER = "/data/order/"`. The live-probe
adapter treats:

- HTTP 200 + literal null or empty body → not found
- HTTP 404 → not found
- HTTP 200 + order object with `id`, `maker_address`, `status`,
  `asset_id`, `price`, `original_size`, `size_matched`, `side`,
  `order_type`, `market` → mapped venue state

A live authenticated confirmation of the 200-null behaviour is still
outstanding (plan §3.3, M2, needs approval). Do not infer it from
this public pack.

### Open orders and trades (L2)

- `GET /data/orders` (`ORDERS`) — paginated open orders
- `GET /data/trades` (`TRADES`) — paginated trades; live-probe reads
  `id`, `status`, `match_time`, `trader_side`, `taker_order_id` /
  `maker_orders[]`, `price`, `size`

### Cancel (L2)

- `DELETE /order` (`CANCEL`) with `OrderPayload(orderID=...)`
- `DELETE /orders` (`CANCEL_ORDERS`)
- `POST /cancel-all`, `POST /cancel-market-orders`

The live-probe adapter expects
`{ "canceled": ["0x..."], "not_canceled": { "0x...": "reason" } }`.
Closed-market cancel replies were not captured.

### Other L2 / L1 paths (constants only)

See `endpoints` in `signing_hmac_vectors.json` for the full list,
including `/auth/api-key` (L1 create), `/auth/derive-api-key`,
`/balance-allowance`, `/v1/heartbeats`, and the builder/RFQ routes.
No requests were sent to those paths in this work.
