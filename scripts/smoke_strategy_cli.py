#!/usr/bin/env python3
"""Process-level offline input boundaries. No keys, accounts, sockets or services."""
import argparse
import copy
import json
import subprocess
import tempfile
from pathlib import Path

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--binary", type=Path, default=Path("target/release/pm-engine"))
args = parser.parse_args()
binary = args.binary.resolve()
model = dict(id="m", now_ms=1060000, start_s=1000, duration_s=300,
    spot=[[1000000+i*1000,100000000000+(1000000 if i%2 else 0)] for i in range(61)],
    twap=[[1000000,100000000000]], shrink_ppt=750000000000, bid_pips=4000, ask_pips=6000)
policy = dict(id="p", context=dict(market=1,outcome="Up",now_ms=100000,fair_value_ppt=500000000000,fair_value_at_ms=100000),
    portfolio=dict(positions=[dict(market=1,up_micros=0,down_micros=0,cost_micros=0)],reservations=[],realized_micros=0),
    book=dict(bid_pips=4000,ask_pips=4500,bid_size_micros=10000000,ask_size_micros=10000000,depth_at_ms=100000),
    limits=dict(market_net_micros=20000000,market_cost_micros=100000000,total_net_micros=40000000,total_cost_micros=200000000),
    request=dict(kind="maker",delta_ppt=10000000000,min_edge_ppt=0,base_qty_micros=5000000,old_maker=None,expires_ms=200000))
passed = 0
with tempfile.TemporaryDirectory(prefix="pm-strategy-cli-") as tmp:
    path = Path(tmp)/"input.json"

    def call(command, data, accepted, *extra):
        global passed
        path.write_text(json.dumps(data))
        result = subprocess.run([str(binary), command, str(path), *extra], cwd=tmp,
                                capture_output=True, text=True, timeout=10)
        assert (result.returncode == 0) == accepted, (command,result.stdout,result.stderr)
        if not accepted: assert not result.stdout
        assert sorted(p.name for p in Path(tmp).iterdir()) == ["input.json"]
        passed += 1
        return json.loads(result.stdout) if accepted else None

    for command, case in (("strategy-model",model),("strategy-decision",policy)):
        batch = dict(version=1,cases=[case])
        assert call(command,batch,True)["cases"][0]["status"] == "ready"
        for bad in (dict(version=2,cases=[case]),dict(version=1,cases=[]),
                    dict(version=1,cases=[case]*4097),dict(version=1,cases=[case],secret="fixture"),
                    dict(version=1,cases=[dict(case,signing_key="fixture")]),
                    dict(version=1,cases=[case,dict(case,id="")]),dict(version=1,cases=[dict(case,id="x"*65)])):
            call(command,bad,False)
        call(command,batch,False,"extra")
    bad = copy.deepcopy(model);bad["spot"] = [[1000000,100000000000]]*3601
    assert call("strategy-model",dict(version=1,cases=[bad]),True)["cases"][0]["reason"] == "HistoryBound"
    bad = copy.deepcopy(policy)
    bad["portfolio"]["positions"] *= 129
    assert call("strategy-decision",dict(version=1,cases=[bad]),True)["cases"][0]["reason"] == "PortfolioBound"
    bad = copy.deepcopy(policy);bad["request"]["base_qty_micros"] = -1
    assert call("strategy-decision",dict(version=1,cases=[bad]),True)["cases"][0]["reason"] == "Range"
    for command in ("strategy-model","strategy-decision"):
        path.write_bytes(b" "*16_777_217)
        result = subprocess.run([str(binary),command,str(path)],cwd=tmp,capture_output=True,text=True,timeout=10)
        assert result.returncode != 0 and not result.stdout and "strategy input file bound" in result.stderr
        passed += 1
print(json.dumps(dict(scope="offline-cli-boundaries",passed=passed,strategy_runtime=False)))
