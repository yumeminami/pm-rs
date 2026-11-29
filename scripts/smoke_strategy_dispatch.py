#!/usr/bin/env python3
"""Policy-generated authenticated orders, shared money and no-resend recovery.

Uses only public EOA fixture credentials and loopback peers. Every dynamic
signature is independently checked by a separate pinned, network-disabled SDK.
This is recorded-input dispatch evidence, not a production stream service test.
"""
import argparse
import base64
import hashlib
import hmac
import json
import os
import selectors
import subprocess
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from socketserver import TCPServer

p = argparse.ArgumentParser()
p.add_argument('--binary',type=Path,required=True)
p.add_argument('--legacy-binary',type=Path,required=True)
p.add_argument('--compat-binary',type=Path,help='Prior auto-strategy reader for unchanged recorded-input journals')
p.add_argument('--sdk-python',type=Path,required=True)
p.add_argument('--crash',action='store_true')
p.add_argument('--output',type=Path,required=True)
a = p.parse_args()
root = Path(__file__).resolve().parents[1]
row = next(r for r in json.loads((root/'docs/evidence/signing/portfolio_vectors.json').read_text())['rows']
           if r['mode']=='eoa' and r['kind']=='portfolio')
f = row['fields']
tokens = json.loads((root/'fixtures/market_position_5m.json').read_text())['positionIds']
creds = json.loads((root/'fixtures/discovery_auth.json').read_text())['credentials']
creds['address'] = row['authorizer']
identity = dict(protocol_version=3,chain_id=137,exchange=row['exchange'],signature_type=0,maker=f['maker'],
                signer=row['authorizer'],builder=f['builder'],metadata=f['metadata'])
