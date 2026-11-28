#!/usr/bin/env python3
"""Real paired service with independent HTTP/WS peers and a prior-window fill.

The journal prefix is recorded normalized input; the running owner discovers and
trades the current window. --rollover also crosses an actual wall-clock boundary.
--crash kills after durable payout, then checks offline recovery without network.
"""
import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import queue
import re
import socket
import struct
import subprocess
import shutil
import sys
import tempfile
import threading
import time
from datetime import datetime, timezone
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse, parse_qs

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--binary', type=Path, default=Path('target/debug/pm-engine'))
p.add_argument('--offline-binary', type=Path)
p.add_argument('--output', type=Path)
p.add_argument('--crash', action='store_true')
p.add_argument('--rollover', action='store_true')
args = p.parse_args()
engine = args.binary.resolve()
ctl = engine.with_name('pm-ctl')
repo = Path(__file__).resolve().parents[1]
start = int(time.time()) // 300 * 300
if start + 300 - time.time() < 50:
    # A routine proof needs enough time for explicit metadata fault/recovery.
    time.sleep(start + 300 - time.time() + 0.1)
    start += 300
stop = threading.Event()
peers, errors, processes, requests = [], [], [], []
mode = 'normal'
secrets = {k: 'cycle-fake-canary-' + k for k in ('api_key','secret','passphrase','chainlink_api_key')}

def ms(): return time.time_ns() // 1_000_000
def iso(t): return datetime.fromtimestamp(t, timezone.utc).isoformat().replace('+00:00','Z')
def condition(at): return '0x' + f'{at:064x}'
def tokens(at): return [str(at*2), str(at*2+1)]
def meta(at):
    return dict(id=str(at),slug=f'btc-updown-5m-{at}',conditionId=condition(at),version='v1',
        outcomes=['Up','Down'],outcomePrices=['0.5','0.5'],clobTokenIds=tokens(at),negRisk=False,
        orderPriceMinTickSize='0.01',orderMinSize='1',endDate=iso(at+300),active=True,
        acceptingOrders=True,enableOrderBook=True,closed=False)
def result(at):
    return dict(data=[dict(condition_id=condition(at),status='resolved',payouts=[1_000_000,0],
        resolved_at=iso(at+300),resolved_block=100,transaction_hash='0x'+'07'*32,
        log_index='0',resolution_source='reported')])
def packet(data, opcode=1):
    if not isinstance(data, bytes): data=json.dumps(data,separators=(',',':')).encode()
    n=len(data)
    return bytes([128|opcode])+(bytes([n]) if n<126 else b'\x7e'+struct.pack('!H',n) if n<65536 else b'\x7f'+struct.pack('!Q',n))+data

