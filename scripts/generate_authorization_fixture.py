#!/usr/bin/env python3
"""Golden event decisions built independently of Rust; public synthetic inputs."""
import copy
import hashlib
import json
from importlib.metadata import version
from pathlib import Path
from eth_account.messages import encode_typed_data
from eth_utils import keccak
from py_clob_client_v2.order_utils import ExchangeOrderBuilderV2, Side, SignatureTypeV2
from py_clob_client_v2.order_utils.model.order_data_v2 import OrderDataV2
from py_clob_client_v2.signer import Signer

assert version("py-clob-client-v2") == "1.0.2"
root = Path(__file__).resolve().parents[1]
balances = json.loads((root / "fixtures/balances_v1.json").read_text())
binding = dict(version=1, config_sha256=[44] * 32, balances=balances["records"][0]["balance"]["binding"])
signer = Signer("0x" + "01" * 32, 137)  # Public throwaway key.
exchange = "0xe111180000d2663c0091e4f400237545b87b996b"
builder = ExchangeOrderBuilderV2(exchange, 137, signer, generate_salt=lambda: str(int("03" * 32, 16)))
signed = builder.build_signed_order(OrderDataV2(maker=signer.address(), signer=signer.address(), tokenId="1234",
    makerAmount="0", takerAmount="0", side=Side.BUY, signatureType=SignatureTypeV2.EOA, timestamp="1",
    expiration="0", metadata="0x" + hashlib.sha256(b"pm-rs-zero-amount-authorization-v1").hexdigest(), builder="0x" + "00" * 32))
typed = encode_typed_data(full_message=builder.build_order_typed_data(signed))
context = dict(exchange=list(bytes.fromhex(exchange[2:])), maker=list(bytes.fromhex(signer.address()[2:])),
    signer=list(bytes.fromhex(signer.address()[2:])), signature_type=0, token=list((1234).to_bytes(32, "big")),
    block=dict(height=101, hash=[3] * 32, timestamp=1001), generation=1)
receipt = dict(context=context, digest=list(keccak(b"\x19" + typed.version + typed.header + typed.body)),
    signature_sha256=list(hashlib.sha256(bytes.fromhex(signed.signature[2:])).digest()), signature_len=65)
state = dict(binding=binding, as_of=1001, generation=0, pending=None, completed=None, fault="Pending")
rows = []

def add(event, budget):
    rows.append(dict(record=dict(authorization=event, decision=copy.deepcopy(state)), expected_cash_micros=budget))

add(dict(event="Bind", at=1001, binding=binding), None)
state.update(as_of=1002, generation=1, pending=context)
add(dict(event="Begin", at=1002, context=context), None)
allowance = list((5000000).to_bytes(32, "big"))
observations = []
for provider in binding["balances"]["providers"]:
    for call_id, selected in ((1, dict(value="Chain", chain_id=137)), (4, dict(value="Word", word=allowance)),
                              (5, dict(value="Word", word=list((1).to_bytes(32, "big"))))):
        observations.append(dict(provider=provider, id=call_id, proof=dict(length=100, sha256=[1] * 32), selected=selected))
reading = dict(wallet_valid=True, buy_allowance=allowance, sell_approved=True)
state.update(as_of=1003, pending=None, fault=None, completed=dict(context=context, at=1003, reading=reading))
add(dict(event="Round", at=1003, elapsed_ms=10, evidence=dict(challenge=receipt, observations=observations, interrupted=None)), 2800000)
state.update(as_of=1124, fault="Stale")
add(dict(event="Tick", at=1124), None)
output = dict(schema=1, provenance="Synthetic provider IDs/config/response proofs; independent Python EOA challenge; decisions explicitly calculated for one existing 2.2m hold", records=rows)
(root / "fixtures/authorizations_v1.json").write_text(json.dumps(output, indent=2) + "\n")
print("generated four authorization event/decision fixtures")
