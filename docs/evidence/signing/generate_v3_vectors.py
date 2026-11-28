#!/usr/bin/env python3
"""Official SDK V3 oracle, public fixture keys, sockets disabled throughout."""
import hashlib
import inspect
import json
import socket
import sys
from dataclasses import asdict
from importlib.metadata import version
from pathlib import Path
from unittest.mock import patch

from eth_account import Account
from eth_account.messages import encode_typed_data
from eth_utils import keccak
from polymarket._internal import wallet
from polymarket._internal.actions.orders import typed_data
from polymarket._internal.actions.orders.post import build_post_order_request
from polymarket._internal.actions.orders.types import UnsignedOrder
from polymarket.models.clob.orders import SignedOrder

assert version("polymarket-client") == "0.20.1"
ROOT = Path(__file__).resolve().parents[3]
baseline = json.loads((ROOT / "docs/evidence/signing/session_vectors.json").read_text())
for module, field in [(wallet, "wallet_source_sha256"), (typed_data, "typed_data_source_sha256")]:
    assert hashlib.sha256(Path(inspect.getfile(module)).read_bytes()).hexdigest() == baseline[field]
EXCHANGE = "0xe3333700ca9d93003f00f0f71f8515005f6c00aa"
TOKEN = json.loads((ROOT / "fixtures/market_position_5m.json").read_text())["positionIds"][0]
OWNER = json.loads((ROOT / "fixtures/discovery_auth.json").read_text())["credentials"]["api_key"]
rows = []


def add(mode, side, kind, index=0):
    key = "0x" + ("03" if mode == "session" else "02") * 32
    signer = Account.from_key(key)
    maker = signer.address.lower() if mode == "eoa" else "0x" + "ab" * 20
    making, taking = (2_200_000, 5_000_000) if side == "BUY" else (5_000_000, 2_200_000)
    salt, timestamp, token = 123456789012345, 1700000000000, TOKEN
    metadata, builder = "0x" + "cd" * 32, "0x" + "bc" * 32
    block = None
    if kind == "wide":
        salt, timestamp, token = 2**256 - 1, 2**128 + 17, str(2**256 - 19)
        making, taking = 2**128 + 51, 2**255 + 79
    elif kind == "challenge":
        block = dict(height=99 + index, hash=[3 + index] * 32, timestamp=1000 + index)
        salt, timestamp = int.from_bytes(bytes(block["hash"]), "big"), index + 1
        making = taking = 0
        metadata = "0x" + hashlib.sha256(b"pm-rs-zero-amount-authorization-v1").hexdigest()
        builder = "0x" + "00" * 32
    elif kind == "smoke":
        salt = 1 if side == "BUY" else 2
    order = UnsignedOrder(chain_id=137, exchange_address=EXCHANGE, protocol_version="3",
        expiration=2000000000, builder=builder, maker=maker, maker_amount=making,
        metadata=metadata, order_type="GTD", salt=salt, side=side,
        signature_type=0 if mode == "eoa" else 3, signer=maker,
        taker_amount=taking, timestamp=timestamp, token_id=token)
    message = typed_data.build_order_typed_data(order)
    inner = typed_data.build_order_signature(order, "0x" + bytes(signer.sign_typed_data(full_message=message).signature).hex())
    signature = wallet.wrap_deposit_wallet_signature(signer=signer.address, signer_type="SESSION_KEY", signature=inner) if mode == "session" else inner
    standard = dict(message)
    if mode != "eoa":
        standard = dict(types={k: v for k, v in message["types"].items() if k != "TypedDataSign"},
                        primaryType="Order", domain=message["domain"], message=message["message"]["contents"])
    encoded = encode_typed_data(full_message=standard)
    signed_values = {k: v for k, v in asdict(order).items() if k not in ("chain_id", "exchange_address", "protocol_version")}
    path, payload = build_post_order_request(SignedOrder(**signed_values, signature=signature), owner_api_key=OWNER)
    assert path == "/order"
    fields = dict(payload["order"])
    del fields["signature"]
    fields.update(salt=str(salt), side=0 if side == "BUY" else 1)
    rows.append(dict(name=f"{mode}_{side.lower()}_{kind}_{index}", mode=mode, kind=kind,
        private_key=key, authorizer=signer.address.lower(), exchange=EXCHANGE, fields=fields,
        block=block, generation=index + 1 if kind == "challenge" else None,
        domain_separator="0x" + encoded.header.hex(), struct_hash="0x" + encoded.body.hex(),
        order_digest="0x" + keccak(b"\x19" + encoded.version + encoded.header + encoded.body).hex(),
        signature=signature, inner_signature=inner, envelope=payload))


with patch.object(socket, "socket", side_effect=AssertionError("offline oracle")):
    for mode in ("eoa", "owner", "session"):
        for side in ("BUY", "SELL"):
            for kind in ("ordinary", "wide", "smoke"):
                add(mode, side, kind)
        for index in range(3):
            add(mode, "BUY", "challenge", index)

output = dict(provenance="Unmodified official SDK; public synthetic data; no live acceptance evidence",
    client="polymarket-client==0.20.1", wallet_source_sha256=baseline["wallet_source_sha256"],
    typed_data_source_sha256=baseline["typed_data_source_sha256"],
    versions={n: version(n) for n in ("eth-account", "eth-abi", "eth-utils")}, rows=rows)
Path(sys.argv[1]).write_text(json.dumps(output, indent=2) + "\n")
print(f"generated {len(rows)} V3 SDK signatures and envelopes")
