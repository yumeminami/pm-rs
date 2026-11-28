#!/usr/bin/env python3
"""Unmodified SDK market preparation/signing, offline public fixtures only."""
import hashlib
import inspect
import json
import socket
import sys
from dataclasses import asdict
from decimal import Decimal
from importlib.metadata import version
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

from eth_account import Account
from eth_account.messages import encode_typed_data
from eth_utils import keccak
from polymarket._internal import wallet
from polymarket._internal.actions.orders import market, context, math, typed_data
from polymarket._internal.actions.orders.market_data import MarketInfo, PlatformFeeInfo
from polymarket._internal.actions.orders.post import build_post_order_request
from polymarket._internal.actions.orders.types import UnsignedOrder
from polymarket._internal.environment import PRODUCTION_CONFIG
from polymarket.errors import UserInputError
from polymarket.models.clob.orders import SignedOrder

assert version("polymarket-client") == "0.20.1"
root = Path(__file__).resolve().parents[3]
baseline = json.loads((root / "docs/evidence/signing/v3_vectors.json").read_text())
token = baseline["rows"][0]["fields"]["tokenId"]
owner = baseline["rows"][0]["envelope"]["owner"]


def prepare(cash, price, tick, mode="eoa", kind="FAK"):
    key = "0x" + ("03" if mode == "session" else "02") * 32
    signer = Account.from_key(key)
    maker = signer.address.lower() if mode == "eoa" else "0x" + "ab" * 20
    metadata = MarketInfo(PlatformFeeInfo(Decimal(0), Decimal(1)), False, Decimal(tick), frozenset([token]))
    # Stub only external market facts. SDK arithmetic and all signing are unmodified.
    cache = SimpleNamespace(resolve_market=lambda *a, **k: metadata, fetch_current_market=lambda *a, **k: metadata)
    ctx = SimpleNamespace(environment_config=PRODUCTION_CONFIG, wallet=maker, signer=signer, order_metadata=cache)
    params = market.validate_market_order_params(asset_id=token, side="BUY", amount=cash,
        max_price=price, order_type=kind, builder_code="0x" + "bc" * 32)
    return market.prepare_market_order_draft_sync(ctx, params), key, signer, maker


rounding, orders = [], []
with patch.object(socket, "socket", side_effect=AssertionError("offline oracle")):
    for tick, price in [("0.1", "0.7"), ("0.01", "0.43"), ("0.001", "0.127"), ("0.0001", "0.0123")]:
        for cash in ["0.01", "0.02", "1", "2.20", "12345.67", "1000000000.34"]:
            row = dict(cash=cash, price=price, tick=tick)
            try:
                draft, *_ = prepare(cash, price, tick)
                row.update(accepted=True, maker=draft.offered_amount, taker=draft.requested_amount)
            except UserInputError:
                row.update(accepted=False)
            rounding.append(row)
    for mode in ("eoa", "owner", "session"):
        for kind in ("FAK", "FOK"):
            draft, key, signer, maker = prepare("2.20", "0.43", "0.01", mode, kind)
            assert draft.exchange_address.lower() == baseline["rows"][0]["exchange"]
            order = UnsignedOrder(chain_id=draft.chain_id, exchange_address=draft.exchange_address,
                protocol_version="3", expiration=0, builder=draft.builder_code,
                maker=maker, maker_amount=draft.offered_amount, metadata="0x" + "cd" * 32,
                order_type=kind, salt=1, side="BUY", signature_type=0 if mode == "eoa" else 3,
                signer=maker, taker_amount=draft.requested_amount, timestamp=1700000000000, token_id=token)
            message = typed_data.build_order_typed_data(order)
            inner = typed_data.build_order_signature(order, "0x" + bytes(signer.sign_typed_data(full_message=message).signature).hex())
            signature = wallet.wrap_deposit_wallet_signature(signer=signer.address, signer_type="SESSION_KEY", signature=inner) if mode == "session" else inner
            standard = message if mode == "eoa" else dict(types={k: v for k, v in message["types"].items() if k != "TypedDataSign"},
                primaryType="Order", domain=message["domain"], message=message["message"]["contents"])
            encoded = encode_typed_data(full_message=standard)
            values = {k: v for k, v in asdict(order).items() if k not in ("chain_id", "exchange_address", "protocol_version")}
            path, envelope = build_post_order_request(SignedOrder(**values, signature=signature), owner_api_key=owner)
            assert path == "/order"
            fields = dict(envelope["order"])
            del fields["signature"]
            fields.update(salt="1", side=0)
            orders.append(dict(mode=mode, kind=kind, private_key=key, authorizer=signer.address.lower(),
                exchange=str(draft.exchange_address).lower(), fields=fields, envelope=envelope,
                order_digest="0x" + keccak(b"\x19" + encoded.version + encoded.header + encoded.body).hex(),
                signature=signature, inner_signature=inner))

output = dict(client="polymarket-client==0.20.1", provenance="Offline official SDK; external metadata stub; no live acceptance evidence",
    sources={m.__name__: hashlib.sha256(Path(inspect.getfile(m)).read_bytes()).hexdigest() for m in [market, context, math, typed_data, wallet]},
    rounding=rounding, orders=orders)
Path(sys.argv[1]).write_text(json.dumps(output, indent=2) + "\n")
print(f"generated {len(rounding)} rounding cases and {len(orders)} signed orders")