topic = json.loads((root/'fixtures/ctf_v2_receipts.json').read_text())['topic']
pusd, positions = '0xc011a7e12a19f7b1f670d46f03b03f3342e82dfb','0x006f54f7f9a22e0000cc2ab60031000000ae9fef'
def word(n): return format(n,'064x')
with tempfile.TemporaryDirectory(prefix='pm-strategy-dispatch-') as directory:
    work = Path(directory)
    keys = work/'credentials'; keys.mkdir(mode=0o700)
    key = keys/'pm-signing-key'; key.write_text(row['private_key']); key.chmod(0o600)
    api = work/'api.json'; api.write_text(json.dumps(creds)); api.chmod(0o600)
    env = dict(os.environ,CREDENTIALS_DIRECTORY=str(keys)); env.pop('PM_ENGINE_PAUSE_AT',None)
    orders, settled, errors, servers = {},set(),[],[]
    counts = dict(post=0,get=0,delete=0,receipts=0,sdk=0)
    oracle_error = (work/'oracle-error.log').open('w+')
    oracle = subprocess.Popen([str(a.sdk_python),str(root/'scripts/verify_strategy_request.py'),'--stream'],
        stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=oracle_error,text=True,bufsize=1)
    def oracle_line():
        with selectors.DefaultSelector() as ready:
            ready.register(oracle.stdout,selectors.EVENT_READ)
            assert ready.select(5), 'offline SDK verifier stalled'
        line=oracle.stdout.readline()
        if not line:
            oracle_error.flush(); oracle_error.seek(0)
            raise AssertionError(oracle_error.read())
        return line
    assert oracle_line().strip()=='READY'
    start, seed_at = 0, 0
    sample = dict(height=99,hash='0x'+'03'*32,timestamp=int(time.time())-10,cash=10_000_000)
    def run(action,*args,binary=None,refuse=None,crash=None):
        cmd = [str((binary or a.binary).resolve()),action,str(work/'account'),*map(str,args)]
        if crash:
            proc = subprocess.Popen(cmd,text=True,stdout=subprocess.PIPE,stderr=subprocess.PIPE,env=dict(env,PM_ENGINE_PAUSE_AT=crash))
            try: out,err = proc.communicate(timeout=6)
            except subprocess.TimeoutExpired:
                proc.kill(); out,err = proc.communicate(timeout=3)
                assert proc.returncode==-9 and 'CHECKPOINT '+crash in out,(out,err)
                return
            raise AssertionError(('missing crash hook',out,err))
        proc = subprocess.run(cmd,text=True,capture_output=True,env=env,timeout=15)
        assert not errors,errors
        if refuse:
            assert proc.returncode!=0 and refuse in proc.stderr,(proc.stdout,proc.stderr)
            return
        assert proc.returncode==0,(action,proc.stderr)
        return json.loads(proc.stdout)
    def receipt(token):
        index = tokens.index(token)+1
        digest = orders[token]['digest']
        block,tx = '0x'+f'{3+index:02x}'*32,'0x'+f'{0x32+index:02x}'*32
        data = '0x'+''.join(word(n) for n in (0,int(token),190_000,500_000,1000))+f['builder'][2:]+f['metadata'][2:]
        logs = [dict(address=row['exchange'],topics=[topic,digest,'0x'+f['maker'][2:].rjust(64,'0'),'0x'+'00'*12+'66'*20],
                     data=data,blockHash=block,blockNumber=hex(99+index),transactionHash=tx,logIndex=hex(i),removed=False) for i in range(2)]
        return dict(transactionHash=tx,blockHash=block,blockNumber=hex(99+index),status='0x1',logs=logs)
    class Handler(BaseHTTPRequestHandler):
        def log_message(self,*args): pass
        def send(self,value):
            body=json.dumps(value).encode(); self.send_response(200); self.send_header('Content-Length',str(len(body)))
            self.end_headers(); self.wfile.write(body)
        def handle_request(self):
            try: self.respond()
            except Exception as exc:
                errors.append(repr(exc)); self.send(dict(error=repr(exc)))
        do_POST=do_GET=do_DELETE=handle_request
        def respond(self):
            body=self.rfile.read(int(self.headers.get('Content-Length','0')))
            if self.path=='/time': self.send(int(time.time())); return
            if self.path.startswith('/order') or self.path.startswith('/data/'):
                signed=(self.headers['POLY_TIMESTAMP']+self.command+self.path).encode()+body
                sig=base64.urlsafe_b64encode(hmac.new(base64.urlsafe_b64decode(creds['api_secret']),signed,hashlib.sha256).digest()).decode()
                assert hmac.compare_digest(sig,self.headers['POLY_SIGNATURE']) and self.headers['POLY_ADDRESS']==row['authorizer']
                counts[self.command.lower()]+=1
                if self.command=='POST':
                    request=json.loads(body); fields=request['order']; token=fields['tokenId']
                    assert token in tokens and token not in orders
                    assert request['postOnly'] and request['orderType']=='GTD' and request['owner']==creds['api_key']
                    assert fields['maker']==f['maker'] and fields['side']=='BUY'
                    assert int(fields['makerAmount'])==400_000 and int(fields['takerAmount'])==1_000_000
                    assert int(fields['expiration'])==start+300 and int(fields['timestamp'])>=seed_at and int(fields['salt'])>0
                    oracle.stdin.write(json.dumps(dict(request=request,fixture=row))+'\n'); oracle.stdin.flush()
                    digest=json.loads(oracle_line())['digest']; counts['sdk']+=1
                    orders[token]=dict(digest=digest,request=request)
                    self.send(dict(success=True,orderID=digest,status='LIVE')); return
                assert self.command=='GET','no cancel expected in fixture'
                token,order=next((t,o) for t,o in orders.items() if self.path=='/data/order/'+o['digest'])
                self.send(dict(id=order['digest'],status='MATCHED' if token in settled else 'LIVE',asset_id=token,
                    side='BUY',price='0.40',original_size='1',size_matched='1' if token in settled else '0',
                    expiration=str(start+300),owner=creds['api_key'],maker_address=f['maker'],order_type='GTD')); return
            req=json.loads(body); method,params=req['method'],req['params']
            if method=='eth_chainId': result='0x89'
            elif self.path.startswith('/receipt/'):
                token=tokens[int(self.path.rsplit('/',1)[1])-1]; proof=receipt(token); counts['receipts']+=1
                if method=='eth_getTransactionReceipt': assert params==[proof['transactionHash']]; result=proof
                else: assert method=='eth_getBlockByNumber'; result=dict(number=proof['blockNumber'],hash=proof['blockHash'])
            elif method=='eth_getBlockByNumber': result=dict(number=hex(sample['height']),hash=sample['hash'],timestamp=hex(sample['timestamp']))
            else:
                assert self.path=='/rpc' and method=='eth_call'
                assert params[1]==dict(blockHash=sample['hash'],requireCanonical=True)
                data=params[0]['data']; selector=data[2:10]
                assert selector in ('70a08231','00fdd58e','dd62ed3e','e985e9c5') and data[10:74]==f['maker'][2:].rjust(64,'0')
                assert params[0]['to']==(pusd if selector in ('70a08231','dd62ed3e') else positions)
                amount={'70a08231':sample['cash'],'dd62ed3e':5_000_000,'e985e9c5':1,'00fdd58e':0}[selector]
                result='0x'+word(amount)
            self.send(dict(jsonrpc='2.0',id=req['id'],result=result))
    class Server(ThreadingHTTPServer):
        def server_bind(self):
            TCPServer.server_bind(self); self.server_name,self.server_port=self.server_address
    try:
        origins=[]
        for _ in range(3):
            server=Server(('127.0.0.1',0),Handler); thread=threading.Thread(target=server.serve_forever,daemon=True); thread.start()
            servers.append((server,thread)); origins.append('http://127.0.0.1:'+str(server.server_port))
        clob=work/'clob.json'; clob.write_text(json.dumps(dict(endpoint=origins[0],credentials_file=api.name)))
        identity_file=work/'identity.json'; identity_file.write_text(json.dumps(identity))
        portfolio=work/'portfolio.json'; portfolio.write_text(json.dumps(dict(version=1,instruments=[dict(token=t,tick='0.01') for t in tokens])))
        providers=work/'providers.json'; providers.write_text(json.dumps(dict(providers=[o+'/rpc' for o in origins[1:]])))
        run('init-portfolio',10_000_000,portfolio,identity_file,clob)
        run('check-clock')
        for token in tokens:
            for _ in range(2): run('reconcile-balances',token,providers)
            run('check-authorizations',token,providers)
        start=int(time.time())-100
        config=dict(paired_version=1,policy='r4-local-fixed-v1',parameter_ref='process-fixture',cash_micros=10_000_000,optimistic=False,
            markets=[dict(id=1,symbol='btc',start_s=start,quote_start_s=start,quote_end_s=start+300,up=tokens[0],down=tokens[1],tick_pips=100,min_qty_micros=1_000_000)],
            params=dict(shrink_ppt=10**12,delta_ppt=20*10**9,maker_edge_ppt=50*10**9,taker_edge_ppt=50*10**9,fee_rate_ppt=64*10**9,
                base_qty_micros=1_000_000,market_net_micros=100_000_000,market_cost_micros=100_000_000,total_net_micros=200_000_000,total_cost_micros=100_000_000))
        path=work/'strategy.json'; path.write_text(json.dumps(config)); state=run('auto-bind',path)
        event_file=work/'event.json'
        def event(input,crash=None):
            current=run('info')['automation']
            value=dict(sequence=current['sequence']+1,at_ms=max(current['at_ms'],time.time_ns()//1_000_000),input=input)
            event_file.write_text(json.dumps(value))
            return run('auto-apply',event_file,crash=crash)
        seed_at=time.time_ns()//1_000_000
        def references():
            now_s=int(time.time())
            event(dict(kind='reference',symbol='btc',twap=False,points=[[s*1000,100_000_000_000+(8_000_000 if s%2 else 0)] for s in range(now_s-20,now_s+1)]))
            event(dict(kind='reference',symbol='btc',twap=True,points=[[start*1000,100_000_000_000]]))
        def books():
            for leg in ('up','down'): event(dict(kind='book',market=1,leg=leg,source_ms=time.time_ns()//1_000_000,bids=[[4000,20_000_000]],asks=[[6000,20_000_000]]))
        references(); books()
        source_crashes=[]
        if a.crash:
            for checkpoint,increment in [('before-automation-commit',0),('after-automation-commit',1)]:
                references(); books()
                previous=run('info')['automation']['sequence']
                event(dict(kind='resume'),crash=checkpoint)
                recovered=run('info')
                assert recovered['automation']['sequence']==previous+increment
                assert recovered['automation']['paused']==(increment==0) and counts['post']==0
                assert len(recovered['orders'])==2*increment
                assert sum(o['held'] for o in recovered['orders'])==816_384*increment
                source_crashes.append(checkpoint)
            event(dict(kind='restart'))
            assert sum(o['held'] for o in run('info')['orders'])==0
            references(); books()
        state=event(dict(kind='resume'))
        active_ids=[o['id'] for o in state['orders'] if o.get('unsigned') and o['held']>0]
        assert len(active_ids)==2
        assert state['available_cash_micros']==4_183_616 and state['cash_micros']==10_000_000
        assert len([s for s in state['automation']['decisions']['steps'] if s['taker'] and s['reason']=='budget_fok_requires_explicit_risk_profile'])==2
        run('recover-clob',clob)
        assert counts['get']==0 and counts['post']==0, 'unsigned reservations reached exchange lookup'
        time.sleep(.27)
        run('auto-dispatch-clob',clob)
        assert counts['post']==1,counts
        books()
        run('auto-dispatch-clob',clob,crash='after-response-commit' if a.crash else None)
        assert counts['post']==2 and counts['sdk']==2,(counts,errors)
        key.unlink()
        replay=run('info'); assert not any(o.get('unsigned',False) and o['held']>0 for o in replay['orders'])
        run('recover-clob',clob); assert counts['post']==2
        for index,token in enumerate(tokens,1):
            proof=receipt(token); receipt_file=work/'receipts.json'
            receipt_file.write_text(json.dumps(dict(providers=[o+'/receipt/'+str(index) for o in origins[1:]])))
            state=run('settle',active_ids[index-1],proof['transactionHash'],receipt_file); settled.add(token)
        run('recover-clob',clob)
        state=run('info')
        assert state['cash_micros']==9_236_000 and state['cash_fees_micros']==4_000
        assert state['available_cash_micros']==4_236_000
        assert {v['token']:v['inventory_micros'] for v in state['instruments']}=={t:1_000_000 for t in tokens}
        before=[p.read_bytes() for p in sorted((work/'account').glob('*.pmj'))]
        run('info',binary=a.legacy_binary,refuse='Json')
        assert before==[p.read_bytes() for p in sorted((work/'account').glob('*.pmj'))]
        api.unlink(); clob.unlink(); identity_file.unlink()
        assert run('auto-resimulate')==state
        if a.compat_binary:
            assert run('info',binary=a.compat_binary)==state
            assert run('auto-resimulate',binary=a.compat_binary)==state
            assert before==[p.read_bytes() for p in sorted((work/'account').glob('*.pmj'))]
        a.output.parent.mkdir(parents=True,exist_ok=True)
        report=dict(engine_sha256=hashlib.sha256(a.binary.read_bytes()).hexdigest(),counts=counts,cash_micros=state['cash_micros'],
            cash_fees_micros=state['cash_fees_micros'],available_cash_micros=state['available_cash_micros'],
            inventories=[v['inventory_micros'] for v in state['instruments']],
            signed_makers=2,shared_hold_micros=816_384,v3_takers_held=True,offline_resimulation=True,no_resend=True,
            old_reader_refused=True,response_commit_sigkill=a.crash,source_commit_sigkills=source_crashes,
            unsigned_recovery_no_lookup=True,production_placement_qualified=state['live_placement_qualified'])
        if a.compat_binary:
            report['recorded_input_prior_reader_equal']=True
            report['prior_reader_sha256']=hashlib.sha256(a.compat_binary.read_bytes()).hexdigest()
        a.output.write_text(json.dumps(report,indent=2)+'\n'); print(json.dumps(report))
    finally:
        for server,thread in servers: server.shutdown(); server.server_close(); thread.join(timeout=2)
        oracle.kill(); oracle.communicate(timeout=3); oracle_error.close()
