#!/usr/bin/env python3
"""Policy-generated authenticated orders, shared money and no-resend recovery.

Uses only public EOA fixture credentials and loopback peers. Every dynamic
signature is independently checked by a separate pinned, network-disabled SDK.
Runs the continuous authenticated service with actual WebSocket protocols.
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
import strategy_stream_peer as ws
from urllib.parse import urlsplit, parse_qs
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from socketserver import TCPServer

p = argparse.ArgumentParser()
p.add_argument('--binary',type=Path,required=True)
p.add_argument('--legacy-binary',type=Path,required=True)
p.add_argument('--sdk-python',type=Path,required=True)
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
with tempfile.TemporaryDirectory(prefix='pm-auto-service-') as directory:
    work = Path(directory)
    keys = work/'credentials'; keys.mkdir(mode=0o700)
    key = keys/'pm-signing-key'; key.write_text(row['private_key']); key.chmod(0o600)
    api = work/'api.json'; api.write_text(json.dumps(creds)); api.chmod(0o600)
    reference_key = work/'reference.json'; reference_key.write_text(json.dumps(ws.secrets)); reference_key.chmod(0o600)
    env = dict(os.environ,CREDENTIALS_DIRECTORY=str(keys)); env.pop('PM_ENGINE_PAUSE_AT',None)
    orders, errors, servers, processes = {}, [], [], []
    counts = dict(post=0,get=0,delete=0,receipts=0,sdk=0,pages=0)
    cancel_confirmed = False
    delay_clock = False
    clock_entered, clock_release = threading.Event(), threading.Event()
    start = int(time.time())-100
    ws.start_s, ws.tokens, ws.ticks = start, tokens, {t:'0.01' for t in tokens}
    ws.condition = '0x'+'03'*32
    oracle_error = (work/'oracle-error.log').open('w+')
    oracle = subprocess.Popen([str(a.sdk_python),str(root/'scripts/verify_strategy_request.py'),'--stream'],
        stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=oracle_error,text=True,bufsize=1)
    def oracle_line():
        with selectors.DefaultSelector() as ready:
            ready.register(oracle.stdout,selectors.EVENT_READ)
            assert ready.select(5),'offline SDK verifier stalled'
        line=oracle.stdout.readline()
        if not line:
            oracle_error.flush(); oracle_error.seek(0)
            raise AssertionError(oracle_error.read())
        return line
    assert oracle_line().strip()=='READY'
    sample = dict(height=99,hash='0x'+'03'*32,timestamp=int(time.time())-2,cash=10_000_000)
    def receipt(o):
        index=tokens.index(o['token'])+1
        block,tx='0x'+f'{3+index:02x}'*32,'0x'+f'{0x32+index:02x}'*32
        data='0x'+''.join(word(n) for n in (0,int(o['token']),200_000,500_000,1000))+f['builder'][2:]+f['metadata'][2:]
        logs=[dict(address=row['exchange'],topics=[topic,o['digest'],'0x'+f['maker'][2:].rjust(64,'0'),'0x'+'00'*12+'66'*20],
            data=data,blockHash=block,blockNumber=hex(99+index),transactionHash=tx,logIndex=hex(i),removed=False) for i in range(2)]
        return dict(transactionHash=tx,blockHash=block,blockNumber=hex(99+index),status='0x1',logs=logs)
    def trade(o):
        return dict(id='fill-'+o['digest'][2:18],taker_order_id='0x'+'77'*32,asset_id=o['token'],side='SELL',
            size='1',price='0.40',status='TRADE_STATUS_MINED',match_time=str(start+100),owner='other-owner',
            maker_address='0x'+'66'*20,trader_side='MAKER',transaction_hash=receipt(o)['transactionHash'],
            maker_orders=[dict(order_id=o['digest'],owner=creds['api_key'],maker_address=f['maker'],
                asset_id=o['token'],side='BUY',matched_amount='1',price='0.40')])
    class Handler(BaseHTTPRequestHandler):
        def log_message(self,*args): pass
        def send(self,value):
            body=json.dumps(value).encode(); self.send_response(200); self.send_header('Content-Length',str(len(body)))
            self.end_headers(); self.wfile.write(body)
        def handle_request(self):
            try: self.respond()
            except (BrokenPipeError,ConnectionResetError): pass
            except Exception as exc:
                errors.append(repr(exc)); self.send(dict(error=repr(exc)))
        do_POST=do_GET=do_DELETE=handle_request
        def respond(self):
            body=self.rfile.read(int(self.headers.get('Content-Length','0')))
            path=urlsplit(self.path)
            if path.path=='/time':
                if delay_clock:
                    clock_entered.set()
                    assert clock_release.wait(3),'fixture clock gate deadline'
                self.send(int(time.time())); return
            if path.path.startswith('/order') or path.path.startswith('/data/'):
                signed=(self.headers['POLY_TIMESTAMP']+self.command+path.path).encode()+body
                sig=base64.urlsafe_b64encode(hmac.new(base64.urlsafe_b64decode(creds['api_secret']),signed,hashlib.sha256).digest()).decode()
                assert hmac.compare_digest(sig,self.headers['POLY_SIGNATURE']) and self.headers['POLY_ADDRESS']==row['authorizer']
                if path.path=='/data/trades':
                    q=parse_qs(path.query); assert q['maker_address']==[f['maker']]
                    selected=[o for o in orders.values() if o['filled'] and o['token']==q['asset_id'][0]]
                    counts['pages']+=1
                    self.send(dict(limit=100,count=len(selected),data=[trade(o) for o in selected],next_cursor='LTE=')); return
                counts[self.command.lower()]+=1
                if self.command=='POST':
                    request=json.loads(body); fields=request['order']; token=fields['tokenId']
                    assert token in tokens and request['postOnly'] and request['orderType']=='GTD'
                    assert fields['maker']==f['maker'] and fields['side']=='BUY' and request['owner']==creds['api_key']
                    assert int(fields['makerAmount'])==400_000 and int(fields['takerAmount'])==1_000_000
                    assert int(fields['expiration'])==start+300 and int(fields['salt'])>0
                    oracle.stdin.write(json.dumps(dict(request=request,fixture=row))+'\n'); oracle.stdin.flush()
                    digest=json.loads(oracle_line())['digest']; counts['sdk']+=1
                    assert digest not in orders,'POST was resent'
                    orders[digest]=dict(digest=digest,token=token,request=request,cancel=False,filled=False)
                    self.send(dict(success=True,orderID=digest,status='LIVE')); return
                if self.command=='DELETE':
                    o=orders[json.loads(body)['orderID']]; o['cancel']=True
                    self.send(dict(canceled=[o['digest']])); return
                o=orders[path.path.rsplit('/',1)[1]]
                self.send(dict(id=o['digest'],status='MATCHED' if o['filled'] else ('CANCELED' if o['cancel'] and cancel_confirmed else 'LIVE'),
                    asset_id=o['token'],side='BUY',price='0.40',original_size='1',size_matched='1' if o['filled'] else '0',
                    expiration=str(start+300),owner=creds['api_key'],maker_address=f['maker'],order_type='GTD')); return
            req=json.loads(body); method,params=req['method'],req['params']
            if method=='eth_chainId': result='0x89'
            elif method=='eth_getTransactionReceipt':
                result=next(receipt(o) for o in orders.values() if o['filled'] and receipt(o)['transactionHash']==params[0])
                counts['receipts']+=1
            elif method=='eth_getBlockByNumber':
                height=(101 if sum(o['filled'] for o in orders.values())==2 else 99) if params[0]=='finalized' else int(params[0],16)
                result=dict(number=hex(height),hash='0x'+f'{height-96:02x}'*32,timestamp=hex(sample['timestamp']))
            else:
                assert self.path=='/rpc' and method=='eth_call'
                selected=params[1]['blockHash']; assert params[1]['requireCanonical'] and selected in (sample['hash'],'0x'+'05'*32)
                data=params[0]['data']; selector=data[2:10]
                assert selector in ('70a08231','00fdd58e','dd62ed3e','e985e9c5') and data[10:74]==f['maker'][2:].rjust(64,'0')
                assert params[0]['to']==(pusd if selector in ('70a08231','dd62ed3e') else positions)
                filled=selected!=sample['hash']
                result='0x'+word({'70a08231':9_196_000 if filled else sample['cash'],'dd62ed3e':5_000_000,'e985e9c5':1,'00fdd58e':1_000_000 if filled else 0}[selector])
            self.send(dict(jsonrpc='2.0',id=req['id'],result=result))
    class Server(ThreadingHTTPServer):
        def server_bind(self):
            TCPServer.server_bind(self); self.server_name,self.server_port=self.server_address
    def invoke(binary,*args,refuse=None):
        proc=subprocess.run([str(binary),*map(str,args)],env=env,text=True,capture_output=True,timeout=20)
        assert not errors and not ws.errors,(errors,ws.errors)
        if refuse:
            assert proc.returncode!=0 and refuse in proc.stderr,(proc.stdout,proc.stderr)
            return
        assert proc.returncode==0,(args,proc.stdout,proc.stderr)
        return json.loads(proc.stdout)
    def run(action,*args,**kw): return invoke(a.binary.resolve(),action,work/'account',*args,**kw)
    ctl=a.binary.resolve().with_name('pm-ctl'); session=1; request=0
    def info():
        for p in processes:
            if p is processes[-1] and p.poll() is not None:
                raise AssertionError(('service exited',p.returncode,p.stderr.read()))
        return invoke(ctl,'info',work/'ctl.sock')['data']
    def command(action,*args):
        global request
        request+=1
        return invoke(ctl,action,work/'ctl.sock',session,'auto-'+str(request),*args)['data']
    def wait(predicate,timeout=20):
        deadline=time.monotonic()+timeout
        while True:
            state=info()
            if predicate(state): return state
            assert time.monotonic()<deadline,('scenario deadline',counts,{k:state[k] for k in ('cash_micros','financial_pending','orders','maintenance')})
            time.sleep(.04)
    def start_service():
        proc=subprocess.Popen([str(a.binary.resolve()),'serve',str(work/'account'),str(work/'service.json')],
            env=env,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
        processes.append(proc)
        with selectors.DefaultSelector() as ready:
            ready.register(proc.stdout,selectors.EVENT_READ)
            assert ready.select(10),'service ready deadline'
        line=proc.stdout.readline(); assert line,proc.stderr.read()
        assert json.loads(line)['runtime']['session']==session
        return proc
    try:
        origins=[]
        for handler in [Handler,Handler,Handler,ws.Peer]:
            server=Server(('127.0.0.1',0),handler); thread=threading.Thread(target=server.serve_forever,daemon=True); thread.start()
            servers.append((server,thread)); origins.append('http://127.0.0.1:'+str(server.server_port))
        clob=work/'clob.json'; clob.write_text(json.dumps(dict(endpoint=origins[0],credentials_file=api.name)))
        identity_file=work/'identity.json'; identity_file.write_text(json.dumps(identity))
        portfolio=work/'portfolio.json'; portfolio.write_text(json.dumps(dict(version=1,instruments=[dict(token=t,tick='0.01') for t in tokens])))
        providers=work/'providers.json'; providers.write_text(json.dumps(dict(providers=[o+'/rpc' for o in origins[1:3]])))
        run('init-portfolio',10_000_000,portfolio,identity_file,clob)
        run('check-clock')
        for token in tokens:
            for _ in range(2): run('reconcile-balances',token,providers)
            run('check-authorizations',token,providers)
        config=dict(paired_version=1,policy='r4-local-fixed-v1',parameter_ref='service-fixture',cash_micros=10_000_000,optimistic=False,
            markets=[dict(id=1,symbol='btc',start_s=start,quote_start_s=start,quote_end_s=start+300,up=tokens[0],down=tokens[1],tick_pips=100,min_qty_micros=1_000_000)],
            params=dict(shrink_ppt=10**12,delta_ppt=20*10**9,maker_edge_ppt=50*10**9,taker_edge_ppt=50*10**9,fee_rate_ppt=64*10**9,
                base_qty_micros=1_000_000,market_net_micros=100_000_000,market_cost_micros=100_000_000,total_net_micros=200_000_000,total_cost_micros=100_000_000))
        path=work/'strategy.json'; path.write_text(json.dumps(config)); run('auto-bind',path)
        ws_origin=origins[3].replace('http:','ws:')
        service=dict(version=1,socket='ctl.sock',poll_ms=100,transport=dict(kind='clob',config='clob.json'),
            maintenance=dict(version=1,providers=[o+'/rpc' for o in origins[1:3]],balances_ms=500,authorizations_ms=1000,discovery_ms=300,receipt_ms=100),
            strategy_sources=dict(version=1,credentials_file=reference_key.name,
                reference=dict(version=1,endpoint=ws_origin+'/ws',symbols=['btcusd']),
                markets=[dict(market=1,source=dict(version=1,endpoint=ws_origin+'/ws/market',condition_id=ws.condition))]))
        (work/'service.json').write_text(json.dumps(service)); process=start_service()
        state=wait(lambda s: all(b['book']['snapshot_available'] for b in s['strategy_stream']['recorded_sources']['books'])
            and s['strategy_stream']['recorded_sources']['reference_ready'])
        assert state['runtime']['paused'] and state['automation']['paused'] and counts['post']==0
        delay_clock=True
        command('resume','fixture-first-pair')
        assert clock_entered.wait(5),'placement did not reach clock qualification'
        ws.enabled[tokens[0]]=False
        closing=next(p for p in reversed(ws.peers) if p.token==tokens[0] and not p.closed.is_set())
        closing.commands.put('close'); assert closing.closed.wait(1)
        time.sleep(.1); clock_release.set(); delay_clock=False
        state=wait(lambda s: any(o.get('unsigned') and o['held']==0 for o in s['orders']))
        assert counts['post']==0 and all(o.get('unsigned') for o in state['orders']), 'link loss crossed Prepared'
        ws.enabled[tokens[0]]=True
        wait(lambda s: counts['post']==2)
        command('pause','check cancellation evidence'); state=wait(lambda s: counts['delete']==2)
        assert sum(o['held'] for o in state['orders'])==816_384 and state['cash_micros']==10_000_000
        cancel_confirmed=True; wait(lambda s: all(o['held']==0 for o in s['orders']))
        command('resume','fixture-second-pair'); wait(lambda s: counts['post']==4)
        cancel_confirmed=False
        ws.enabled[tokens[0]]=False
        next(p for p in reversed(ws.peers) if p.token==tokens[0] and not p.closed.is_set()).commands.put('close')
        state=wait(lambda s: counts['delete']==4)
        assert counts['post']==4 and sum(o['held'] for o in state['orders'])==816_384
        cancel_confirmed=True; wait(lambda s: all(o['held']==0 for o in s['orders']))
        time.sleep(.35); assert counts['post']==4
        ws.enabled[tokens[0]]=True
        wait(lambda s: counts['post']==6)
        process.kill(); assert process.wait(5)==-9
        before_posts=counts['post']; session=2; cancel_confirmed=False; process=start_service()
        state=wait(lambda s: s['strategy_stream']['startup_queries_remaining']==0 and counts['delete']==6)
        assert counts['post']==before_posts and state['runtime']['paused'] and state['automation']['paused']
        assert sum(o['held'] for o in state['orders'])==816_384
        cancel_confirmed=True; wait(lambda s: all(o['held']==0 for o in s['orders']))
        command('resume','fixture-final-pair'); wait(lambda s: counts['post']==8)
        cancel_confirmed=False; command('pause','settle final pair')
        for o in list(orders.values())[-2:]: o['filled']=True
        state=wait(lambda s: s['cash_micros']==9_196_000 and not s['financial_pending'] and all(o['held']==0 for o in s['orders']))
        assert counts['post']==8 and counts['sdk']==8 and state['cash_fees_micros']==4000
        assert {v['token']:v['inventory_micros'] for v in state['instruments']}=={t:1_000_000 for t in tokens}
        command('cancel-all'); wait(lambda s: not s['runtime']['cancel_all'])
        command('shutdown','fixture complete'); assert process.wait(5)==0,process.stderr.read()
        final=run('info')
        key.unlink(); api.unlink(); reference_key.unlink(); clob.unlink()
        before=[p.read_bytes() for p in sorted((work/'account').glob('*.pmj'))]
        invoke(a.legacy_binary.resolve(),'info',work/'account',refuse='Json')
        assert run('auto-resimulate')==final
        assert before==[p.read_bytes() for p in sorted((work/'account').glob('*.pmj'))]
        assert all(secret.encode() not in b for b in before for secret in ws.secrets.values())
        report=dict(engine_sha256=hashlib.sha256(a.binary.read_bytes()).hexdigest(),counts=counts,
            continuous_authenticated_service=True,shared_hold_micros=816_384,cash_micros=final['cash_micros'],cash_fees_micros=4000,
            inventories=[v['inventory_micros'] for v in final['instruments']],
            disconnect_before_prepared=True,disconnect_cancels=True,reconnect_resnapshots=True,pause_holds_until_evidence=True,
            restart_paused_without_resend=True,offline_resimulation=True,old_reader_refused=True,
            reference_secrets_absent_from_journal=True,production_placement_qualified=final['live_placement_qualified'])
        a.output.parent.mkdir(parents=True,exist_ok=True); a.output.write_text(json.dumps(report,indent=2)+'\n'); print(json.dumps(report))
    finally:
        clock_release.set()
        for process in processes:
            if process.poll() is None: process.kill(); process.wait(5)
        ws.stop.set()
        for server,thread in servers: server.shutdown(); server.server_close(); thread.join(timeout=2)
        oracle.kill(); oracle.communicate(timeout=3); oracle_error.close()
