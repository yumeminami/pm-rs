#!/usr/bin/env python3
"""Automatic V3 FOK through a continuous owner, loopback WS/HTTP and two RPCs.

Public synthetic keys only. Pinned independent SDK checks amounts and signing.
Kill the service with a sent unresolved FOK, restart paused, then discover and
settle an improved-price fill above the share target without a second POST.
"""
import argparse
import base64
import hashlib
import hmac
import json
import os
from pathlib import Path
import selectors
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from urllib.parse import urlsplit, parse_qs
from http.server import BaseHTTPRequestHandler
from socketserver import TCPServer
import strategy_stream_peer as ws

p = argparse.ArgumentParser(description=__doc__)
for name in ('binary','legacy-binary','sdk-python','output'):
    p.add_argument('--'+name,type=Path,required=True)
p.add_argument('--retain-account',type=Path)
a = p.parse_args()
for name in ('binary','legacy_binary','output'):
    setattr(a,name,getattr(a,name).resolve())
# Preserve the venv entry point; resolving its Python symlink loses site-packages.
a.sdk_python = a.sdk_python.absolute()
if a.output.exists() or (a.retain_account and a.retain_account.exists()): p.error('destinations must be new')
a.output.parent.mkdir(parents=True,exist_ok=True)
root = Path(__file__).resolve().parents[1]
row = next(r for r in json.loads((root/'docs/evidence/signing/portfolio_vectors.json').read_text())['rows'] if r['mode']=='eoa' and r['kind']=='portfolio')
fields = row['fields']
tokens = json.loads((root/'fixtures/market_position_5m.json').read_text())['positionIds']
creds = json.loads((root/'fixtures/discovery_auth.json').read_text())['credentials']
creds['address'] = row['authorizer']
pusd, positions = '0xc011a7e12a19f7b1f670d46f03b03f3342e82dfb','0x006f54f7f9a22e0000cc2ab60031000000ae9fef'
topic = json.loads((root/'fixtures/ctf_v2_receipts.json').read_text())['topic']
start = int(time.time())-20
ws.start_s, ws.tokens, ws.ticks = start, tokens, {t:'0.01' for t in tokens}
snapshot = ws.snapshot
def taker_snapshot(token):
    value = snapshot(token)
    # Midpoint .70 => Down FV .30; Down ask .20 has edge. Makers disabled.
    bid, ask = ('0.6','0.8') if token==tokens[0] else ('0.1','0.2')
    value.update(bids=[dict(price=bid,size='20')],asks=[dict(price=ask,size='20')])
    return value
ws.snapshot = taker_snapshot
orders, errors, processes, servers = {}, [], [], []
counts = dict(post=0,get=0,delete=0,sdk=0,receipts=0,pages=0)
settled, cancel_confirmed = False, False
filled_at = None
tx = '0x'+'33'*32
block_time = int(time.time())-2
def word(n): return format(n,'064x')
def block(height):
    timestamp=block_time if height==99 else filled_at
    assert timestamp is not None
    return dict(number=hex(height),hash='0x'+format(height,'064x'),timestamp=hex(timestamp))
def receipt():
    digest = next(iter(orders))
    data = '0x'+''.join(word(n) for n in (0,int(tokens[1]),400_000,4_000_000,30_000))+fields['builder'][2:]+fields['metadata'][2:]
    log = dict(address=row['exchange'],topics=[topic,digest,'0x'+fields['maker'][2:].rjust(64,'0'),'0x'+'00'*12+'66'*20],
        data=data,blockHash=block(100)['hash'],blockNumber='0x64',transactionHash=tx,logIndex='0x0',removed=False)
    return dict(transactionHash=tx,blockHash=block(100)['hash'],blockNumber='0x64',status='0x1',logs=[log])

