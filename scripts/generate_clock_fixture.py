#!/usr/bin/env python3
"""Fixed clock decision fixtures; no network and no Rust dependency."""
import copy
import hashlib
import json
from pathlib import Path
root=Path(__file__).resolve().parents[1]
digest=lambda b:list(hashlib.sha256(b).digest())
policy=dict(version=1,path="/time",body_limit=64,connect_seconds=2,call_seconds=3,
    max_rtt_ns=2000000000,max_age_ns=30000000000,pair_uncertainty_ns=50000000,
    max_skew_ns=5000000000,max_width_ns=4000000000,drift_ppm=500)
binding=dict(version=1,origin="http://127.0.0.1:9",provider=digest(b"http://127.0.0.1:9"),
    policy_sha256=digest(json.dumps(policy,sort_keys=True,separators=(',',':')).encode()))
state=dict(binding=binding,generation=0,as_of_ns=1000000000000,elapsed_ns=0,pending=False,last=None,bounds_ns=None,offset_ns=None,fault="Pending")
rows=[]
def add(event): rows.append(dict(clock=event,decision=copy.deepcopy(state)))
add(dict(event="Bind",at_ns=state['as_of_ns'],binding=binding))
state.update(generation=1,pending=True)
add(dict(event="Begin",at_ns=state['as_of_ns'],generation=1))
observation=dict(provider=binding['provider'],sent_ns=1000010000000,received_ns=1000030000000,
    elapsed_ns=20000000,status=200,length=4,sha256=digest(b"1000"),seconds=1000,fault=None)
state.update(as_of_ns=1000030000000,pending=False,last=observation,fault=None,
    bounds_ns=[999949990000,1001070010000],offset_ns=[-80010000,1040010000])
add(dict(event="Round",generation=1,observation=observation))
state.update(as_of_ns=1001030000000,elapsed_ns=1000000000,
    bounds_ns=[1000949490000,1002070510000],offset_ns=[-80510000,1040510000])
add(dict(event="Check",generation=1,point=dict(wall_ns=state['as_of_ns'],elapsed_ns=state['elapsed_ns'])))
state.update(as_of_ns=1030030000001,elapsed_ns=30000000001,bounds_ns=None,offset_ns=None,fault="Stale")
add(dict(event="Check",generation=1,point=dict(wall_ns=state['as_of_ns'],elapsed_ns=state['elapsed_ns'])))
state.update(generation=2,as_of_ns=1031000000000,elapsed_ns=0,pending=True,last=None,fault="Pending")
add(dict(event="Begin",generation=2,at_ns=state['as_of_ns']))
bad=dict(observation,received_ns=1031030000000,sent_ns=1031010000000,status=503,length=3,sha256=digest(b"bad"),seconds=None,fault="Http")
state.update(as_of_ns=1031030000000,pending=False,last=bad,fault="Http")
add(dict(event="Round",generation=2,observation=bad))
(root/'fixtures/clock_v1.json').write_text(json.dumps(dict(schema=1,provenance="Synthetic HTTP peer; explicit independently calculated quantization, RTT, drift and stale bounds",records=rows),indent=2)+'\n')
print('generated seven clock event/decision fixtures')
