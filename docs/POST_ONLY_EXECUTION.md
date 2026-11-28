# Shared maker submission semantics

Design, 2026-11-29. Base `69fbaf2` has a concrete paper/live divergence:
paired makers call the matcher with post-only enabled, while the authenticated
wire builder always emits `postOnly:false` and the venue verifier refuses true.
The automatic shared paper/live owner remains unfinished. Fix this actual
submission boundary as part of that destination; do not describe it as a complete
live strategy adapter or relax production qualification.

The official [order instructions](https://docs.polymarket.com/trading/place-orders)
and [Python client](https://github.com/Polymarket/py-clob-client/blob/main/py_clob_client/client.py)
allow post-only resting orders and reject combining it with FAK/FOK. This project
continues to exclude GTC. Its supported post-only form is therefore GTD. A crossed
post-only quote must be refused, never silently converted to taker execution.

## Contract and ownership

The pure `pm-oms::Submission` value contains an existing `Intent` and
an explicit post-only flag. Construction rejects incompatible order types. The
paired maker, manual paper and authenticated order paths use this same value;
the matcher consumes it through a typed entry point. Existing matcher methods
remain checked compatibility wrappers. No new crate, dependency, queue, thread,
clock, key-loading path or send authority is introduced.

Authenticated input gains a boolean `post_only`, default false and omitted when
false so existing input serialization and journals remain unchanged. True is
accepted only for format-4/5 authenticated accounts; legacy mock transports have
no such enforcement contract. Risk economics and EIP-712 order hashing do not
change. The exact POST body, request hash and HMAC must contain the chosen flag.
The expected order, committed receipt and parsed outbound envelope must agree.
Paper never loads a key, and production sends remain unconditionally held.

## Persistence and recovery

Post-only is outside the signed order struct. A request hash alone cannot recover
its meaning from a redacted receipt: the signature/body is intentionally absent
from disk. The public Prepared receipt encodes that instruction explicitly.
False uses the original byte-identical `private=1` layout. True uses strict
`private=2` with `post_only=1`; its type must be GTD. Missing, duplicate, unknown,
noncanonical and incompatible fields are refused. Older binaries refuse the new
receipt/input; no silent reinterpretation or downgrade is allowed.

`PrivatePrepared::from_submission` binds the checked submission and reservation
to the exact in-memory request. Its existing constructor remains the false
compatibility path. Writer recovery retains intent/hash uniqueness across both
receipt versions. Engine replay compares the input flag with the receipt before
adopting the prepared order. Replay creates no POST permit. Lost replies remain
ambiguous and retain risk; a post-only refusal is not invented terminal/finality
evidence. Existing lookup/cancel/reconciliation rules remain in force.

## Evidence required

Validate GTD buy/sell acceptance and FAK/FOK refusal through the shared type and
both paper paths. Independently compare crossing/noncrossing paper outcomes and
authenticated loopback requests, including adverse book movement before arrival.
Verify that changing the flag leaves EIP-712 economics unchanged but changes
request bytes/HMAC; mismatched expected/receipt/envelope flags must fail before
socket I/O. Exercise malformed receipts, duplicate preparation after reopen,
mutated input/receipt replay, commit-before-send crash, lost response recovery,
old-binary prefix compatibility and refusal of new records. Preserve all existing
paired scenario digests and signing vectors. Validate default and optional
paper/stream builds without claiming actual venue acceptance or fill calibration.

## Use and reproduction

Set `"post_only":true` alongside `"order_type":"GTD"` in authenticated
`place-clob` input, including live-service Place control input. GTD expiration,
tick/lot, identity, risk, clock, STOP and production gates still apply. INFO
includes `post_only:true` for these orders; false remains omitted for old readers
and byte-compatible legacy results. Do not downgrade a journal containing
`private=2` records to an older executable: it will refuse to open it.

Run `scripts/ci.sh` for default checks and the independent local HTTP peer in
release and commit-before-POST fault modes. For a retained baseline comparison:

```sh
python3 scripts/smoke_post_only.py --binary target/release/pm-engine \
  --legacy-binary /path/to/69fbaf2/pm-engine --output /tmp/post-only.json
python3 scripts/smoke_v3.py --post-only --mode session
```

The first script checks exact public SDK order fields, HMAC over the chosen
flag, maker refusal versus ordinary taker behavior, missing and lost replies,
keyless recovery, redaction and refusal by the retained old reader. `--crash`
requires a binary built with `fault-injection` and kills after the durable
Prepared commit. The second script exercises GTD BUY and SELL through finalized
synthetic execution accounting, using the existing V3 oracle. Neither contacts
a real venue. The [validation record](evidence/post-only/README.md) distinguishes
these synthetic results from the unfinished automatic live strategy owner.