with tempfile.TemporaryDirectory(prefix='pm-auto-taker-') as directory:
    work = Path(directory)
    keys = work/'credentials'; keys.mkdir(mode=0o700)
    key = keys/'pm-signing-key'; key.write_text(row['private_key']); key.chmod(0o600)
    api = work/'api.json'; api.write_text(json.dumps(creds)); api.chmod(0o600)
    reference = work/'reference.json'; reference.write_text(json.dumps(ws.secrets)); reference.chmod(0o600)
    env = dict(os.environ,CREDENTIALS_DIRECTORY=str(keys)); env.pop('PM_ENGINE_PAUSE_AT',None)
    oracle_log = (work/'oracle.log').open('w+')
    oracle = subprocess.Popen([str(a.sdk_python),str(root/'scripts/verify_strategy_request.py'),'--stream'],
        stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=oracle_log,text=True,bufsize=1)
    def oracle_line():
        with selectors.DefaultSelector() as ready:
            ready.register(oracle.stdout,selectors.EVENT_READ)
            assert ready.select(5),'SDK deadline'
        line = oracle.stdout.readline()
        if not line:
            oracle_log.seek(0); raise AssertionError(oracle_log.read())
        return line
    assert oracle_line().strip()=='READY'
    class Handler(BaseHTTPRequestHandler):
        def log_message(self,*args): pass
        def send(self,value):
            body=json.dumps(value).encode(); self.send_response(200); self.send_header('Content-Length',str(len(body)))
            self.end_headers(); self.wfile.write(body)
        def handle_request(self):
            try: self.respond()
            except (BrokenPipeError,ConnectionResetError): pass
            except Exception as exc: errors.append(repr(exc)); self.send(dict(error=repr(exc)))
        do_POST=do_GET=do_DELETE=handle_request
        def respond(self):
            body=self.rfile.read(int(self.headers.get('Content-Length','0'))); path=urlsplit(self.path)
            if path.path=='/time': self.send(int(time.time())); return
            if path.path.startswith(('/order','/data/')):
                signed=(self.headers['POLY_TIMESTAMP']+self.command+path.path).encode()+body
                sig=base64.urlsafe_b64encode(hmac.new(base64.urlsafe_b64decode(creds['api_secret']),signed,hashlib.sha256).digest()).decode()
                assert hmac.compare_digest(sig,self.headers['POLY_SIGNATURE']) and self.headers['POLY_ADDRESS']==row['authorizer']
                if path.path=='/data/trades':
                    counts['pages']+=1; q=parse_qs(path.query); data=[]
                    assert q['maker_address']==[fields['maker']]
                    if settled and q['asset_id']==[tokens[1]]:
                        data=[dict(id='improved-budget-fill',taker_order_id=next(iter(orders)),asset_id=tokens[1],side='BUY',
                            size='4',price='0.10',status='TRADE_STATUS_MINED',match_time=str(filled_at),owner=creds['api_key'],
                            maker_address=fields['maker'],trader_side='TAKER',transaction_hash=tx,maker_orders=[])]
                    self.send(dict(limit=100,count=len(data),data=data,next_cursor='LTE=')); return
                counts[self.command.lower()]+=1
                if self.command=='POST':
                    request=json.loads(body); f=request['order']
                    assert not request['postOnly'] and request['orderType']=='FOK' and f['tokenId']==tokens[1]
                    assert f['side']=='BUY' and f['maker']==fields['maker'] and request['owner']==creds['api_key']
                    assert (int(f['makerAmount']),int(f['takerAmount']),int(f['expiration']))==(400_000,2_000_000,0)
                    oracle.stdin.write(json.dumps(dict(request=request,fixture=row,cash='0.4',price='0.2',tick='0.01'))+'\n'); oracle.stdin.flush()
                    digest=json.loads(oracle_line())['digest']; counts['sdk']+=1
                    assert not orders,'repeated automatic FOK'
                    orders[digest]=request
                    self.send(dict(success=True,orderID=digest,status='DELAYED')); return
                if self.command=='DELETE':
                    digest=json.loads(body)['orderID']; assert digest in orders
                    self.send(dict(canceled=[digest])); return
                digest=path.path.rsplit('/',1)[1]; assert digest in orders
                self.send(dict(id=digest,status='MATCHED' if settled else ('CANCELED' if cancel_confirmed else 'LIVE'),
                    asset_id=tokens[1],side='BUY',price='0.20',original_size='2',size_matched='4' if settled else '0',
                    expiration='0',owner=creds['api_key'],maker_address=fields['maker'],order_type='FOK')); return
            req=json.loads(body); method,params=req['method'],req['params']
            if method=='eth_chainId': result='0x89'
            elif method=='eth_getTransactionReceipt':
                assert params[0]==tx; counts['receipts']+=1; result=receipt() if settled else None
            elif method=='eth_getBlockByNumber':
                height=(100 if settled else 99) if params[0]=='finalized' else int(params[0],16)
                result=block(height)
            else:
                assert self.path=='/rpc' and method=='eth_call' and params[1]['requireCanonical']
                height=int(params[1]['blockHash'],16); assert height in (99,100)
                data=params[0]['data']; selector=data[2:10]
                assert data[10:74]==fields['maker'][2:].rjust(64,'0')
                assert params[0]['to']==(pusd if selector in ('70a08231','dd62ed3e') else positions)
                value={'70a08231':9_570_000 if height==100 else 10_000_000,'dd62ed3e':5_000_000,'e985e9c5':1,
                    '00fdd58e':4_000_000 if height==100 and str(int(data[-64:],16))==tokens[1] else 0}[selector]
                result='0x'+word(value)
            self.send(dict(jsonrpc='2.0',id=req['id'],result=result))
    def invoke(binary,*args,refuse=None,allowed_error=None):
        result=subprocess.run([str(binary),*map(str,args)],env=env,text=True,capture_output=True,timeout=30)
        assert not errors and not ws.errors,(errors,ws.errors)
        if refuse:
            assert result.returncode and refuse in result.stderr,(args,result.stdout,result.stderr); return
        if result.returncode and allowed_error:
            response=json.loads(result.stdout)
            assert not response['ok'] and response['code']==allowed_error,(args,result.stdout,result.stderr)
            return response
        assert result.returncode==0,(args,result.stdout,result.stderr)
        return json.loads(result.stdout)
    def run(action,*args): return invoke(a.binary,action,work/'account',*args)
    ctl=a.binary.with_name('pm-ctl'); session=1; request_id=0
    def info(): return invoke(ctl,'info',work/'ctl.sock')['data']
    def command(action,*args):
        global request_id
        request_id+=1
        return invoke(ctl,action,work/'ctl.sock',session,'budget-'+str(request_id),*args)['data']
    def wait(predicate):
        deadline=time.monotonic()+25
        while True:
            state=info()
            if predicate(state): return state
            before_deadline=time.monotonic()<deadline
            if not before_deadline: print(json.dumps(state,indent=2,default=str),file=sys.stderr)
            assert before_deadline,('scenario deadline',counts,state)
            time.sleep(.05)
    def start_service():
        process=subprocess.Popen([str(a.binary),'serve',str(work/'account'),str(work/'service.json')],env=env,
            stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
        processes.append(process)
        with selectors.DefaultSelector() as ready:
            ready.register(process.stdout,selectors.EVENT_READ); assert ready.select(10),'ready deadline'
        line=process.stdout.readline(); assert line,process.stderr.read()
        assert json.loads(line)['runtime']['session']==session
        return process
    def write(name,value):
        path=work/name; path.write_text(json.dumps(value)); return path
    report=dict(status='failed',engine_sha256=hashlib.sha256(a.binary.read_bytes()).hexdigest())
    class Server(ws.Server):
        def server_bind(self):
            TCPServer.server_bind(self)
            self.server_name,self.server_port=self.server_address
    try:
        origins=[]
        for handler in [Handler,Handler,Handler,ws.Peer]:
            server=Server(('127.0.0.1',0),handler); thread=threading.Thread(target=server.serve_forever,daemon=True); thread.start()
            servers.append((server,thread)); origins.append('http://127.0.0.1:'+str(server.server_port))
        clob=write('clob.json',dict(endpoint=origins[0],credentials_file=api.name))
        identity=write('identity.json',dict(protocol_version=3,chain_id=137,exchange=row['exchange'],signature_type=0,
            maker=fields['maker'],signer=row['authorizer'],builder=fields['builder'],metadata=fields['metadata']))
        portfolio=write('portfolio.json',dict(version=1,instruments=[dict(token=t,tick='0.01') for t in tokens]))
        providers=write('providers.json',dict(providers=[o+'/rpc' for o in origins[1:3]]))
        run('init-portfolio',10_000_000,portfolio,identity,clob); run('check-clock')
        for token in tokens:
            for _ in range(2): run('reconcile-balances',token,providers)
            run('check-authorizations',token,providers)
        config=dict(paired_version=1,policy='r4-local-fixed-v1',parameter_ref='budget-service-fixture',cash_micros=10_000_000,optimistic=False,
            markets=[dict(id=1,symbol='btc',start_s=start,quote_start_s=start,quote_end_s=start+300,up=tokens[0],down=tokens[1],tick_pips=100,min_qty_micros=1_000_000)],
            params=dict(shrink_ppt=10**12,delta_ppt=20*10**9,maker_edge_ppt=10**12,taker_edge_ppt=50*10**9,fee_rate_ppt=64*10**9,
                base_qty_micros=2_000_000,market_net_micros=2_000_000,market_cost_micros=1_000_000,total_net_micros=2_000_000,total_cost_micros=1_000_000))
        run('auto-bind',write('strategy.json',config))
        assert invoke(a.legacy_binary,'info',work/'account')==run('info')
        endpoint=origins[3].replace('http:','ws:')
        write('service.json',dict(version=1,socket='ctl.sock',poll_ms=100,transport=dict(kind='clob',config='clob.json'),
            maintenance=dict(version=1,providers=[o+'/rpc' for o in origins[1:3]],balances_ms=500,authorizations_ms=1000,discovery_ms=300,receipt_ms=100),
            strategy_sources=dict(version=1,credentials_file=reference.name,reference=dict(version=1,endpoint=endpoint+'/ws',symbols=['btcusd']),
                markets=[dict(market=1,source=dict(version=1,endpoint=endpoint+'/ws/market',condition_id=ws.condition))])))
        process=start_service()
        wait(lambda s: s['strategy_stream']['recorded_sources']['reference_ready'] and len(s['strategy_stream']['recorded_sources']['books'])==2
            and all(b['book']['snapshot_available'] for b in s['strategy_stream']['recorded_sources']['books']))
        old=invoke(ctl,'auto-parameters',work/'ctl.sock')['data']; document=old['document']
        document['v3_budget_taker']=dict(version=1,share_limits='nominal_targets',btc_cash_cap_micros=400_000,eth_cash_cap_micros=0,fee_rate_bound_ppt=100*10**9)
        parameter_file=write('parameters.json',document)
        # An in-flight startup financial scan legitimately prevents publication.
        # Retry only that explicit rejection with the same expected fingerprint.
        for attempt in range(50):
            response=invoke(ctl,'auto-configure',work/'ctl.sock',session,'configure-'+str(attempt),old['sha256'],parameter_file,
                allowed_error='parameter-update-rejected')
            if response['ok']: break
            time.sleep(.1)
        else: raise AssertionError('parameters never drained')
        report['configure_attempts']=attempt+1
        command('resume','exercise-automatic-budget')
        state=wait(lambda s: counts['post']==1 and any(not o.get('unsigned') and o['held']==448_192 for o in s['orders']))
        time.sleep(.7); assert counts['post']==1
        a.output.with_suffix('.sent.json').write_text(json.dumps(state,indent=2)+'\n')
        process.kill(); assert process.wait(5)==-9
        session=2; process=start_service()
        state=wait(lambda s: s['strategy_stream']['startup_queries_remaining']==0 and counts['get']>0)
        assert state['runtime']['paused'] and state['automation']['paused'] and counts['post']==1
        assert any(o['held']==448_192 for o in state['orders'])
        filled_at=int(time.time()); settled=True
        state=wait(lambda s: s['cash_micros']==9_570_000 and not s['financial_pending'] and all(o['held']==0 for o in s['orders'])
            and s['cash_fees_micros']==30_000 and not s['alarm'])
        assert state['cash_fees_micros']==30_000 and not state['alarm'],('settled snapshot',state)
        assert {i['token']:i['inventory_micros'] for i in state['instruments']}==dict(zip(tokens,[0,4_000_000]))
        time.sleep(.5); assert counts['post']==1 and info()['cash_micros']==9_570_000
        command('shutdown','budget fixture complete'); stdout,stderr=process.communicate(timeout=5)
        assert process.returncode==0,stderr
        final=run('info')
        for path in (key,api,reference,clob,work/'parameters.json'): path.unlink()
        before=[p.read_bytes() for p in sorted((work/'account').glob('*.pmj'))]
        assert run('auto-resimulate')==final
        invoke(a.legacy_binary,'info',work/'account',refuse='Json')
        assert before==[p.read_bytes() for p in sorted((work/'account').glob('*.pmj'))]
        assert all(secret.encode() not in b for b in before for secret in ws.secrets.values())
        if a.retain_account: shutil.copytree(work/'account',a.retain_account)
        report.update(status='passed',counts=counts,continuous_authenticated_service=True,independent_sdk=True,real_sigkill=True,
            restart_paused_without_resend=True,gross_cash_micros=400_000,reserved_fee_cap_micros=48_192,nominal_shares_micros=2_000_000,
            actual_shares_micros=4_000_000,cash_micros=final['cash_micros'],cash_fees_micros=30_000,duplicate_discovery_exact=True,
            offline_resimulation=True,legacy_prefix_compatible=True,old_reader_refused=True,production_placement_qualified=final['live_placement_qualified'])
    except BaseException as exc:
        report['error']=repr(exc)
        try: report['state']=info()
        except BaseException as err: report['state_error']=repr(err)
        if a.retain_account and (work/'account').exists():
            failed=a.retain_account.with_name(a.retain_account.name+'-failed-'+str(time.time_ns()))
            shutil.copytree(work/'account',failed); report['failed_account']=str(failed)
        raise
    finally:
        report['counts']=counts; a.output.write_text(json.dumps(report,indent=2)+'\n')
        for process in processes:
            if process.poll() is None: process.kill(); process.wait(5)
        ws.stop.set()
        for server,thread in servers: server.shutdown(); server.server_close(); thread.join(timeout=2)
        oracle.kill(); oracle.communicate(timeout=3); oracle_log.close()
print(json.dumps(report))
