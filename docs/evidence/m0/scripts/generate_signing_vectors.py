#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Generate offline M0 vectors using public, throwaway signing material."""

import argparse
import base64
import json
import sys
from dataclasses import asdict, replace
from importlib.metadata import version
from pathlib import Path

CLIENT_VERSION = version("py-clob-client-v2")
if CLIENT_VERSION != "1.0.2":
    raise AssertionError(f"Expected py-clob-client-v2==1.0.2, found {CLIENT_VERSION}")

from eth_account.messages import encode_typed_data
from eth_utils import keccak, to_checksum_address
from py_clob_client_v2 import endpoints
from py_clob_client_v2.clob_types import ApiCreds, RequestArgs
from py_clob_client_v2.config import get_contract_config
from py_clob_client_v2.constants import BYTES32_ZERO, ZERO_ADDRESS
from py_clob_client_v2.headers.headers import create_level_1_headers, create_level_2_headers
from py_clob_client_v2.order_utils import (
    ExchangeOrderBuilderV1, ExchangeOrderBuilderV2, Side, SignatureTypeV1, SignatureTypeV2,
)
from py_clob_client_v2.order_utils.model import order_data_v1
from py_clob_client_v2.order_utils.model.order_data_v2 import OrderDataV2, order_to_json_v2
from py_clob_client_v2.signer import Signer

CHAIN_ID = 137
TIMESTAMP = 1700000000
ORDER_TIMESTAMP_MS = 1700000000000
SALT = 123456789012345
NONCE = 0
TOKEN_ID = "12345678900000000000000000000000000000000000000000000000000000000000000000001"
SIZE = 10.0
PRICE = 0.55
TICK_SIZE = "0.01"
EXPIRATION = "1700003600"
SECOND_TIMESTAMP_MS = 1700000001000


def hex_value(value):
    if isinstance(value, bytes):
        return "0x" + value.hex()
    digits = value.lower()
    while digits.startswith("0x"):
        digits = digits[2:]
    return "0x" + digits


def l1_vectors(signer):
    vectors = []
    for nonce in (NONCE, 7):
        headers = create_level_1_headers(signer, nonce=nonce, timestamp=TIMESTAMP)
        headers["POLY_SIGNATURE"] = hex_value(headers["POLY_SIGNATURE"])
        vectors.append({
            "name": f"nonce_{nonce}", "nonce": nonce, "timestamp": TIMESTAMP,
            "headers": headers,
        })
    return vectors


def l2_vectors(signer, creds):
    vectors = []
    for name, method, path, body in (
        ("get_no_body", "GET", "/data/order/0x" + "0" * 62, None),
        ("post_with_body", "POST", "/orders", {"orderType": "GTC"}),
    ):
        serialized = None if body is None else json.dumps(body, separators=(",", ":"))
        args = RequestArgs(method=method, request_path=path, body=body,
                           serialized_body=serialized)
        headers = create_level_2_headers(signer, creds, args, timestamp=TIMESTAMP)
        vectors.append({
            "name": name, "method": method, "path": path, "body": body,
            "serialized_body": serialized, "timestamp": TIMESTAMP,
            "hmac_message": f"{TIMESTAMP}{method}{path}{serialized or ''}",
            "headers": headers,
        })
    return vectors


