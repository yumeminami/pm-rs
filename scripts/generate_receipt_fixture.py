#!/usr/bin/env python3
"""Synthetic CTF V2 ABI/RPC vectors; PyCryptodome 3.23.0, no wallet or network."""
import json
from pathlib import Path
import Crypto
from Crypto.Hash import keccak

assert Crypto.__version__ == '3.23.0'
signature = b'OrderFilled(bytes32,address,address,uint8,uint256,uint256,uint256,uint256,bytes32,bytes32)'
topic = '0x' + keccak.new(digest_bits=256, data=signature).hexdigest()
exchange = '0xe111180000d2663c0091e4f400237545b87b996b'
tx = '0x' + '33' * 32
block_hash = '0x' + '44' * 32

def word(value):
    return value.to_bytes(32, 'big').hex()

def rpc(id, result):
    return json.dumps({'jsonrpc': '2.0', 'id': id, 'result': result}, separators=(',', ':'))

def evidence(side):
    logs = []
    for index, cash, shares, fee in [(2, 1_000_000, 2_500_000, 20_000), (4, 1_000_000, 2_500_000, 10_000)]:
        making, taking = (cash, shares) if side == 0 else (shares, cash)
        data = ''.join(word(v) for v in (side, 1234, making, taking, fee, 0, 0))
        logs.append({'address': exchange, 'topics': [topic, '0x' + '11' * 32,
                     '0x' + '00' * 12 + '22' * 20, '0x' + '00' * 12 + '66' * 20],
                     'data': '0x' + data, 'blockHash': block_hash, 'blockNumber': '0x64',
                     'transactionHash': tx, 'logIndex': hex(index), 'removed': False})
    receipt = {'transactionHash': tx, 'blockHash': block_hash, 'blockNumber': '0x64',
               'status': '0x1', 'logs': logs}
    readings = [dict(provider=[provider] * 32, chain=rpc(1, '0x89'), receipt=rpc(2, receipt),
                     finalized=rpc(3, {'number': '0x65', 'hash': '0x' + '55' * 32}),
                     canonical=rpc(4, {'number': '0x64', 'hash': block_hash})) for provider in (1, 2)]
    return {'transaction': [0x33] * 32, 'readings': readings}

output = Path(__file__).resolve().parent.parent / 'fixtures/ctf_v2_receipts.json'
output.write_text(json.dumps({'generator': 'PyCryptodome 3.23.0; synthetic; not mainnet evidence',
    'topic': topic, 'buy': evidence(0), 'sell': evidence(1)}, indent=2) + '\n')