class Peer(BaseHTTPRequestHandler):
    protocol_version='HTTP/1.1'
    def log_message(self,*_): pass
    def send(self,data,opcode=1): self.wfile.write(packet(data,opcode)); self.wfile.flush()
    def snapshot(self):
        at=int(self.token)//2
        self.send(dict(event_type='book',market=condition(at),asset_id=self.token,timestamp=str(ms()),
            bids=[dict(price='0.4',size='20')],asks=[dict(price='0.6',size='20')],tick_size='0.01'))
    def reference(self,channel,initial=False):
        self.seq[channel]=self.seq.get(channel,0)+1
        now=ms(); twap=channel.endswith('twap')
        payload=dict(symbol='btcusd',source='chainlink')
        if twap: payload['window_seconds']=60
        times=range(now//1000-(360 if twap else 60),now//1000+1) if initial else [now//1000]
        points=[dict(timestamp=t*1000,value=1.0,full_accuracy_value=str(100000+(8 if not twap and t%2 else 0))) for t in times]
        if initial: payload['data']=points
        else: payload.update(points[0])
        v=dict(v=1,channel=channel,seq=self.seq[channel],ts=now,payload=payload)
        if initial: v['snapshot']=True
        self.send(v)
    def text(self,raw):
        if raw==b'PING': self.send(b'PONG'); return
        v=json.loads(raw)
        if self.path=='/ws/market':
            assert v['type']=='market' and len(v['assets_ids'])==1
            self.token=v['assets_ids'][0]; self.snapshot(); return
        if v['op']=='auth':
            assert v['auth']==dict(apiKey=secrets['api_key'],secret=secrets['secret'],passphrase=secrets['passphrase'])
            assert v['chainlink_api_key']==secrets['chainlink_api_key']
            self.send(dict(op='authed',rid=v['rid']))
        elif v['op']=='subscribe':
            sub=v['subscriptions'][0]; ch=sub['channel']
            assert sub['filter']['provider']=='chainlink'
            self.send(dict(op='subscribed',rid=v['rid'],channel=ch,provider='chainlink'))
            self.reference(ch,True)
        elif v['op']=='ping': self.send(dict(op='pong',rid=v['rid']))
        else: raise AssertionError(v)
    def do_GET(self):
        self.close_connection=True
        try:
            assert not self.headers.get('Authorization')
            if self.path not in ('/ws','/ws/market'):
                requests.append(self.path)
                status=200
                if self.path.startswith('/markets/slug/btc-updown-5m-'):
                    at=int(self.path.rsplit('-',1)[1]); value=meta(at)
                    if at==start and mode=='bad': value['conditionId']='0x'+'09'*32
                    if at==start and mode=='slow': time.sleep(1.3)
                elif self.path.startswith('/v2/resolutions?'):
                    at=int(parse_qs(urlparse(self.path).query)['condition'][0],16)
                    value=result(at) if at+300 <= time.time() else dict(data=[])
                    if at==start-300 and mode=='conflict': value['data'][0]['payouts']=[0,1_000_000]
                else: status=404; value={}
                raw=json.dumps(value).encode()
                self.send_response(status); self.send_header('Content-Type','application/json')
                self.send_header('Content-Length',str(len(raw))); self.end_headers(); self.wfile.write(raw); return
            key=self.headers['Sec-WebSocket-Key']
            accept=base64.b64encode(hashlib.sha1((key+'258EAFA5-E914-47DA-95CA-C5AB0DC85B11').encode()).digest()).decode()
            self.send_response(101); self.send_header('Upgrade','websocket'); self.send_header('Connection','Upgrade')
            self.send_header('Sec-WebSocket-Accept',accept); self.end_headers(); self.wfile.flush()
            self.token=None; self.seq={}; self.closed=False; self.end_reason='running'; self.commands=queue.Queue(); peers.append(self)
            self.connection.settimeout(.02); pending=bytearray(); tick=0; ref=0
            while not stop.is_set():
                now=time.monotonic()
                if self.token and now-tick>.3: self.snapshot(); tick=now
                if self.seq and now-ref>1:
                    for ch in list(self.seq): self.reference(ch)
                    ref=now
                while not self.commands.empty():
                    command=self.commands.get_nowait()
                    assert command=='trade'
                    self.send(dict(event_type='last_trade_price',market=condition(int(self.token)//2),asset_id=self.token,
                        timestamp=str(ms()),side='SELL',price='0.4',size='10',fee_rate_bps='0'))
                try: chunk=self.connection.recv(65536)
                except (TimeoutError,socket.timeout): continue
                if not chunk: self.end_reason='client EOF'; break
                pending.extend(chunk)
                while len(pending)>=2:
                    n=pending[1]&127; head=2
                    if n==126:
                        if len(pending)<4: break
                        n=struct.unpack('!H',pending[2:4])[0]; head=4
                    elif n==127:
                        if len(pending)<10: break
                        n=struct.unpack('!Q',pending[2:10])[0]; head=10
                    assert pending[1]&128 and n<131072
                    if len(pending)<head+4+n: break
                    opcode=pending[0]&15; mask=pending[head:head+4]; raw=bytes(x^mask[i%4] for i,x in enumerate(pending[head+4:head+4+n]))
                    del pending[:head+4+n]
                    if opcode==1: self.text(raw)
                    elif opcode==8: self.end_reason='client close'; return
                    elif opcode==9: self.send(raw,10)
        except (BrokenPipeError,ConnectionResetError,TimeoutError,OSError) as e: self.end_reason=repr(e)
        except Exception as e: errors.append(repr(e))
        finally: self.closed=True

def write(path,value): path.write_text(json.dumps(value)); return path
@contextmanager
def workspace():
    # Preserve the failed durable prefix before TemporaryDirectory removes it.
    # Stop this fixture's processes first so the evidence cannot keep changing.
    with tempfile.TemporaryDirectory(prefix='pm-cycle-') as temporary:
        try:
            yield temporary
        except BaseException:
            for child in processes:
                if child.poll() is None: child.kill(); child.wait(timeout=10)
            if args.output: args.output.parent.mkdir(parents=True,exist_ok=True)
            evidence=Path(tempfile.mkdtemp(prefix='pm-cycle-failed-',
                dir=args.output.parent if args.output else None))
            home=Path(temporary)
            for name in ('journal','stdout','stderr','config.json','sources.json'):
                source=home/name
                if source.is_dir(): shutil.copytree(source,evidence/name)
                elif source.is_file(): shutil.copy2(source,evidence/name)
            print(f'Cycle failure evidence retained at {evidence}',file=sys.stderr)
            raise
def invoke(command,*rest,binary=engine):
    r=subprocess.run([str(binary),command,*map(str,rest)],capture_output=True,text=True,timeout=30)
    assert r.returncode==0,(command,r.stdout[-1500:],r.stderr[-1500:])
    return json.loads(r.stdout)
def wait(check,label,timeout=25):
    end=time.monotonic()+timeout
    while time.monotonic()<end:
        assert not errors,errors
        if check(): return
        time.sleep(.05)
    raise AssertionError(label)

server=ThreadingHTTPServer(('127.0.0.1',0),Peer); server.daemon_threads=True
threading.Thread(target=server.serve_forever,daemon=True).start()
origin=f'http://127.0.0.1:{server.server_port}'
ws=f'ws://127.0.0.1:{server.server_port}/ws/market'
report=dict(profile='crash' if args.crash else 'rollover' if args.rollover else 'normal',
    binary_sha256=hashlib.sha256(engine.read_bytes()).hexdigest(),live_orders=False)
try:
    with workspace() as temporary:
        home=Path(temporary); journal=home/'journal'; sock=home/'control.sock'
        config=json.loads((repo/'fixtures/paired/config.json').read_text()); config['markets']=[]
        config['params']['shrink_ppt']=10**12
        invoke('paired-init',journal,write(home/'config.json',config))
        public=dict(version=1,symbols=['btc'],gamma_origin=origin,data_origin=origin,
            book_provider=list(hashlib.sha256(ws.encode()).digest()),quote_delay_s=0,quote_cutoff_s=0,settlement_delay_ms=1000)
        prev=start-300; at=prev*1000; events=[]
        def event(t,kind,**kw): events.append(dict(sequence=len(events)+1,at_ms=t,input=dict(kind=kind,**kw)))
        event(at,'cycle_start',policy=public)
        event(at,'cycle_reply',received_ms=at,age_ms=0,reply=dict(request=dict(kind='discover',slug=f'btc-updown-5m-{prev}'),status=200,body=json.dumps(meta(prev)),fault=None))
        event(at,'reference',symbol='btc',twap=False,points=[[t*1000,100_000_000_000+(8_000_000 if t%2 else 0)] for t in range(prev-60,prev+1)])
        event(at,'reference',symbol='btc',twap=True,points=[[at,100_000_000_000]])
        for leg in ('up','down'): event(at,'book',market=prev,leg=leg,source_ms=at,bids=[[4000,20_000_000]],asks=[[6000,20_000_000]])
        event(at,'resume'); event(at+250,'clock')
        event(at+251,'trade',market=prev,leg='up',source_ms=at+251,sell_aggressor=True,price_pips=4000,qty_micros=10_000_000)
        event(at+252,'pause')
        initial=invoke('paired-apply',journal,write(home/'prefix.json',dict(version=1,events=events)))
        assert initial['balances']['exposure_cash']==6_000_000
        creds=write(home/'credentials.json',secrets); creds.chmod(0o600)
        sources=dict(version=1,reference=dict(version=1,endpoint=f'ws://127.0.0.1:{server.server_port}/ws',symbols=['btcusd']),credentials_file=creds.name,markets=[],
            cycle={k:v for k,v in public.items() if k in ('gamma_origin','data_origin','quote_delay_s','quote_cutoff_s','settlement_delay_ms')})
        sources['cycle']['market_endpoint']=ws
        sourcefile=write(home/'sources.json',sources)
        out=open(home/'stdout','w'); err=open(home/'stderr','w')
        env=os.environ.copy()
        if args.crash: env['PM_ENGINE_PAUSE_AT']='after-paired-payout-commit'
        proc=subprocess.Popen([str(engine),'paired-serve',str(journal),str(sourcefile),str(sock)],stdout=out,stderr=err,env=env)
        processes.append(proc); serial=0
        def control(action='info',**kw):
            global serial
            serial+=1
            command=[str(ctl),action,str(sock)]
            if action!='info': command += ['1',f'cycle-{serial}',*[v.replace(' ','-') for v in kw.values()]]
            r=subprocess.run(command,capture_output=True,text=True,timeout=5)
            assert r.returncode==0,(r.stdout,r.stderr,(home/'stderr').read_text())
            response=json.loads(r.stdout)
            assert response['ok'],response
            if action=='info':
                clock=response['data']['local_clock']
                assert clock['mode']=='sampled-local-utc' and clock['fault'] is None,clock
                assert clock['pair_uncertainty_ns']==50_000_000 and clock['max_anchor_age_ns']==30_000_000_000,clock
                assert 0<=clock['sampled_wall_ns']-clock['anchor_wall_ns']<=clock['max_anchor_age_ns'],clock
                assert clock['exchange_qualified'] is False,clock
                report['sampled_local_clock_checked']=True
            return response['data']
        # The CLI spelling/response contract is shared with the existing stream proof.
        wait(lambda:sock.exists(),'control socket')
        if args.crash:
            wait(lambda:'after-paired-payout-commit' in (home/'stdout').read_text(),'payout checkpoint')
            proc.kill(); proc.wait(timeout=10); assert proc.returncode==-9
        else:
            def ready():
                v=control()
                return v['balances']['settled_cash']==16_000_000 and any(b['binding']['market']==start and b['book']['snapshot_available'] and b['link']['online'] and not b['fenced'] for b in v['sources']['books']) and v['sources']['reference_ready']
            wait(ready,'discovery, resolution, snapshot barriers')
            report['prior_payout_micros']=control()['realized_pnl_micros']; assert report['prior_payout_micros']==6_000_000
            control('resume',approval='synthetic cycle only')
            def live(): return any(o['spec']['market']==start and o['phase']=='live' for o in control()['orders'].values())
            wait(live,'new window quote')
            peer=next(x for x in reversed(peers) if not x.closed and x.token==tokens(start)[0]); peer.commands.put('trade')
            wait(lambda:control()['record_window']['execution_count']==2,'current window fill')
            control('pause',reason='test metadata fencing')
            assert control()['balances']['exposure_cash']==12_000_000
            references=[x for x in peers if x.path=='/ws' and not x.closed]
            mode='slow'; before=len(requests)
            wait(lambda:f'/markets/slug/btc-updown-5m-{start}' in requests[before:],'slow HTTP started')
            control_start=time.monotonic(); control()
            delay=time.monotonic()-control_start
            assert delay<1.1,('control waited for a 1.3s HTTP response',delay)
            report['control_during_slow_http_ms']=round(delay*1000,2)
            mode='bad'
            wait(lambda:all(b['binding']['market']!=start for b in control()['sources']['books']),'changed identity fenced')
            mode='normal'
            wait(lambda:any(b['binding']['market']==start for b in control()['sources']['books']),'metadata recovery')
            current_references=[x for x in peers if x.path=='/ws' and not x.closed]
            if current_references!=references:
                diagnostic=dict(info=control(),peer_count=len(current_references),previous_peer_count=len(references),
                    reference_peers=[dict(closed=x.closed,end_reason=x.end_reason) for x in peers if x.path=='/ws'],
                    journal_faults=sorted(set(x.decode() for x in re.findall(rb'"fault":"([^"]+)"',(journal/'seg-00000000000000000001.pmj').read_bytes()))))
                if args.output: args.output.with_suffix('.failed.json').write_text(json.dumps(diagnostic,indent=2))
                raise AssertionError(('reference connection changed',diagnostic['journal_faults'],diagnostic['info']['sources']['reference_link']))
            assert control()['paused']
            report['reference_survived_rotation']=True
            if args.rollover:
                control('resume',approval='synthetic boundary only')
                wait(lambda:time.time()>=start+301,'wall boundary',timeout=310)
                wait(lambda:control()['balances']['settled_cash']==22_000_000,'current window payout')
                wait(lambda:any(o['spec']['market']==start+300 and o['phase']=='live' for o in control()['orders'].values()),'next window live')
                v=control(); assert v['realized_pnl_micros']==12_000_000
                report['wall_clock_rollover']=True
                report['second_payout_cash_micros']=v['balances']['settled_cash']
            mode='conflict'
            wait(lambda:control()['lifecycle']['halted'],'conflicting public result pauses account')
            assert control()['paused']; report['conflict_paused']=True
            control('shutdown',reason='cycle test complete'); proc.wait(timeout=10); assert proc.returncode==0,(home/'stderr').read_text()
        out.close(); err.close()
        offline=args.offline_binary.resolve() if args.offline_binary else engine
        before_replay=len(requests)
        recovered=invoke('paired-info',journal,binary=offline)
        resim=invoke('paired-resim',journal,binary=offline)
        assert len(requests)==before_replay, 'offline recovery fetched public evidence again'
        assert recovered['state_sha256']==resim['state_sha256'] and resim['resimulation_verified']
        assert recovered['lifecycle']['markets'][str(prev)]['payout']['cash_micros']==10_000_000
        assert recovered['realized_pnl_micros'] in (6_000_000,12_000_000)
        for f in (journal/'seg-00000000000000000001.pmj',home/'stdout',home/'stderr'):
            raw=f.read_bytes()
            assert all(s.encode() not in raw for s in secrets.values())
        assert recovered['lifecycle']['policy']['version']==2
        report.update(resolution_policy=2,market_type_omitted=True,offline_recovery=True,payout_once=True,final_state_sha256=recovered['state_sha256'],public_get_count=len(requests),execution_count=len(recovered['executions']))
finally:
    stop.set(); server.shutdown(); server.server_close()
    for proc in processes:
        if proc.poll() is None: proc.kill(); proc.wait(timeout=10)
assert not errors,errors
if args.output: args.output.parent.mkdir(parents=True,exist_ok=True); args.output.write_text(json.dumps(report,indent=2)+'\n')
print(json.dumps(report,sort_keys=True))
