#!/usr/bin/env python3
"""One public GET /time attempt with the default release binary; no trading."""
import hashlib
import json
import os
import platform
import subprocess
import tempfile
from pathlib import Path

root = Path(__file__).resolve().parents[1]
binary = root / "target/release/pm-engine"
vectors = json.loads((root / "docs/evidence/signing/identity_vectors.json").read_text())
identity = dict(
    protocol_version=2,
    chain_id=137,
    exchange="0xe111180000d2663c0091e4f400237545b87b996b",
    signature_type=0,
    maker=vectors["authorizer"],
    signer=vectors["authorizer"],
)
credentials = json.loads((root / "fixtures/discovery_auth.json").read_text())["credentials"]
credentials["address"] = identity["signer"]

with tempfile.TemporaryDirectory(prefix="pm-rs-public-time-") as directory:
    work = Path(directory)
    (work / "identity.json").write_text(json.dumps(identity))
    (work / "api.json").write_text(json.dumps(credentials))
    (work / "api.json").chmod(0o600)
    (work / "clob.json").write_text(json.dumps(dict(
        endpoint="https://clob.polymarket.com", credentials_file="api.json",
    )))
    env = dict(
        os.environ,
        PM_ENGINE_PAUSE_AT="after-clock-read",
        CREDENTIALS_DIRECTORY=str(work / "no-signing-credentials"),
    )

    def run(action, *args):
        result = subprocess.run(
            [str(binary), action, str(work / "journal"), *args],
            capture_output=True, text=True, check=True, timeout=10, env=env,
        )
        return json.loads(result.stdout)

    run("init-clob", "0", "1234", str(work / "identity.json"), str(work / "clob.json"))
    for name in ("identity.json", "api.json", "clob.json"):
        (work / name).unlink()
    state = run("check-clock")
    assert not state["live_placement_qualified"] and state["orders"] == []
    assert run("info") == state
    output = dict(
        provenance="One public unauthenticated CLOB GET /time attempt; synthetic empty account; "
                   "credentials removed before read; no signing key created",
        endpoint="https://clob.polymarket.com/time",
        platform=platform.platform(),
        binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(),
        clock=state["clock"],
        offline_replay_identical=True,
        production_placement_qualified=False,
        orders=0,
    )
    print(json.dumps(output, indent=2))