def order_vector(name, signer, config, owner, revision, side, neg_risk,
                 expiration="0", timestamp=ORDER_TIMESTAMP_MS, fee="0",
                 nonce=str(NONCE), deposit_wallet=None):
    address = signer.address() if deposit_wallet is None else deposit_wallet
    # OrderBuilder.get_order_amounts at size 10, price 0.55, tick 0.01.
    amounts = ("5500000", "10000000") if side == Side.BUY else ("10000000", "5500000")
    fields = dict(maker=address, signer=address, tokenId=TOKEN_ID,
                  makerAmount=amounts[0], takerAmount=amounts[1], side=side,
                  expiration=expiration)
    if revision == 1:
        contract = config.neg_risk_exchange if neg_risk else config.exchange
        builder_class = ExchangeOrderBuilderV1
        data = order_data_v1.OrderDataV1(
            **fields, taker=ZERO_ADDRESS, feeRateBps=fee, nonce=nonce,
            signatureType=SignatureTypeV1.EOA,
        )
    else:
        contract = config.neg_risk_exchange_v2 if neg_risk else config.exchange_v2
        builder_class = ExchangeOrderBuilderV2
        data = OrderDataV2(
            **fields, timestamp=str(timestamp), metadata=BYTES32_ZERO, builder=BYTES32_ZERO,
            signatureType=(SignatureTypeV2.EOA if deposit_wallet is None
                           else SignatureTypeV2.POLY_1271),
        )
    builder = builder_class(contract, CHAIN_ID, signer, generate_salt=lambda: str(SALT))
    signed = builder.build_signed_order(data)
    typed = builder.build_order_typed_data(signed)
    encoded = encode_typed_data(full_message=typed)
    build_hash = getattr(builder, "build_order_hash", None)
    digest = (build_hash(typed) if build_hash is not None
              else keccak(b"\x19" + encoded.version + encoded.header + encoded.body))
    signed = replace(signed, signature=hex_value(signed.signature))
    signed_fields = asdict(signed)
    signature = signed_fields.pop("signature")
    serializer = order_to_json_v2
    if revision == 1:
        serializer = (getattr(order_data_v1, "order_to_json_v1", None)
                      or getattr(order_data_v1, "order_to_json", None))
    vector = {
        "name": name, "version": revision, "neg_risk": neg_risk, "side": side.name,
        "verifying_contract": contract, "order_type_envelope": "GTC", "fields": signed_fields,
        "typed_data": typed, "digest": hex_value(digest), "struct_hash": hex_value(encoded.body),
        "signature": signature, "signed_order": {**signed_fields, "signature": signature},
    }
    if revision == 1:
        vector["legacy"] = True
    if serializer is not None:
        vector["envelope"] = serializer(signed, owner, "GTC")
    if deposit_wallet is not None:
        vector["digest_note"] = "Order EIP-712 digest. POLY_1271 signs a wrapped digest."
    return vector


