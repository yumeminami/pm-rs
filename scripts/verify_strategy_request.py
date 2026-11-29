#!/usr/bin/env python3
"""Verify a public fixture's dynamic request with the pinned SDK, entirely offline."""
import hashlib
import inspect
import json
import socket
import sys
from decimal import Decimal
from types import SimpleNamespace
from dataclasses import asdict
from importlib.metadata import version
from importlib import import_module
from pathlib import Path
from unittest.mock import patch
from eth_account import Account
from eth_account.messages import encode_typed_data
from eth_utils import keccak
from polymarket._internal import wallet
from polymarket._internal.actions.orders import typed_data
from polymarket._internal.actions.orders import market
from polymarket._internal.actions.orders.market_data import MarketInfo, PlatformFeeInfo
from polymarket._internal.environment import PRODUCTION_CONFIG
from polymarket._internal.actions.orders.post import build_post_order_request
from polymarket._internal.actions.orders.types import UnsignedOrder
from polymarket.models.clob.orders import SignedOrder

assert version('polymarket-client') == '0.20.1'
root = Path(__file__).resolve().parents[1]
baseline = json.loads((root/'docs/evidence/signing/session_vectors.json').read_text())
for module, field in [(wallet,'wallet_source_sha256'), (typed_data,'typed_data_source_sha256')]:
    assert hashlib.sha256(Path(inspect.getfile(module)).read_bytes()).hexdigest() == baseline[field]
budget_sources = json.loads((root/'docs/evidence/signing/budget_vectors.json').read_text())['sources']
for name, sha in budget_sources.items():
    assert hashlib.sha256(Path(inspect.getfile(import_module(name))).read_bytes()).hexdigest() == sha
def verify(value):
    actual, row = value['request'], value['fixture']
    fields = actual['order']
    with patch.object(socket, 'socket', side_effect=AssertionError('offline SDK verifier')):
        signer = Account.from_key(row['private_key'])
        kind = actual['orderType']
        assert kind in ('GTD','FOK')
        if kind == 'FOK':
            metadata = MarketInfo(PlatformFeeInfo(Decimal(0), Decimal(1)), False, Decimal(value['tick']), frozenset([fields['tokenId']]))
            cache = SimpleNamespace(resolve_market=lambda *a, **k: metadata, fetch_current_market=lambda *a, **k: metadata)
            context = SimpleNamespace(environment_config=PRODUCTION_CONFIG, wallet=fields['maker'], signer=signer, order_metadata=cache)
            params = market.validate_market_order_params(asset_id=fields['tokenId'], side='BUY', amount=value['cash'],
                max_price=value['price'], order_type=kind, builder_code=fields['builder'])
            draft = market.prepare_market_order_draft_sync(context, params)
            assert (int(fields['makerAmount']),int(fields['takerAmount'])) == (draft.offered_amount,draft.requested_amount)
        order = UnsignedOrder(chain_id=137, exchange_address=row['exchange'], protocol_version='3',
            expiration=int(fields['expiration']), builder=fields['builder'], maker=fields['maker'],
            maker_amount=int(fields['makerAmount']), metadata=fields['metadata'], order_type=kind,
            salt=int(fields['salt']), side='BUY', signature_type=0, signer=fields['signer'],
            taker_amount=int(fields['takerAmount']), timestamp=int(fields['timestamp']), token_id=fields['tokenId'])
        message = typed_data.build_order_typed_data(order)
        signature = typed_data.build_order_signature(order, '0x'+bytes(signer.sign_typed_data(full_message=message).signature).hex())
        encoded = encode_typed_data(full_message=message)
        values = {k:v for k,v in asdict(order).items() if k not in ('chain_id','exchange_address','protocol_version')}
        path, expected = build_post_order_request(SignedOrder(**values,signature=signature), owner_api_key=actual['owner'])
        assert path == '/order' and actual == dict(expected,postOnly=(kind=='GTD')), (actual,expected)
        digest = '0x'+keccak(b'\x19'+encoded.version+encoded.header+encoded.body).hex()
    return dict(digest=digest, sdk='polymarket-client==0.20.1')

if '--stream' in sys.argv:
    print('READY', flush=True)
    for line in sys.stdin:
        print(json.dumps(verify(json.loads(line))), flush=True)
else:
    print(json.dumps(verify(json.loads(sys.stdin.read()))))
