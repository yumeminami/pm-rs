#!/usr/bin/env python3
"""Compare Rust Nex preparation against the pinned official Python SDK offline."""

import argparse
from dataclasses import asdict, replace
from decimal import Decimal
from hashlib import sha256
from importlib.metadata import version
import json
from pathlib import Path
import socket
import subprocess
import tempfile
from unittest.mock import patch

from eth_account import Account
from polymarket._internal.actions.orders import typed_data
from polymarket._internal.actions.orders.post import build_post_order_request
from polymarket._internal.actions.orders.types import UnsignedOrder
from polymarket.models.clob.orders import SignedOrder


SDK_VERSION = '0.20.1'
AMOY = 80002
EXCHANGE = '0xe3333700ca9d93003f00f0f71f8515005f6c00aa'
OWNER = 'nex-offline-preview'
FIXTURE_KEY = bytes.fromhex('02' * 32)


def sdk_report(spec, signer, owner):
    size = Decimal(spec['size'])
    amount = int(size * Decimal(spec['price']) * 1_000_000)
    unsigned = UnsignedOrder(
        chain_id=AMOY, exchange_address=EXCHANGE, protocol_version='3',
        expiration=spec['expires_at_s'], builder='0x' + '00' * 32,
        maker=spec['signer'], maker_amount=amount, metadata='0x' + '00' * 32,
        order_type='GTD', salt=spec['salt'], side='BUY',
        signature_type=0, signer=spec['signer'], taker_amount=int(size * 1_000_000),
        timestamp=spec['timestamp_ms'], token_id=spec['asset_id'],
    )
    with patch.object(socket, 'socket', side_effect=AssertionError('offline signing oracle')):
        signed = signer.sign_typed_data(full_message=typed_data.build_order_typed_data(unsigned))
        mainnet = signer.sign_typed_data(
            full_message=typed_data.build_order_typed_data(replace(unsigned, chain_id=137)),
        )
        assert signed.message_hash != mainnet.message_hash
        signature = typed_data.build_order_signature(unsigned, '0x' + bytes(signed.signature).hex())
        fields = {k: v for k, v in asdict(unsigned).items()
                  if k not in ('chain_id', 'exchange_address', 'protocol_version')}
        path, payload = build_post_order_request(
            SignedOrder(**fields, signature=signature, post_only=True), owner_api_key=owner,
        )
    assert path == '/order'
    canonical_request = json.dumps(payload, sort_keys=True, separators=(',', ':')).encode()
    return {
        'chain_id': AMOY, 'exchange': EXCHANGE, 'signer': spec['signer'],
        'order_hash': '0x' + bytes(signed.message_hash).hex(),
        'signature_sha256': sha256(bytes.fromhex(signature[2:])).hexdigest(),
        'request_sha256': sha256(canonical_request).hexdigest(), 'request_bytes': len(canonical_request),
        'cash_micros': amount, 'credential_bound': owner != OWNER,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', required=True, type=Path)
    args = parser.parse_args()
    assert version('polymarket-client') == SDK_VERSION
    signer = Account.from_key(FIXTURE_KEY)
    base = dict(signer=signer.address.lower(), asset_id='1234', price='0.44', size='5',
                tick_size='0.01', minimum_size='5', max_cash_micros=2_500_000,
                salt=123456789, timestamp_ms=1_800_000_000_000, expires_at_s=1_800_000_120)
    positive = [base, base | dict(price='0.001', size='17.23', tick_size='0.001', salt=2),
                base | dict(asset_id=str(2**256 - 1), price='0.58', size='2.50',
                            minimum_size='2.5', salt=3)]
    rejected = [({}, 'signer and credential address mismatch', bytes.fromhex('03' * 32)),
                ({'price': '0.445'}, 'Types(Precision)', FIXTURE_KEY),
                ({'size': '4.99'}, 'Nex minimum size', FIXTURE_KEY),
                ({'max_cash_micros': 2_199_999}, 'exceeds cash cap', FIXTURE_KEY),
                ({'expires_at_s': 1_800_000_000}, 'order timestamps', FIXTURE_KEY)]
    with tempfile.TemporaryDirectory() as directory:
        input_file = Path(directory) / 'order.json'
        credential_file = Path(directory) / 'credentials.json'
        # Public fixture credentials; the application still exercises private file loading.
        credential_file.write_text(json.dumps(dict(api_key='sandbox-fixture-owner',
            api_secret='AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=',
            passphrase='sandbox-fixture', address=base['signer'])))
        credential_file.chmod(0o600)
        command = [str(args.binary.resolve(strict=True)), 'nex-prepare', str(input_file)]
        for spec in positive:
            input_file.write_text(json.dumps(spec))
            for extra in ([], [str(credential_file)]):
                owner = 'sandbox-fixture-owner' if extra else OWNER
                result = subprocess.check_output(command + extra, input=FIXTURE_KEY.hex().encode())
                assert json.loads(result) == sdk_report(spec, signer, owner)
        for change, error, key in rejected:
            input_file.write_text(json.dumps(base | change))
            result = subprocess.run(command, input=key.hex().encode(), capture_output=True)
            assert result.returncode != 0 and error.encode() in result.stderr, result.stderr
    print(json.dumps({'sdk': SDK_VERSION, 'chain_id': AMOY, 'matched_preparations': 2 * len(positive),
                      'rejected_inputs': len(rejected), 'network_calls': 0}))


if __name__ == '__main__':
    main()
