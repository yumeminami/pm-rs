#!/usr/bin/env python3
"""Unmodified official SDK signs and wraps public session fixtures offline."""
import hashlib
import inspect
import json
import socket
import sys
from importlib.metadata import version
from pathlib import Path
from unittest.mock import patch

from eth_account import Account
from eth_utils import keccak
from polymarket._internal.actions.orders import typed_data
from polymarket._internal.actions.orders.types import UnsignedOrder
from polymarket._internal import wallet

assert version("polymarket-client") == "0.20.1"
assert hashlib.sha256(Path(inspect.getfile(wallet)).read_bytes()).hexdigest() == "a18ee84f3614970e654325b9f5394b21df1188ecb7849c00f00d946501436f26"
ROOT = Path(__file__).resolve().parents[3]
owner_vectors = json.loads((ROOT / "docs/evidence/signing/identity_vectors.json").read_text())
challenge_vectors = json.loads((ROOT / "docs/evidence/signing/authorization_vectors.json").read_text())
KEY = "0x" + "03" * 32  # Public fixture session key; NEVER fund it.
session = Account.from_key(KEY)
owner = Account.from_key(owner_vectors["private_key"])
rows = []

def add(name, exchange, fields, old_signature=None, kind="order", block=None, generation=None):
    order = UnsignedOrder(chain_id=137, exchange_address=exchange, expiration=int(fields["expiration"]),
        builder=fields["builder"], maker=fields["maker"], maker_amount=int(fields["makerAmount"]),
        metadata=fields["metadata"], order_type="GTD", salt=int(fields["salt"]),
        side="BUY" if fields["side"] == 0 else "SELL", signature_type=3,
        signer=fields["signer"], taker_amount=int(fields["takerAmount"]), timestamp=int(fields["timestamp"]),
        token_id=fields["tokenId"], protocol_version="2")
    message = typed_data.build_order_typed_data(order)
    if old_signature is not None:
        expected_inner = typed_data.build_order_signature(order, "0x" + bytes(owner.sign_typed_data(full_message=message).signature).hex())
        assert expected_inner == old_signature, "official SDK changed the existing owner envelope"
    ecdsa = "0x" + bytes(session.sign_typed_data(full_message=message).signature).hex()
    inner = typed_data.build_order_signature(order, ecdsa)
    signature = wallet.wrap_deposit_wallet_signature(signer=session.address, signer_type="SESSION_KEY", signature=inner)
    assert wallet.wrap_deposit_wallet_signature(signer=session.address, signer_type="OWNER", signature=inner) == inner
    raw = bytes.fromhex(inner[2:])
    assert len(raw) == 317 and len(bytes.fromhex(signature[2:])) == 480
    rows.append(dict(name=name, kind=kind, exchange=exchange.lower(), fields=fields,
        block=block, generation=generation, inner_signature=inner, signature=signature,
        order_digest="0x" + keccak(b"\x19\x01" + raw[65:97] + raw[97:129]).hex()))

with patch.object(socket, "socket", side_effect=AssertionError("oracle must remain offline")):
    for row in owner_vectors["orders"]:
        add(row["name"], row["exchange"], row["fields"], row["signature"])
    for row in challenge_vectors["rows"]:
        if row["kind"] != 3:
            continue
        add("challenge_" + str(len(rows)), row["exchange"], row["fields"], row["signature"],
            kind="challenge", block=row["block"], generation=row["generation"])
    example = json.loads((ROOT / "examples/loopback-buy.json").read_text())
    original = next(row for row in owner_vectors["orders"] if row["name"] == "ordinary_neg_buy")
    fields = dict(original["fields"], salt=str(example["salt"]), timestamp=str(example["timestamp_ms"]),
        expiration=str(example["expiration"]))
    assert example["token"] == fields["tokenId"] and example["price"] == "0.44" and example["size"] == "5"
    add("release_smoke", original["exchange"], fields)

output = dict(provenance="Public synthetic session key; unmodified SDK functions; no RPC or on-chain authorization evidence",
    client="polymarket-client==0.20.1", wallet_source_sha256=hashlib.sha256(Path(inspect.getfile(wallet)).read_bytes()).hexdigest(),
    typed_data_source_sha256=hashlib.sha256(Path(inspect.getfile(typed_data)).read_bytes()).hexdigest(),
    versions={name: version(name) for name in ("eth-account", "eth-abi", "eth-utils")},
    private_key=KEY, authorizer=session.address.lower(), rows=rows)
Path(sys.argv[1]).write_text(json.dumps(output, indent=2) + "\n")
print(f"generated {len(rows)} official SDK session signatures")
