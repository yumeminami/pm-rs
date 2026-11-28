#!/usr/bin/env python3
"""Public zero-amount challenge oracle; offline, no executable order or RPC."""
import hashlib
import json
import sys
from dataclasses import asdict
from importlib.metadata import version
from pathlib import Path

from eth_account.messages import encode_typed_data
from eth_utils import keccak, to_checksum_address
from py_clob_client_v2.config import get_contract_config
from py_clob_client_v2.order_utils import ExchangeOrderBuilderV2, Side, SignatureTypeV2
from py_clob_client_v2.order_utils.model.order_data_v2 import OrderDataV2
from py_clob_client_v2.signer import Signer

assert version("py-clob-client-v2") == "1.0.2"
KEY = "0x" + "02" * 32  # Public fixture key; NEVER fund this address.
signer = Signer(KEY, 137)
config = get_contract_config(137)
rows = []
for kind in (0, 3):
    for negative in (False, True):
        for block_byte, generation in (("03", 1), ("44", 2), ("ff", 2**64 - 1)):
            exchange = config.neg_risk_exchange_v2 if negative else config.exchange_v2
            wallet = to_checksum_address("0x" + "ab" * 20) if kind == 3 else signer.address()
            block = "0x" + block_byte * 32
            builder = ExchangeOrderBuilderV2(exchange, 137, signer, generate_salt=lambda: str(int(block, 16)))
            data = OrderDataV2(maker=wallet, signer=wallet, tokenId="1234", makerAmount="0",
                takerAmount="0", side=Side.BUY, signatureType=SignatureTypeV2(kind),
                timestamp=str(generation), expiration="0", builder="0x" + "00" * 32,
                metadata="0x" + hashlib.sha256(b"pm-rs-zero-amount-authorization-v1").hexdigest())
            signed = builder.build_signed_order(data)
            encoded = encode_typed_data(full_message=builder.build_order_typed_data(signed))
            fields = asdict(signed)
            signature = fields.pop("signature")
            rows.append(dict(kind=kind, exchange=exchange.lower(), maker=wallet.lower(),
                signer=signer.address().lower(), block=block, generation=generation, fields=fields,
                digest="0x" + keccak(b"\x19" + encoded.version + encoded.header + encoded.body).hex(),
                signature=signature))
output = dict(provenance="Synthetic zero-maker-amount orders; no RPC or mainnet acceptance claim",
    client="py-clob-client-v2==1.0.2", private_key=KEY, rows=rows)
Path(sys.argv[1]).write_text(json.dumps(output, indent=2) + "\n")
print(f"generated {len(rows)} zero-amount authorization vectors")
