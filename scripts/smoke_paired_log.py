#!/usr/bin/env python3
"""Real engine: cross 64 MiB with an unresolved fill, evict input cache, redeem.

--long additionally exceeds the former 100,000-input cap. All events are synthetic
and deterministic; elapsed time is a host/workload observation, not a service SLO.
"""
import argparse
import copy
import hashlib
import json
import os
from pathlib import Path
import platform
import queue
import subprocess
import tempfile
import threading
import time

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--binary', type=Path, default=Path('target/release/pm-engine'))
p.add_argument('--legacy-binary', type=Path)
p.add_argument('--cross-read', action='store_true', help='Require the legacy binary to read the final fact chain')
p.add_argument('--output', type=Path)
p.add_argument('--long', action='store_true')
p.add_argument('--crash', action='store_true')
args = p.parse_args()
if args.cross_read and not args.legacy_binary:
    p.error('--cross-read requires --legacy-binary')
engine = args.binary.resolve()
repo = Path(__file__).resolve().parents[1]

def invoke(*words, binary=engine, ok=True):
    result = subprocess.run([str(binary), *map(str, words)], capture_output=True, text=True, timeout=300)
    assert (result.returncode == 0) == ok, (words, result.returncode, result.stderr)
    return json.loads(result.stdout) if ok else result

def write(file, data):
    file.write_text(json.dumps(data, separators=(',', ':')))
    return file

def files(journal):
    return {f.name: hashlib.sha256(f.read_bytes()).hexdigest() for f in journal.glob('*.pmj')}

report = dict(scope='paired-segmented-log', synthetic=True, live_orders=False,
              binary_sha256=hashlib.sha256(engine.read_bytes()).hexdigest(), platform=platform.platform())
