#!/usr/bin/env python3
"""Synthetic Router ABI vectors, independently encoded with PyCryptodome 3.23.0."""
import json
from pathlib import Path
import Crypto
from Crypto.Hash import keccak

assert Crypto.__version__ == "3.23.0"

def topic(signature):
    return "0x" + keccak.new(digest_bits=256, data=signature.encode()).hexdigest()

def word(n):
    return n.to_bytes(32, "big").hex()

def address(s):
    return "0x" + "00" * 12 + s[2:]

def rpc(n, result):
    return json.dumps(dict(jsonrpc="2.0", id=n, result=result), separators=(",", ":"))

wallet = "0x" + "22" * 20
router = "0x12121212006e4cd160d18e3f00711da5c3372600"
module = "0x1000008dd9001b968442c1000017eae6e0da00ba"
positions = "0x006f54f7f9a22e0000cc2ab60031000000ae9fef"
cash = "0xc011a7e12a19f7b1f670d46f03b03f3342e82dfb"
tx, block = "0x" + "77" * 32, "0x" + "88" * 32
base = (1 << 248) | (123 << 120) | (2 << 104)
tokens = [base, base | 1]
shares = [5_000_000, 3_000_000]
payouts = [shares[0] // 3, shares[1] * 2 // 3]
logs = []

def log(emitter, topics, words):
    logs.append(dict(address=emitter, topics=topics, data="0x" + "".join(word(n) for n in words),
                     blockHash=block, blockNumber="0xc8", transactionHash=tx,
                     logIndex=hex(len(logs)), removed=False))

for token, amount, payout in zip(tokens, shares, payouts):
    log(positions, [topic("TransferSingle(address,address,address,uint256,uint256)"),
                   address(router), address(wallet), address(module)], [token, amount])
    log(cash, [topic("Transfer(address,address,uint256)"), address("0x" + "00" * 20),
               address(wallet)], [payout])
    log(positions, [topic("TransferSingle(address,address,address,uint256,uint256)"),
                   address(module), address(module), address("0x" + "00" * 20)], [token, amount])
    log(module, [topic("PositionRedeemed(address,uint256,address,uint256,uint256)"),
                 address(router), "0x" + word(token), address(wallet)], [amount, payout])
receipt = dict(transactionHash=tx, blockHash=block, blockNumber="0xc8", status="0x1", logs=logs)
evidence = dict(transaction=[0x77] * 32, readings=[dict(
    provider=[p] * 32, chain=rpc(1, "0x89"), receipt=rpc(2, receipt),
    finalized=rpc(3, dict(number="0xc9", hash="0x" + "99" * 32)),
    canonical=rpc(4, dict(number="0xc8", hash=block))) for p in (1, 2)])
out = dict(generator="PyCryptodome 3.23.0; synthetic, no mainnet qualification",
           source="Polymarket/polymarket-v2-external@741f8bbe88c3f29a1c55d1248a3dd411f622f111",
           tokens=[str(t) for t in tokens], next_token=str(base + (1 << 120)), shares=shares, payouts=payouts,
           cash_micros=sum(payouts), evidence=evidence)
(Path(__file__).resolve().parents[1] / "fixtures/router_redemption.json").write_text(json.dumps(out, indent=2) + "\n")
