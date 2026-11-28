#!/usr/bin/env python3
"""Format-5 and authorization-v2 golden; public SDK signatures, synthetic RPC."""
import copy
import hashlib
import json
import socket
from importlib.metadata import version
from pathlib import Path
from unittest.mock import patch
from eth_account import Account
from eth_utils import keccak
from polymarket._internal.actions.orders import typed_data
from polymarket._internal.actions.orders.types import UnsignedOrder
from polymarket._internal.wallet import wrap_deposit_wallet_signature

assert version("polymarket-client") == "0.20.1"
root = Path(__file__).resolve().parents[1]
old = json.loads((root / "fixtures/authorizations_v1.json").read_text())
context = copy.deepcopy(old["records"][1]["record"]["authorization"]["context"])
context.update(maker=[0xab] * 20, signature_type=3, wallet_signer="session_key")
exchange = "0x" + bytes(context["exchange"]).hex()
maker = "0x" + "ab" * 20
metadata = "0x" + hashlib.sha256(b"pm-rs-zero-amount-authorization-v1").hexdigest()
order = UnsignedOrder(chain_id=137, exchange_address=exchange, expiration=0,
    builder="0x" + "00" * 32, maker=maker, maker_amount=0, metadata=metadata,
    order_type="GTD", salt=int("03" * 32, 16), side="BUY", signature_type=3,
    signer=maker, taker_amount=0, timestamp=1, token_id="1234", protocol_version="2")
with patch.object(socket, "socket", side_effect=AssertionError("offline fixture only")):
    session = Account.from_key("0x" + "01" * 32)  # Public fixture key, never fund.
    assert list(bytes.fromhex(session.address[2:])) == context["signer"]
    signature = session.sign_typed_data(full_message=typed_data.build_order_typed_data(order)).signature
    inner = typed_data.build_order_signature(order, "0x" + bytes(signature).hex())
    wrapped = wrap_deposit_wallet_signature(signer=session.address, signer_type="SESSION_KEY", signature=inner)
raw = bytes.fromhex(inner[2:])
receipt = dict(context=context, digest=list(keccak(b"\x19\x01" + raw[65:97] + raw[97:129])),
    signature_sha256=list(hashlib.sha256(bytes.fromhex(wrapped[2:])).digest()), signature_len=480)
binding = copy.deepcopy(old["records"][0]["record"]["authorization"]["binding"])
binding.update(version=2, config_sha256=[45] * 32)
rows = copy.deepcopy(old["records"])
for row in rows:
    event, decision = row["record"]["authorization"], row["record"]["decision"]
    decision["binding"] = binding
    if decision["pending"] is not None:
        decision["pending"] = context
    if decision["completed"] is not None:
        decision["completed"]["context"] = context
    if event["event"] == "Bind":
        event["binding"] = binding
    elif event["event"] == "Begin":
        event["context"] = context
    elif event["event"] == "Round":
        evidence = event["evidence"]
        evidence["challenge"] = receipt
        for provider in binding["balances"]["providers"]:
            for call_id, selected in ((2, dict(value="Code", length=2, sha256=list(hashlib.sha256(b"\x60\x00").digest()))),
                (3, dict(value="Word", word=list(bytes.fromhex("1626ba7e" + "00" * 28))))):
                evidence["observations"].append(dict(provider=provider, id=call_id,
                    proof=dict(length=100, sha256=[1] * 32), selected=selected))
identity = dict(protocol_version=2, chain_id=137, exchange=context["exchange"], signature_type=3,
    wallet_signer="session_key", maker=context["maker"], signer=context["signer"], builder=[0]*32, metadata=[0]*32)
opening = dict(version=5, cash=10000000, token="1234", tick="0.01", identity=identity,
    clob=dict(origin="http://127.0.0.1:9", owner_sha256=list(hashlib.sha256(b"test-owner").digest())))
balances = json.loads((root / "fixtures/balances_v1.json").read_text())["records"]
for record in balances:
    if record["balance"]["event"] == "Round":
        record["balance"]["evidence"]["maker"] = context["maker"]
output = dict(schema=2, provenance="Public key 01; polymarket-client 0.20.1; synthetic provider proofs; independent fixed budgets from v1 fixture", opening=opening, balances=balances, records=rows)
(root / "fixtures/authorizations_session_v2.json").write_text(json.dumps(output, indent=2) + "\n")
print("generated format-5 opening and four session authorization event/decision fixtures")