begin = time.monotonic()
with tempfile.TemporaryDirectory(prefix='pm-paired-log-') as temporary:
    home = Path(temporary); journal = home/'journal'
    cfg = json.loads((repo/'fixtures/paired/config.json').read_text())
    cfg.update(markets=[], optimistic=True, cash_micros=10_000_000)
    cfg['params']['shrink_ppt'] = 10**12
    legacy = args.legacy_binary.resolve() if args.legacy_binary else engine
    invoke('paired-init', journal, write(home/'config.json', cfg), binary=legacy)
    policy = dict(version=1, symbols=['btc'], gamma_origin='https://gamma-api.polymarket.com',
                  data_origin='https://data-api.polymarket.com', book_provider=[7]*32,
                  quote_delay_s=0, quote_cutoff_s=0, settlement_delay_ms=1000)
    condition = '0x'+'01'*32
    metadata = dict(id='1',slug='btc-updown-5m-1200',conditionId=condition,version='v1',
                    outcomes=['Up','Down'],outcomePrices=['0.5','0.5'],clobTokenIds=['1','2'],negRisk=False,
                    orderPriceMinTickSize='0.01',orderMinSize='1',endDate='1970-01-01T00:25:00Z',
                    active=True,acceptingOrders=True,enableOrderBook=True,closed=False)
    rows=[]; sequence=0
    def event(at, kind, **kw):
        global sequence
        sequence += 1
        return dict(sequence=sequence, at_ms=at, input=dict(kind=kind, **kw))
    rows.append(event(1_200_000,'cycle_start',policy=policy))
    rows.append(event(1_200_000,'cycle_reply',received_ms=1_200_000,age_ms=0,
                      reply=dict(request=dict(kind='discover',slug=metadata['slug']),status=200,
                                 body=json.dumps(metadata),fault=None)))
    rows.append(event(1_200_000,'reference',symbol='btc',twap=False,
                      points=[[t*1000,100_000_000_000+(8_000_000 if t%2 else 0)] for t in range(1140,1201)]))
    rows.append(event(1_200_000,'reference',symbol='btc',twap=True,points=[[1_200_000,100_000_000_000]]))
    for leg in ('up','down'):
        rows.append(event(1_200_000,'book',market=1,leg=leg,source_ms=1_200_000,bids=[[4000,20_000_000]],asks=[[6000,20_000_000]]))
    rows.extend([event(1_200_000,'resume'),event(1_200_250,'clock')])
    rows.append(event(1_200_251,'trade',market=1,leg='up',source_ms=1_200_251,sell_aggressor=True,price_pips=4000,qty_micros=10_000_000))
    rows.append(event(1_200_252,'pause'))
    prefix = write(home/'prefix.json',dict(version=1,events=rows))
    initial = invoke('paired-apply',journal,prefix,binary=legacy)
    assert initial['balances']['exposure_cash']==6_000_000 and len(initial['executions'])==1
    # Large, validly bounded public HTTP failures: raw evidence consumes space,
    # while the unresolved position must remain locked. No network is opened.
    request=dict(kind='resolve',condition=[1]*32)
    error=dict(request=request,status=503,body='x'*131_000,fault=None)
    for _ in range(9):
        batch=[event(1_500_000,'cycle_reply',received_ms=1_500_000,age_ms=0,reply=error) for _ in range(64)]
        view=invoke('paired-apply',journal,write(home/'batch.json',dict(version=1,events=batch)))
    assert view['journal']['bytes']>64*1024*1024 and view['journal']['segments']>=2
    assert view['balances']['exposure_cash']==6_000_000
    assert view['balances']['settled_cash']==10_000_000 and view['realized_pnl_micros']==0
    assert view['executions'][0]['status']=='provisional'
    sealed_name=sorted(files(journal))[0]; sealed_hash=files(journal)[sealed_name]
    target=100_100 if args.long else 5_000
    while sequence<target:
        batch=[event(1_500_000,'clock') for _ in range(min(4096,target-sequence))]
        view=invoke('paired-apply',journal,write(home/'batch.json',dict(version=1,events=batch)))
    assert view['sequence']==target and view['journal']['input_cache_limit']==4096
    assert view['balances']['exposure_cash']==6_000_000
    before=files(journal)
    retried=invoke('paired-apply',journal,prefix)
    assert retried==view and files(journal)==before
    wrong=copy.deepcopy(rows[0]);wrong['input']['policy']['quote_delay_s']=1
    invoke('paired-apply',journal,write(home/'wrong.json',dict(version=1,events=[wrong])),ok=False)
    assert files(journal)==before
    assert invoke('paired-info',journal)==view
    replay=invoke('paired-resim',journal)
    assert replay['resimulation_verified'] and replay['state_sha256']==view['state_sha256']
    report['before_payout']=dict(sequence=sequence,state_sha256=view['state_sha256'],journal=view['journal'],
                                  exposure_cash=6_000_000,settled_cash=10_000_000)
    result=dict(data=[dict(condition_id=condition,status='resolved',payouts=[1_000_000,0],
                            resolved_at='1970-01-01T00:25:00Z',resolved_block=100,
                            transaction_hash='0x'+'07'*32,log_index='0',market_type='BINARY',resolution_source='reported')])
    payout=event(1_501_000,'cycle_reply',received_ms=1_501_000,age_ms=0,
                 reply=dict(request=request,status=200,body=json.dumps(result),fault=None))
    payout_file=write(home/'payout.json',dict(version=1,events=[payout]))
    if args.crash:
        env=dict(os.environ,PM_ENGINE_PAUSE_AT='after-paired-payout-commit')
        proc=subprocess.Popen([str(engine),'paired-apply',str(journal),str(payout_file)],env=env,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
        lines=queue.Queue()
        threading.Thread(target=lambda: lines.put(proc.stdout.readline()),daemon=True).start()
        try: assert lines.get(timeout=30).strip()=='CHECKPOINT after-paired-payout-commit'
        finally:
            proc.kill(); proc.wait(timeout=10)
        assert proc.returncode==-9
        final=invoke('paired-info',journal)
    else: final=invoke('paired-apply',journal,payout_file)
    assert final['balances']['settled_cash']==16_000_000 and final['balances']['exposure_cash']==16_000_000
    assert final['realized_pnl_micros']==6_000_000 and len(final['executions'])==1
    assert all(i['settled']==0 for i in final['balances']['inventories'])
    before=files(journal)
    assert invoke('paired-apply',journal,payout_file)==final
    assert invoke('paired-apply',journal,prefix)==final
    assert files(journal)==before and before[sealed_name]==sealed_hash
    assert invoke('paired-resim',journal)['state_sha256']==final['state_sha256']
    if args.cross_read:
        assert invoke('paired-info',journal,binary=legacy)==final
        assert invoke('paired-resim',journal,binary=legacy)['state_sha256']==final['state_sha256']
        assert files(journal)==before
    sizes={f.name:f.stat().st_size for f in journal.glob('*.pmj')}
    assert len(sizes)==final['journal']['segments']
    assert sum(sizes.values())==final['journal']['bytes']
    assert all(0<n<=64*1024*1024 for n in sizes.values())
    report.update(after_payout=dict(sequence=sequence,state_sha256=final['state_sha256'],journal=final['journal'],
                                   settled_cash=16_000_000,realized_pnl_micros=6_000_000),
                  segment_sizes=sizes,
                  input_retry_verified=True,sealed_bytes_unchanged=True,recovery_resimulation_identical=True,
                  legacy_prefix=bool(args.legacy_binary),killed_after_payout=args.crash)
    if args.cross_read:
        report['old_reader_fact_chain_compatible'] = True
report['elapsed_s']=round(time.monotonic()-begin,3)
if args.output: args.output.write_text(json.dumps(report,indent=2,sort_keys=True)+'\n')
print(json.dumps(report,sort_keys=True))