def generate_vectors():
    private_key = "0x" + keccak(text="pm-rs-m0-throwaway-do-not-use-on-mainnet").hex()
    signer = Signer(private_key, CHAIN_ID)
    # The supplied literal is 34 bytes. Take 32 bytes and retain Base64 padding
    # because the pinned client decodes the API secret directly.
    secret = b"pm-rs-m0-throwaway-hmac-secret-32b"[:32]
    creds = ApiCreds(
        api_key="00000000-0000-4000-8000-000000000001",
        api_secret=base64.urlsafe_b64encode(secret).decode("ascii"),
        api_passphrase="pm-rs-m0-throwaway-passphrase",
    )
    config = get_contract_config(CHAIN_ID)
    orders = [
        order_vector(name, signer, config, creds.api_key, 2, side, neg_risk, expiration,
                     timestamp)
        for name, side, neg_risk, expiration, timestamp in (
            ("v2_buy_normal", Side.BUY, False, "0", ORDER_TIMESTAMP_MS),
            ("v2_sell_normal", Side.SELL, False, "0", ORDER_TIMESTAMP_MS),
            ("v2_buy_negrisk", Side.BUY, True, "0", ORDER_TIMESTAMP_MS),
            ("v2_sell_negrisk", Side.SELL, True, "0", ORDER_TIMESTAMP_MS),
            ("v2_buy_normal_exp", Side.BUY, False, EXPIRATION, ORDER_TIMESTAMP_MS),
            ("v2_buy_normal_ts2", Side.BUY, False, "0", SECOND_TIMESTAMP_MS),
        )
    ]
    normal = orders[0]
    orders.append({
        **normal, "name": "v2_buy_normal_fok_envelope", "order_type_envelope": "FOK",
        "envelope": {**normal["envelope"], "orderType": "FOK"},
        "signed_fields_identical_to": normal["name"],
    })
    orders.extend(
        order_vector(name, signer, config, creds.api_key, 1, side, neg_risk,
                     expiration, fee=fee, nonce=nonce)
        for name, side, neg_risk, expiration, fee, nonce in (
            ("v1_buy_normal_fee0", Side.BUY, False, "0", "0", str(NONCE)),
            ("v1_buy_normal_fee100", Side.BUY, False, "0", "100", str(NONCE)),
            ("v1_sell_negrisk_exp", Side.SELL, True, EXPIRATION, "0", str(NONCE)),
            ("v1_buy_normal_nonce7", Side.BUY, False, "0", "0", "7"),
        )
    )
    optional_name = "v2_buy_normal_poly1271"
    address = signer.address()
    deposit_wallet = to_checksum_address(address[:-1] + f"{int(address[-1], 16) ^ 1:x}")
    omitted = {}
    try:
        orders.append(order_vector(optional_name, signer, config, creds.api_key, 2,
                                   Side.BUY, False, deposit_wallet=deposit_wallet))
    except Exception as exc:
        omitted[optional_name] = type(exc).__name__

    return {
        "format": "pm-rs-m0-signing-hmac-vectors",
        "format_version": 1,
        "py_clob_client_v2": CLIENT_VERSION,
        "python": sys.version,
        "dependency_versions": {
            name: version(name) for name in (
                "py-order-utils", "eth-account", "eth-utils", "poly-eip712-structs",
            )
        },
        "chain_id": CHAIN_ID,
        "contract_addresses": asdict(config),
        "domain": {
            "v1": {"name": "Polymarket CTF Exchange", "version": "1"},
            "v2": {"name": "Polymarket CTF Exchange", "version": "2"},
        },
        "salt_generator_note": (
            "py_clob_client_v2.order_utils.utils.generate_order_salt returns "
            "str(int(random.random() * (time.time_ns() // 1_000_000))). "
            "Range is [0, current_epoch_ms). These vectors inject a fixed salt instead."
        ),
        "signature_notes": {
            "v2_expiration_signed": False,
            "v2_expiration_note": (
                "In py-clob-client-v2 1.0.2, expiration is not in "
                "CTF_EXCHANGE_V2_ORDER_STRUCT or the EIP-712 message built by "
                "ExchangeOrderBuilderV2.build_order_typed_data. It is stored on "
                "the OrderV2 object and in the outer POST envelope only, so "
                "v2_buy_normal and v2_buy_normal_exp share the same digest. "
                "V1 does include expiration in CTF_EXCHANGE_ORDER_STRUCT."
            ),
            "v1_vectors": (
                "legacy. The four version=1 vectors are fixtures for the "
                "legacy V1 exchange and must not be used as golden inputs "
                "for production V2 signing."
            ),
        },
        "endpoints": {
            name: value for name, value in sorted(vars(endpoints).items())
            if not name.startswith("_") and isinstance(value, str) and value.startswith("/")
        },
        "throwaway_material": {
            "throwaway": True, "private_key": private_key, "address": address,
            "api_creds": asdict(creds),
        },
        "fixed_inputs": {
            "chain_id": CHAIN_ID, "fixed_timestamp": TIMESTAMP,
            "fixed_order_timestamp_ms": ORDER_TIMESTAMP_MS, "fixed_salt": SALT,
            "fixed_nonce": NONCE, "token_id": TOKEN_ID, "size": SIZE, "price": PRICE,
            "tick_size": TICK_SIZE, "builder": BYTES32_ZERO, "metadata": BYTES32_ZERO,
        },
        "l1_headers": l1_vectors(signer),
        "l2_headers": l2_vectors(signer, creds),
        "orders": orders,
        **({"omitted_cases": omitted} if omitted else {}),
    }


def encode_json_value(value):
    if isinstance(value, bytes):
        return hex_value(value)
    raise TypeError(f"Cannot encode {type(value).__name__} as JSON")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    payload = json.dumps(generate_vectors(), indent=2, default=encode_json_value)
    args.out.write_text(payload + "\n", encoding="utf-8", newline="\n")
