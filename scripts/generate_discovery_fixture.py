#!/usr/bin/env python3
"""Independent Python stdlib HMAC/base64 oracle; every credential is public test data."""
import base64
import hashlib
import hmac
import json
from pathlib import Path

secret = bytes(range(32))
timestamp = "1700000000"
fixture = {
    "credentials": {
        "api_key": "discovery-public-test-owner",
        "api_secret": base64.urlsafe_b64encode(secret).decode(),
        "passphrase": "discovery-public-test-passphrase",
        "address": "0x" + "02" * 20,
    },
    "timestamp": int(timestamp),
    "signature": base64.urlsafe_b64encode(
        hmac.new(secret, (timestamp + "GET/data/trades").encode(), hashlib.sha256).digest()
    ).decode(),
}
Path("fixtures/discovery_auth.json").write_text(json.dumps(fixture, indent=2) + "\n")
