#!/usr/bin/env python3
"""Offline oracle using only a public throwaway key; never contacts a venue."""
import hashlib
import inspect
import json
import sys
from dataclasses import asdict
from importlib.metadata import version
from pathlib import Path
from unittest.mock import patch

from eth_account import Account
from eth_account.messages import encode_typed_data
from eth_utils import keccak, to_checksum_address
from py_clob_client_v2.config import get_contract_config
from py_clob_client_v2.order_utils import ExchangeOrderBuilderV2, Side, SignatureTypeV2
from py_clob_client_v2.order_utils.model.order_data_v2 import OrderDataV2
from py_clob_client_v2.signer import Signer

assert version("py-clob-client-v2") == "1.0.2"
KEY = "0x" + "02" * 32
signer = Signer(KEY, 137)
config = get_contract_config(137)
wallet = to_checksum_address("0x" + "ab" * 20)
rows = []
for wide in (False, True):
    for negative in (False, True):
        for side in (Side.BUY, Side.SELL):
            exchange = config.neg_risk_exchange_v2 if negative else config.exchange_v2
            salt = (2**256 - 1) if wide else 123456789012345
            builder = ExchangeOrderBuilderV2(exchange, 137, signer, generate_salt=lambda: str(salt))
            making, taking = (("2200000", "5000000") if side == Side.BUY else ("5000000", "2200000"))
            data = OrderDataV2(maker=wallet, signer=wallet,
                tokenId=str(2**256 - 19) if wide else "1234",
                makerAmount=str(2**128 + 51) if wide else making,
                takerAmount=str(2**255 + 79) if wide else taking,
                side=side, signatureType=SignatureTypeV2.POLY_1271,
                timestamp=str(2**128 + 17) if wide else "1700000000000",
                expiration="2000000000", builder="0x" + "bc" * 32, metadata="0x" + "cd" * 32)
            digests = []
            original = Account._sign_hash

            def capture(digest, **kwargs):
                digests.append(bytes(digest))
                return original(digest, **kwargs)

            # Observe the actual digest signed by the pinned client; do not
            # reproduce the nested hashing algorithm in this oracle.
            with patch.object(Account, "_sign_hash", side_effect=capture):
                signed = builder.build_signed_order(data)
            assert len(digests) == 1
            encoded = encode_typed_data(full_message=builder.build_order_typed_data(signed))
            fields = asdict(signed)
            signature = fields.pop("signature")
            rows.append({"name": f"{'wide' if wide else 'ordinary'}_{'neg' if negative else 'normal'}_{side.name.lower()}",
                "exchange": exchange.lower(), "fields": fields,
                "domain_separator": "0x" + encoded.header.hex(),
                "struct_hash": "0x" + encoded.body.hex(),
                "order_digest": "0x" + keccak(b"\x19" + encoded.version + encoded.header + encoded.body).hex(),
                "wrapped_digest": "0x" + digests[0].hex(), "signature": signature})

output = {"generator": "generate_identity_vectors.py; synthetic, no mainnet acceptance evidence",
    "client": "py-clob-client-v2==1.0.2",
    "client_module_sha256": hashlib.sha256(Path(inspect.getfile(ExchangeOrderBuilderV2)).read_bytes()).hexdigest(),
    "versions": {name: version(name) for name in ("eth-account", "eth-abi", "eth-utils")},
    "private_key": KEY, "authorizer": signer.address().lower(), "chain_id": 137, "orders": rows}
Path(sys.argv[1]).write_text(json.dumps(output, indent=2) + "\n")
print(f"generated {len(rows)} public POLY_1271 vectors")
