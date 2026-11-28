#!/usr/bin/env python3
"""Read-only Polygon compatibility probe, using the public burn address.

Build the default release pm-engine first. No real account credentials or keys
are loaded. The temporary CLOB binding is loopback and never contacted. This
checks transport/ABI/finality compatibility, not funded-account authorization.
"""
import argparse
import datetime
import hashlib
import json
import os
from pathlib import Path
import re
import struct
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
PROVIDERS = ["https://polygon.drpc.org", "https://polygon.publicnode.com"]
MAKER = "0x000000000000000000000000000000000000dead"
SIGNER = "0x1a642f0e3c3af545e7acbd38b07251b3990914f1"


def probe():
    started = datetime.datetime.now(datetime.timezone.utc).isoformat()
    with tempfile.TemporaryDirectory(prefix="pm-rs-public-balances-") as directory:
        work = Path(directory)
        env = dict(os.environ)
        env.pop("CREDENTIALS_DIRECTORY", None)
        env["PM_ENGINE_PAUSE_AT"] = "after-balance-read"

        def run(action, *args):
            reply = subprocess.run([str(ROOT / "target/release/pm-engine"), action,
                                    str(work / "journal"), *args], env=env,
                                   check=True, capture_output=True, text=True, timeout=12)
            return json.loads(reply.stdout)

        identity = dict(protocol_version=2, chain_id=137,
                        exchange="0xe111180000d2663c0091e4f400237545b87b996b",
                        signature_type=3, maker=MAKER, signer=SIGNER)
        credentials = json.loads((ROOT / "fixtures/discovery_auth.json").read_text())["credentials"]
        credentials["address"] = SIGNER
        (work / "api.json").write_text(json.dumps(credentials))
        (work / "api.json").chmod(0o600)
        (work / "identity.json").write_text(json.dumps(identity))
        (work / "clob.json").write_text(json.dumps(dict(endpoint="http://127.0.0.1:9", credentials_file="api.json")))
        (work / "rpc.json").write_text(json.dumps(dict(providers=PROVIDERS)))
        run("init-clob", "0", "1234", str(work / "identity.json"), str(work / "clob.json"))
        # Two distinct rounds, with no within-round retries or retry-until-pass.
        rounds = [run("reconcile-balances", str(work / "rpc.json")) for _ in range(2)]
        for name in ("api.json", "identity.json", "clob.json", "rpc.json"):
            (work / name).unlink()
        assert run("info") == rounds[-1]
        assert not rounds[-1]["live_placement_qualified"]
        journal = (work / "journal/seg-00000000000000000001.pmj").read_bytes()
        # The engine has already verified this journal on offline reopening.
        # Extract its bounded kind-13 records for a public evidence artifact.
        records, offset = [], 0
        while offset < len(journal):
            assert journal[offset:offset + 4] == b"PMJ1"
            length = struct.unpack_from("<I", journal, offset + 4)[0]
            kind = struct.unpack_from("<H", journal, offset + 20)[0]
            assert length <= 1_048_576 and offset + 44 + length <= len(journal)
            body = journal[offset + 44:offset + 44 + length]
            if kind == 13:
                assert body.startswith(b"engine_json=")
                records.append(json.loads(body.removeprefix(b"engine_json=")))
            offset += 44 + length
        assert len(records) == 3  # Bind + two attempts, including failed attempts.
        successful = all(r["balances"]["last"] is not None
                         and r["balances"]["rpc_fault"] is None for r in rounds)
        return dict(
            provenance=dict(observed_at_utc=started, providers=PROVIDERS,
                            source="Public burn-address balanceOf reads; no private account, signing key, order or transaction",
                            limits="Temporary ledger opens at zero; nonzero public balances remain reconciliation differences. One instrument; no operator-controlled wallet, allowance, authorization, exchange-clock or live-trading qualification."),
            maker=MAKER, token="1234", two_rpc_rounds_succeeded=successful,
            final_state=rounds[-1], reconcile_records=records,
            journal_sha256=hashlib.sha256(journal).hexdigest(),
            offline_replay_identical=True, default_release_hook_ignored=True,
        )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    options = parser.parse_args()
    result = probe()
    text = json.dumps(result, indent=2) + "\n"
    text = re.sub(r"\[\n(?:\s+\d+,?\n)+\s*\]",
                  lambda match: json.dumps(json.loads(match[0]), separators=(",", ":")), text)
    options.output.parent.mkdir(parents=True, exist_ok=True)
    options.output.write_text(text)
    print(json.dumps(dict(output=str(options.output),
                         two_rpc_rounds_succeeded=result["two_rpc_rounds_succeeded"],
                         funds_gate=result["final_state"]["balances"]["gate"],
                         rpc_fault=result["final_state"]["balances"]["rpc_fault"],
                         production_qualified=False)))
