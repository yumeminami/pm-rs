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
import shutil
import subprocess
import tempfile
import threading
import time
import strategy_stream_peer as ws
from urllib.parse import urlsplit, parse_qs
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from datetime import datetime, timezone
from socketserver import TCPServer

p = argparse.ArgumentParser()
p.add_argument('--binary',type=Path,required=True)
p.add_argument('--legacy-binary',type=Path,required=True)
p.add_argument('--sdk-python',type=Path,required=True)
p.add_argument('--output',type=Path,required=True)
p.add_argument('--history',action='store_true',help='Create over 512 automatic signed orders, then settle archived fills across SIGKILL')
p.add_argument('--cycle',action='store_true',help='Discover and qualify new instruments, then cross a real 5-minute boundary')
p.add_argument('--redemption',action='store_true',help='With --cycle, export durable work, report an external transaction and recover its receipt across SIGKILL')
p.add_argument('--parameters',action='store_true',help='Update effective profiles in the paused funded account and verify changed signed sizes after resume')
p.add_argument('--cost-release',action='store_true',help='With --redemption, verify next-window signed orders under a tight shared cost ceiling')
p.add_argument('--market-retirement',action='store_true',help='With --cost-release, retire the closed market and verify bounded maintenance and cold history')
p.add_argument('--retain-account',type=Path,help='Copy the stopped synthetic account before offline checks; destination must not exist')
a = p.parse_args()
if a.history and a.cycle: p.error('--history and --cycle are separate scenarios')
if a.redemption and not a.cycle: p.error('--redemption requires --cycle')
if a.cost_release and not a.redemption: p.error('--cost-release requires --redemption')
if a.market_retirement and not a.cost_release: p.error('--market-retirement requires --cost-release')
if a.parameters and (a.history or a.cycle): p.error('--parameters is a separate scenario')
if a.retain_account and a.retain_account.exists(): p.error('--retain-account destination already exists')
restart_copy = a.retain_account.with_name(a.retain_account.name+'-before-restart') if a.history and a.retain_account else None
if restart_copy and restart_copy.exists(): p.error('pre-restart snapshot destination already exists')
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
    settled_at = None
    bad_bootstrap = False
    cancel_confirmed = False
    delay_clock = False
    receipt_ready = not a.history
    history_report = {}
    redemption_report = {}
    parameter_report = {}
    parameter_qty = 1
    redemption_ready = False
    redemption_height = None
    redemption_tx = '0x'+'78'*32
    final_cash = 10_196_000 if a.redemption else 9_196_000
    ready_seconds = []
    clock_entered, clock_release = threading.Event(), threading.Event()
    start = int(time.time())-(1 if a.history else 100)
    if a.cycle:
        start = int(time.time())//300*300
        if time.time()-start > 90:
            print(json.dumps(dict(waiting_for_maker_window_seconds=round(start+300-time.time(),2))),flush=True)
            while time.time() < start+300: time.sleep(.5)
            start += 300
    def cycle_tokens(at): return [str(int(t)+((at-start)//300)*(1<<128)) for t in tokens]
    def cycle_condition(at): return '0x'+format(int(cycle_tokens(at)[0]),'064x')
    def market_time(token):
        return start+((int(token)-int(tokens[0]))//(1<<128))*300 if a.cycle else start
    def metadata(at):
        value=dict(id=str(1+(at-start)//300),slug='btc-updown-5m-'+str(at),version='v2',conditionId=cycle_condition(at),
            positionIds=cycle_tokens(at),clobTokenIds=cycle_tokens(at),outcomes=['Up','Down'],outcomePrices=['0.5','0.5'],negRisk=False,
            orderPriceMinTickSize='0.01',orderMinSize='1',endDate=datetime.fromtimestamp(at+300,timezone.utc).isoformat().replace('+00:00','Z'),
            active=True,acceptingOrders=True,enableOrderBook=True,closed=False)
        if bad_bootstrap: value['version']='v1'; value.pop('positionIds')
        return value
    ws.start_s, ws.tokens, ws.ticks = start, tokens, {t:'0.01' for t in tokens}
    ws.condition = '0x'+'03'*32
    if a.cycle:
        ws.tokens = [t for at in (start,start+300,start+600) for t in cycle_tokens(at)]
        ws.ticks = {t:'0.01' for t in ws.tokens}
        ws.conditions = {t:cycle_condition(market_time(t)) for t in ws.tokens}
        ws.condition = cycle_condition(start)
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
    def block(height):
        digest='0x'+f'{height-96:02x}'*32 if height<=101 else '0x'+format(height,'064x')
        timestamp=sample['timestamp'] if not a.cycle or height<100 or settled_at is None else settled_at+max(0,height-101)*2
        return dict(number=hex(height),hash=digest,timestamp=hex(timestamp))
    def block_height(digest):
        if digest==sample['hash']: return 99
        if digest=='0x'+'04'*32: return 100
        if digest=='0x'+'05'*32: return 101
        height=int(digest,16); assert height>=102 and a.cycle
        return height
    def receipt(o):
        index=tokens.index(o['token'])+1
        block,tx='0x'+f'{3+index:02x}'*32,'0x'+f'{0x32+index:02x}'*32
        data='0x'+''.join(word(n) for n in (0,int(o['token']),200_000,500_000,1000))+f['builder'][2:]+f['metadata'][2:]
        logs=[dict(address=row['exchange'],topics=[topic,o['digest'],'0x'+f['maker'][2:].rjust(64,'0'),'0x'+'00'*12+'66'*20],
            data=data,blockHash=block,blockNumber=hex(99+index),transactionHash=tx,logIndex=hex(i),removed=False) for i in range(2)]
        return dict(transactionHash=tx,blockHash=block,blockNumber=hex(99+index),status='0x1',logs=logs)
    def redemption_receipt():
        # Independent ABI vector supplies event signatures and contract addresses.
        # This peer only simulates an external approved tool; it broadcasts nothing.
        vector=json.loads((root/'fixtures/router_redemption.json').read_text())
        template=json.loads(vector['evidence']['readings'][0]['receipt'])['result']['logs']
        anchor=block(redemption_height); logs=[]
        wallet='0x'+f['maker'][2:].rjust(64,'0')
        for leg,token in enumerate(tokens):
            amount,payout=1_000_000,1_000_000 if leg==0 else 0
            group=json.loads(json.dumps(template[leg*4:leg*4+4]))
            group[0]['topics'][2]=wallet; group[0]['data']='0x'+word(int(token))+word(amount)
            group[1]['topics'][2]=wallet; group[1]['data']='0x'+word(payout)
            group[2]['data']='0x'+word(int(token))+word(amount)
            group[3]['topics'][2]='0x'+word(int(token)); group[3]['topics'][3]=wallet
            group[3]['data']='0x'+word(amount)+word(payout)
            for log in group:
                log.update(blockHash=anchor['hash'],blockNumber=anchor['number'],transactionHash=redemption_tx,logIndex=hex(len(logs)))
                logs.append(log)
        return dict(transactionHash=redemption_tx,blockHash=anchor['hash'],blockNumber=anchor['number'],status='0x1',logs=logs)
    def trade(o):
        return dict(id='fill-'+o['digest'][2:18],taker_order_id='0x'+'77'*32,asset_id=o['token'],side='SELL',
            size='1',price='0.40',status='TRADE_STATUS_MINED',match_time=str(o.get('match_time',start+100)),owner='other-owner',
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
            if path.path.startswith('/markets/slug/btc-updown-5m-') and a.cycle:
                self.send(metadata(int(path.path.rsplit('-',1)[1]))); return
            if path.path=='/v2/resolutions' and a.cycle:
                condition=parse_qs(path.query)['condition'][0]
                data=[]
                if a.redemption and condition==cycle_condition(start) and time.time()>=start+300:
                    data=[dict(condition_id=condition,status='resolved',payouts=[1_000_000,0],
                        resolved_at=datetime.fromtimestamp(start+300,timezone.utc).isoformat().replace('+00:00','Z'),
                        resolved_block=102,transaction_hash='0x'+'79'*32,log_index='1',market_type='BINARY',resolution_source='reported')]
                self.send(dict(data=data)); return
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
                    assert token in ws.tokens and request['postOnly'] and request['orderType']=='GTD'
                    assert fields['maker']==f['maker'] and fields['side']=='BUY' and request['owner']==creds['api_key']
                    assert int(fields['makerAmount'])==400_000*parameter_qty and int(fields['takerAmount'])==1_000_000*parameter_qty
                    assert int(fields['expiration'])==market_time(token)+300+(60 if a.cycle else 0) and int(fields['salt'])>0
                    oracle.stdin.write(json.dumps(dict(request=request,fixture=row))+'\n'); oracle.stdin.flush()
                    digest=json.loads(oracle_line())['digest']; counts['sdk']+=1
                    assert digest not in orders,'POST was resent'
                    orders[digest]=dict(digest=digest,token=token,request=request,cancel=False,filled=False)
                    self.send(dict(success=True,orderID=digest,status='LIVE')); return
                if self.command=='DELETE':
                    o=orders[json.loads(body)['orderID']]; o['cancel']=True
                    self.send(dict(canceled=[o['digest']])); return
                o=orders[path.path.rsplit('/',1)[1]]
                if a.history and not o['filled']: o['cancel']=True
                self.send(dict(id=o['digest'],status='MATCHED' if o['filled'] else ('CANCELED' if o['cancel'] and cancel_confirmed else 'LIVE'),
                    asset_id=o['token'],side='BUY',price='0.40',original_size=str(int(o['request']['order']['takerAmount'])//1_000_000),size_matched='1' if o['filled'] else '0',
                    expiration=str(o['request']['order']['expiration']),owner=creds['api_key'],maker_address=f['maker'],order_type='GTD')); return
            req=json.loads(body); method,params=req['method'],req['params']
            if method=='eth_chainId': result='0x89'
            elif method=='eth_getTransactionReceipt':
                if params[0]==redemption_tx:
                    counts['redemption_reads']=counts.get('redemption_reads',0)+1
                    result=redemption_receipt() if redemption_ready else None
                else:
                    result=next(receipt(o) for o in orders.values() if o['filled'] and receipt(o)['transactionHash']==params[0]) if receipt_ready else None
                counts['receipts']+=1
            elif method=='eth_getBlockByNumber':
                height=(101 if receipt_ready and sum(o['filled'] for o in orders.values())==2 else 99) if params[0]=='finalized' else int(params[0],16)
                if a.cycle and params[0]=='finalized' and height==101:
                    height+=max(0,(int(time.time())-settled_at)//2)
                result=block(height)
            else:
                assert self.path=='/rpc' and method=='eth_call'
                selected=params[1]['blockHash']; assert params[1]['requireCanonical']
                height=block_height(selected)
                data=params[0]['data']; selector=data[2:10]
                assert selector in ('70a08231','00fdd58e','dd62ed3e','e985e9c5') and data[10:74]==f['maker'][2:].rjust(64,'0')
                assert params[0]['to']==(pusd if selector in ('70a08231','dd62ed3e') else positions)
                filled=min(2,max(0,height-99))
                redeemed=redemption_ready and height>=redemption_height
                result='0x'+word({'70a08231':sample['cash']-402_000*filled+(1_000_000 if redeemed else 0),'dd62ed3e':5_000_000,'e985e9c5':1,'00fdd58e':1_000_000 if not redeemed and str(int(data[-64:],16)) in tokens[:filled] else 0}[selector])
            self.send(dict(jsonrpc='2.0',id=req['id'],result=result))
    class Server(ThreadingHTTPServer):
        def server_bind(self):
            TCPServer.server_bind(self); self.server_name,self.server_port=self.server_address
    def invoke(binary,*args,refuse=None):
        # All offline history commands first replay the same accumulated account.
        replay_command=args[0] in ('info','auto-resimulate','sync-trades','auto-market-history')
        proc=subprocess.run([str(binary),*map(str,args)],env=env,text=True,capture_output=True,timeout=60 if (a.cycle or a.history) and replay_command else 20)
        assert not errors and not ws.errors,(errors,ws.errors)
        if refuse:
            expected=(refuse,) if isinstance(refuse,str) else refuse
            assert proc.returncode!=0 and any(code in proc.stdout+proc.stderr for code in expected),(proc.stdout,proc.stderr)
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
    def parameters(data):
        # The service decorates every successful response with changing stream
        # and maintenance diagnostics. Compare only the effective revision view.
        return {key:data[key] for key in ('revision','previous','sequence','at_ms','document','sha256')}
    def parameter_view(): return parameters(invoke(ctl,'auto-parameters',work/'ctl.sock')['data'])
    def wait(predicate,timeout=20):
        deadline=time.monotonic()+timeout
        while True:
            state=info()
            if predicate(state): return state
            assert time.monotonic()<deadline,('scenario deadline',counts,{k:state[k] for k in ('cash_micros','financial_pending','orders','maintenance')})
            time.sleep(.04)
    def pending_pair(state,cash):
        sent=set(list(orders)[-2:])
        held={o['hash']:o['held'] for o in state['orders'] if o['hash'] in sent}
        assert len(sent)==2 and held=={digest:408_192 for digest in sent},('pending pair reserve',counts,held)
        assert sum(o['held'] for o in state['orders'])>=816_384 and state['cash_micros']==cash
    def start_service():
        starting=time.monotonic()
        proc=subprocess.Popen([str(a.binary.resolve()),'serve',str(work/'account'),str(work/'service.json')],
            env=env,stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
        processes.append(proc)
        with selectors.DefaultSelector() as ready:
            ready.register(proc.stdout,selectors.EVENT_READ)
            # A whole-cycle journal uses the existing 60-second recovery bound,
            # as do offline INFO/resimulation, rather than the tiny-seed bound.
            assert ready.select(60 if a.history or a.cycle else 10),'service ready deadline'
        line=proc.stdout.readline(); assert line,proc.stderr.read()
        assert json.loads(line)['runtime']['session']==session
        ready_seconds.append(round(time.monotonic()-starting,3))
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
        if not a.cycle:
            run('init-portfolio',10_000_000,portfolio,identity_file,clob)
            run('check-clock')
            for token in tokens:
                for _ in range(2): run('reconcile-balances',token,providers)
                run('check-authorizations',token,providers)
        config=dict(paired_version=1,policy='r4-local-fixed-v1',parameter_ref='service-fixture',cash_micros=10_000_000,optimistic=False,
            markets=[dict(id=1,symbol='btc',start_s=start,quote_start_s=start,quote_end_s=start+300-(20 if a.cycle else 0),up=tokens[0],down=tokens[1],tick_pips=100,min_qty_micros=1_000_000)],
            params=dict(shrink_ppt=10**12,delta_ppt=20*10**9,maker_edge_ppt=50*10**9,taker_edge_ppt=50*10**9,fee_rate_ppt=64*10**9,
                base_qty_micros=1_000_000,market_net_micros=100_000_000,market_cost_micros=100_000_000,total_net_micros=200_000_000,total_cost_micros=100_000_000))
        if a.cost_release: config['params']['total_cost_micros']=1_000_000
        path=work/'strategy.json'
        if a.cycle: config['markets']=[]
        path.write_text(json.dumps(config))
        if not a.cycle: run('auto-bind',path)
        ws_origin=origins[3].replace('http:','ws:')
        service=dict(version=1,socket='ctl.sock',poll_ms=100,transport=dict(kind='clob',config='clob.json'),
            maintenance=dict(version=1,providers=[o+'/rpc' for o in origins[1:3]],balances_ms=500,authorizations_ms=1000,discovery_ms=300,receipt_ms=100),
            strategy_sources=dict(version=1,credentials_file=reference_key.name,
                reference=dict(version=1,endpoint=ws_origin+'/ws',symbols=['btcusd']),
                markets=[dict(market=1,source=dict(version=1,endpoint=ws_origin+'/ws/market',condition_id=ws.condition))]))
        if a.cycle:
            service['strategy_sources']['markets']=[]
            service['strategy_sources']['cycle']=dict(gamma_origin=origins[0],data_origin=origins[0],market_endpoint=ws_origin+'/ws/market',
                quote_delay_s=0,quote_cutoff_s=20,settlement_delay_ms=1000)
        if a.market_retirement: service['maintenance']['market_retirement']=True
        (work/'service.json').write_text(json.dumps(service))
        if a.cycle:
            source_file=work/'sources.json'; source_file.write_text(json.dumps(service['strategy_sources']))
            bad_bootstrap=True
            run('auto-cycle-init',path,source_file,identity_file,clob,refuse='cycle bootstrap metadata rejected')
            assert not list((work/'account').glob('*.pmj')), 'invalid bootstrap wrote account records'
            bad_bootstrap=False
            initial=run('auto-cycle-init',path,source_file,identity_file,clob)
            assert initial['automation']['paused'] and initial['cash_micros']==10_000_000 and len(initial['instruments'])==2
        if a.history or a.parameters:
            assert invoke(a.legacy_binary.resolve(),'info',work/'account')==run('info'), 'pre-history reader compatibility'
        process=start_service()
        state=wait(lambda s: len(s['strategy_stream']['recorded_sources']['books'])==(4 if a.cycle else 2) and all(b['book']['snapshot_available'] for b in s['strategy_stream']['recorded_sources']['books'])
            and s['strategy_stream']['recorded_sources']['reference_ready'])
        if a.cycle:
            wait(lambda s: len(s['instruments'])==4 and all(v['balances'] is not None and v['authorizations'] is not None for v in s['instruments']))
        assert state['runtime']['paused'] and state['automation']['paused'] and counts['post']==0
        if a.parameters:
            opening_parameters=parameter_view()
            assert opening_parameters['revision']==0 and 'effective_parameters' not in state['automation']
            document=json.loads(json.dumps(opening_parameters['document']))
            document['reference']='running-two-symbol-parameters'
            document['profiles'][0]['base_qty_micros']=2_000_000
            document['profiles'][1]['base_qty_micros']=3_000_000
            parameter_file=work/'effective-parameters.json'
            parameter_file.write_text(json.dumps(document))
            invoke(ctl,'auto-configure',work/'ctl.sock',session+1,'stale-parameter-session',opening_parameters['sha256'],parameter_file,refuse='stale-session')
        if a.history:
            # The peer reports exchange-side cancellation. Policy must replace
            # quotes through normal feed -> decision -> signature -> POST paths.
            cancel_confirmed=True
            command('resume','history-capacity-run')
            began=time.monotonic(); maximum_resident=0; progress=0; known_ids={}
            def enough_orders(state):
                global maximum_resident, progress
                maximum_resident=max(maximum_resident,len(state['orders']))
                known_ids.update((o['hash'],o['id']) for o in state['orders'] if not o.get('unsigned'))
                assert maximum_resident<=512, 'resident strategy capacity exceeded'
                if counts['post']//50>progress:
                    progress=counts['post']//50
                    print(json.dumps(dict(history_posts=counts['post'],resident=len(state['orders']),
                        retired=state['history']['retired_orders'],elapsed_s=round(time.monotonic()-began,2))),flush=True)
                return counts['post']>=520
            wait(enough_orders,timeout=235)
            capacity_seconds=round(time.monotonic()-began,2)
            command('pause','history-capacity-complete')
            state=wait(lambda s: all(o['held']==0 for o in s['orders']) and s['history']['retired_orders']>0)
            old=[next(o for o in orders.values() if o['token']==token) for token in tokens]
            old_hashes={o['digest'] for o in old}
            historical_id=known_ids[old[0]['digest']]
            assert not old_hashes.intersection(o['hash'] for o in state['orders']), 'late-fill owners still resident'
            assert counts['sdk']==counts['post'] and counts['post']>512
            assert state['cash_micros']==10_000_000 and not state['live_placement_qualified']
            settled_at=int(time.time())
            for o in old: o['filled']=True; o['match_time']=settled_at
            state=wait(lambda s: len(s['history']['pending_receipts'])==2 and s['ledger_available_cash_micros']==9_183_616)
            assert state['cash_micros']==10_000_000 and state['financial_pending']
            assert not old_hashes.intersection(o['hash'] for o in state['orders'])
            a.output.with_suffix('.late-held.json').write_text(json.dumps(dict(counts=counts,state=state),indent=2))
            process.kill(); assert process.wait(5)==-9
            if restart_copy: shutil.copytree(work/'account',restart_copy)
            before_posts=counts['post']; session=2; process=start_service()
            state=wait(lambda s: len(s['history']['pending_receipts'])==2 and s['ledger_available_cash_micros']==9_183_616)
            assert counts['post']==before_posts and state['runtime']['paused'] and state['automation']['paused']
            receipt_ready=True
            state=wait(lambda s: s['cash_micros']==9_196_000 and not s['financial_pending'] and not s['history']['pending_receipts'])
            assert state['cash_fees_micros']==4000
            assert {v['token']:v['inventory_micros'] for v in state['instruments']}=={token:1_000_000 for token in tokens}
            # Repeated discovery reads must not schedule or book receipts twice.
            pages=counts['pages']; wait(lambda s: counts['pages']>=pages+4)
            state=info(); assert state['cash_micros']==9_196_000 and state['cash_fees_micros']==4000
            assert counts['post']==before_posts and not old_hashes.intersection(o['hash'] for o in state['orders'])
            startup_extra_hold=0
            history_report=dict(lifetime_signed_orders=counts['post'],maximum_resident_orders=maximum_resident,
                retired_orders=state['history']['retired_orders'],archived_late_hold_micros=816_384,
                archived_receipt_exactly_once=True,history_restart_pending=True,
                capacity_elapsed_seconds=capacity_seconds)
        else:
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
            if a.parameters:
                invoke(ctl,'auto-configure',work/'ctl.sock',session,'running-parameter-update',opening_parameters['sha256'],parameter_file,refuse='parameter-update-rejected')
            command('pause','check cancellation evidence'); state=wait(lambda s: counts['delete']==2)
            pending_pair(state,10_000_000)
            if a.parameters:
                invoke(ctl,'auto-configure',work/'ctl.sock',session,'held-parameter-update',opening_parameters['sha256'],parameter_file,refuse='parameter-update-rejected')
                assert parameter_view()==opening_parameters
            wait(lambda s: sum(o['held'] for o in s['orders'])==816_384)
            cancel_confirmed=True; wait(lambda s: all(o['held']==0 for o in s['orders']))
            command('resume','fixture-second-pair'); wait(lambda s: counts['post']==4)
            cancel_confirmed=False
            ws.enabled[tokens[0]]=False
            next(p for p in reversed(ws.peers) if p.token==tokens[0] and not p.closed.is_set()).commands.put('close')
            state=wait(lambda s: counts['delete']==4)
            assert counts['post']==4
            pending_pair(state,10_000_000)
            wait(lambda s: sum(o['held'] for o in s['orders'])==816_384)
            cancel_confirmed=True; wait(lambda s: all(o['held']==0 for o in s['orders']))
            time.sleep(.35); assert counts['post']==4
            ws.enabled[tokens[0]]=True
            before_kill=wait(lambda s: counts['post']==6)
            a.output.with_suffix('.before-kill.json').write_text(json.dumps(dict(counts=counts,state=before_kill),indent=2))
            process.kill(); assert process.wait(5)==-9
            if a.redemption and not a.market_retirement:
                assert invoke(a.legacy_binary.resolve(),'info',work/'account')==run('info'), 'pre-redemption reader compatibility'
            before_posts=counts['post']; session=2; cancel_confirmed=False; process=start_service()
            state=wait(lambda s: s['strategy_stream']['startup_queries_remaining']==0 and counts['delete']==6)
            assert counts['post']==before_posts and state['runtime']['paused'] and state['automation']['paused']
            a.output.with_suffix('.restart.json').write_text(json.dumps(dict(counts=counts,state=state),indent=2))
            live_hashes=set(list(orders)[-2:])
            live_ids={o['id'] for o in state['orders'] if o['hash'] in live_hashes}
            assert len(live_ids)==2 and all(o['held']==408_192 for o in state['orders'] if o['id'] in live_ids)
            startup_extra_hold=sum(o['held'] for o in state['orders'])-816_384
            assert startup_extra_hold>=0 and state['cash_micros']==10_000_000
            # Startup scans may temporarily re-hold canceled historical orders. Wait
            # for those read rounds; DELETE counts are not a financial scan barrier.
            state=wait(lambda s: sum(o['held'] for o in s['orders'])==816_384)
            assert all(o['held']==408_192 for o in state['orders'] if o['id'] in live_ids)
            cancel_confirmed=True; wait(lambda s: all(o['held']==0 for o in s['orders']))
            command('resume','fixture-final-pair'); wait(lambda s: counts['post']==8)
            cancel_confirmed=False; command('pause','settle final pair')
            settled_at=int(time.time())
            for o in list(orders.values())[-2:]: o['filled']=True; o['match_time']=int(time.time())
            state=wait(lambda s: s['cash_micros']==9_196_000 and not s['financial_pending'] and all(o['held']==0 for o in s['orders']))
            filled_ids={o['id'] for o in state['orders'] if o['hash'] in set(list(orders)[-2:])}
            assert len(filled_ids)==2
            assert counts['post']==8 and counts['sdk']==8 and state['cash_fees_micros']==4000
            assert {v['token']:v['inventory_micros'] for v in state['instruments']}=={t:(1_000_000 if t in tokens else 0) for t in (tokens+cycle_tokens(start+300) if a.cycle else tokens)}
            if a.parameters:
                parameter_file.write_text(json.dumps(dict(document,unknown_field=True)))
                invoke(ctl,'auto-configure',work/'ctl.sock',session,'bad-parameters',opening_parameters['sha256'],parameter_file,refuse='invalid-parameters')
                parameter_file.write_text(json.dumps(document))
                applied_parameters=None
                def configure_ready(state):
                    global request,applied_parameters
                    if state['financial_pending']: return False
                    request+=1
                    result=subprocess.run([str(ctl),'auto-configure',str(work/'ctl.sock'),str(session),
                        'auto-'+str(request),opening_parameters['sha256'],str(parameter_file)],env=env,text=True,capture_output=True,timeout=20)
                    # A new read scan may begin between INFO and this command.
                    # Retry only an explicit refusal, with the same expected hash.
                    if result.returncode:
                        assert 'parameter-update-rejected' in result.stdout+result.stderr,(result.stdout,result.stderr)
                        return False
                    applied_parameters=parameters(json.loads(result.stdout)['data'])
                    return True
                wait(configure_ready)
                assert applied_parameters['revision']==1 and applied_parameters['document']==document
                assert applied_parameters['previous']==list(bytes.fromhex(opening_parameters['sha256']))
                assert info()['cash_micros']==9_196_000 and info()['cash_fees_micros']==4000
                invoke(ctl,'auto-configure',work/'ctl.sock',session,'stale-parameters',opening_parameters['sha256'],parameter_file,refuse='parameter-update-rejected')
                parameter_qty=2
                command('resume','new-parameter-quotes'); wait(lambda s: counts['post']==10)
                assert counts['sdk']==10 and all(int(o['request']['order']['takerAmount'])==2_000_000 for o in list(orders.values())[-2:])
                before_cancel=counts['delete']; command('pause','check revised holds')
                wait(lambda s: counts['delete']==before_cancel+2)
                revised=info(); latest=set(list(orders)[-2:])
                assert {o['held'] for o in revised['orders'] if o['hash'] in latest}=={808_192}
                cancel_confirmed=True; wait(lambda s: all(o['held']==0 for o in s['orders']))
                parameter_file.unlink()
                process.kill(); assert process.wait(5)==-9
                session+=1; process=start_service()
                state=wait(lambda s: s['strategy_stream']['startup_queries_remaining']==0)
                assert state['runtime']['paused'] and counts['post']==10 and state['cash_micros']==9_196_000
                assert parameter_view()==applied_parameters
                parameter_report=dict(revision=1,opening_sha256=opening_parameters['sha256'],effective_sha256=applied_parameters['sha256'],
                    btc_quantity_micros=2_000_000,eth_configured_quantity_micros=3_000_000,
                    signed_btc_orders_after_update=2,updated_pair_hold_micros=1_616_384,
                    stale_session_refused=True,active_update_refused=True,cancel_pending_update_refused=True,
                    malformed_document_refused=True,stale_fingerprint_refused=True,
                    old_fees_and_inventory_preserved=True,parameter_file_removed=True,restart_kept_revision_without_resend=True)
            if a.cycle:
                print(json.dumps(dict(waiting_for_rollover_seconds=round(start+300-time.time(),2),counts=counts)),flush=True)
                wait(lambda s: time.time()>=start+300 and all(b['binding']['market']!=1 for b in s['strategy_stream']['recorded_sources']['books']),timeout=310)
                if a.redemption:
                    state=wait(lambda s: len(s.get('redemption_work',[]))==1,timeout=30)
                    exported=[]
                    def export_ready(_):
                        global exported
                        exported=invoke(ctl,'redeem-requests',work/'ctl.sock')['data']['requests']
                        return len(exported)==1
                    # Recorded work can outlive a temporary pending scan. Export
                    # has its own stricter current-balance/account readiness gate.
                    state=wait(export_ready,timeout=30)
                    assert len(exported)==1 and exported[0]['request']['market']==1
                    redemption_key=exported[0]['request_id']; before_cash=state['cash_micros']
                    # Session is checked on the actual local control protocol.
                    invoke(ctl,'redeem-result',work/'ctl.sock',session-1,'stale-result',redemption_key,redemption_tx,'fixture-approved',refuse='stale-session')
                    command('redeem-result',redemption_key,redemption_tx,'fixture-approved')
                    command('redeem-result',redemption_key,redemption_tx,'fixture-approved')
                    invoke(ctl,'redeem-result',work/'ctl.sock',session,'changed-result',redemption_key,'0x'+'76'*32,'fixture-approved',refuse='redemption-result-rejected')
                    state=wait(lambda s: s['maintenance']['redemption_faults'] and counts.get('redemption_reads',0)>=2)
                    assert state['cash_micros']==before_cash and state['redemption_work'][0]['status']=='receipt_pending'
                    assert not invoke(ctl,'redeem-requests',work/'ctl.sock')['data']['requests']
                    process.kill(); assert process.wait(5)==-9
                    # A new source session must bootstrap this window's opening
                    # TWAP; the old connection's observations were discarded.
                    ws.start_s=start+300
                    session+=1; process=start_service()
                    state=wait(lambda s: s['maintenance']['redemption_faults'])
                    assert state['redemption_work'][0]['request_id']==redemption_key and state['cash_micros']==before_cash
                    assert not invoke(ctl,'redeem-requests',work/'ctl.sock')['data']['requests']
                    assert counts['post']==8 and state['runtime']['paused']
                    redemption_height=102+(int(time.time())-settled_at)//2
                    while int(time.time())<int(block(redemption_height)['timestamp'],16): time.sleep(.05)
                    redemption_ready=True
                    retired=lambda s: s.get('history',{}).get('markets',{}).get('markets',0)==1
                    state=wait(lambda s: s['cash_micros']==final_cash and (retired(s) or any(w['status']=='confirmed' for w in s.get('redemption_work',[]))),timeout=30)
                    assert len(state.get('redemptions',[]))==(0 if retired(state) else 1) and all(v['inventory_micros']==0 for v in state['instruments'])
                    # A balance read may see the external transaction before the
                    # receipt lane. Resume any discrepancy latch explicitly.
                    wait(lambda s: all(v['balances']['healthy_reads']>=2 for v in s['instruments']))
                    state=info()
                    for asset in state['instruments']:
                        if asset['balances']['gate']=='Paused': command('resume-balances','fixture-reconciled',asset['token'])
                    wait(lambda s: all(v['authorizations']['gate']=='Checked' for v in s['instruments']))
                    redemption_report=dict(request_id=redemption_key,reported_transaction=redemption_tx,credit_micros=1_000_000,
                        result_retried=True,stale_session_refused=True,changed_transaction_refused=True,
                        pending_survived_sigkill=True,no_pending_reexport=True,receipt_unavailable_did_not_credit=True,
                        pre_work_reader_compatible=not a.market_retirement,verified_conversion_exactly_once=True)
                    if a.cost_release:
                        state=wait(lambda s: retired(s) or len(s['automation'].get('released_strategy_costs',[]))==2)
                        if not retired(state):
                            released=state['automation']['released_strategy_costs']
                            assert {str(int.from_bytes(bytes(r['instrument']),'big')) for r in released}==set(tokens)
                            assert sum(r['cost_micros'] for r in released)==804_000
                            assert all(r['transaction']==list(bytes.fromhex(redemption_tx[2:])) for r in released)
                        redemption_report['strategy_cost_release']=dict(shared_limit_micros=1_000_000,
                            released_micros=804_000,instruments=2,remaining_before_release_micros=196_000,
                            minimum_next_quote_cost_micros=400_000)
                    if a.market_retirement:
                        state=wait(retired,timeout=30)
                        assert not state.get('redemptions',[]) and not state.get('redemption_work',[])
                        assert not state['automation'].get('released_strategy_costs',[])
                        assert all(t not in {i['token'] for i in state['instruments']} for t in tokens)
                        resident=len(state['instruments'])
                        scopes=state['maintenance']['market_retirement']
                        assert all(n==resident for n in scopes.values()),scopes
                        assert len(state['history']['scopes'])==resident
                        redemption_report['market_retirement']=dict(retired_markets=1,resident_instruments=resident,
                            scheduler_scopes=scopes,shared_cash_preserved=True,completed_work_removed=True)
                        process.kill(); assert process.wait(5)==-9
                        session+=1; process=start_service()
                        state=wait(lambda s: s['strategy_stream']['startup_queries_remaining']==0 and s['maintenance']['scan_coverage_fresh'])
                        assert retired(state) and state['cash_micros']==final_cash and counts['post']==8
                        assert state['runtime']['paused'] and state['automation']['paused']
                        assert all(t not in {i['token'] for i in state['instruments']} for t in tokens)
                        redemption_report['market_retirement']['restart_kept_primary_and_cash_without_resend']=True
                command('resume','fixture-next-window')
                state=wait(lambda s: counts['post']>=10,timeout=30)
                assert counts['post']==10 and counts['sdk']==10 and state['cash_micros']==final_cash
                assert {o['token'] for o in list(orders.values())[-2:]}==set(cycle_tokens(start+300))
                assert all(int(o['request']['order']['expiration'])==start+660 for o in list(orders.values())[-2:])
                assert max(o['id'] for o in state['orders'])>8
                before_cancel=counts['delete']
                command('pause','check next-window holds'); wait(lambda s: counts['delete']==before_cancel+2)
                state=info(); pending_pair(state,final_cash)
                wait(lambda s: sum(o['held'] for o in s['orders'])==816_384)
                cancel_confirmed=True; wait(lambda s: all(o['held']==0 for o in s['orders']))
        command('cancel-all'); wait(lambda s: not s['runtime']['cancel_all'])
        command('shutdown','fixture complete')
        shutdown_output,shutdown_error=process.communicate(timeout=5)
        assert process.returncode==0,shutdown_error
        assert json.loads(shutdown_output)['cash_micros']==final_cash
        if a.market_retirement:
            capsule=run('auto-market-history',1)
            assert sum(r['cost_micros'] for r in capsule['cost_releases'])==804_000
            assert capsule['redemptions'][0]['cash_micros']==1_000_000 and len(capsule['assets'])==2
            assert capsule['work'][0]['key']==list(bytes.fromhex(redemption_key))
            for oid in sorted(filled_ids):
                # A cold order still reaches the authenticated GET/trade/receipt
                # path; this command never signs a new order.
                synced=run('sync-trades',oid,clob,providers)
                assert synced['cash_micros']==final_cash and synced['cash_fees_micros']==4000
            redemption_report['market_retirement']['cold_cli_sync_replays']=True
            redemption_report['market_retirement']['cold_cli_order_ids']=sorted(filled_ids)
        if a.history:
            synced=run('sync-trades',historical_id,clob,providers)
            assert synced['cash_micros']==9_196_000 and synced['cash_fees_micros']==4000
            assert historical_id not in {o['id'] for o in synced['orders']}
            history_report['cold_cli_sync_replays']=True
        if a.retain_account:
            shutil.copytree(work/'account',a.retain_account)
            retained=[f for f in a.retain_account.rglob('*') if f.is_file()]
            print(json.dumps(dict(retained_account=str(a.retain_account),files=len(retained),bytes=sum(f.stat().st_size for f in retained))),flush=True)
        final=run('info')
        key.unlink(); api.unlink(); reference_key.unlink(); clob.unlink()
        before=[p.read_bytes() for p in sorted((work/'account').glob('*.pmj'))]
        invoke(a.legacy_binary.resolve(),'info',work/'account',refuse=('Json','automation cycle discovery only') if a.cost_release else ('automation cycle discovery only' if a.redemption else 'Json'))
        assert run('auto-resimulate')==final
        assert before==[p.read_bytes() for p in sorted((work/'account').glob('*.pmj'))]
        assert all(secret.encode() not in b for b in before for secret in ws.secrets.values())
        report=dict(engine_sha256=hashlib.sha256(a.binary.read_bytes()).hexdigest(),counts=counts,
            continuous_authenticated_service=True,history_capacity_scenario=a.history,history=history_report,redemption=redemption_report,parameters=parameter_report,ready_seconds=ready_seconds,automatic_cycle=a.cycle,real_window_rollover=a.cycle,metadata_checked=a.cycle,shared_hold_micros=816_384,cash_micros=final['cash_micros'],cash_fees_micros=4000,
            inventories=[v['inventory_micros'] for v in final['instruments']],
            disconnect_before_prepared=not a.history,disconnect_cancels=not a.history,reconnect_resnapshots=not a.history,pause_holds_until_evidence=not a.history,
            restart_paused_without_resend=True,startup_extra_hold_micros=startup_extra_hold,offline_resimulation=True,old_reader_refused=True,
            reference_secrets_absent_from_journal=True,production_placement_qualified=final['live_placement_qualified'])
        a.output.parent.mkdir(parents=True,exist_ok=True); a.output.write_text(json.dumps(report,indent=2)+'\n'); print(json.dumps(report))
    except BaseException as exc:
        failure=dict(error=repr(exc),counts=counts)
        try: failure['state']=info()
        except BaseException as read_error: failure['state_error']=repr(read_error)
        a.output.parent.mkdir(parents=True,exist_ok=True)
        a.output.with_suffix('.failure.json').write_text(json.dumps(failure,indent=2)+'\n')
        if a.retain_account and (work/'account').exists():
            failed=a.retain_account.with_name(a.retain_account.name+'-failed')
            if not failed.exists(): shutil.copytree(work/'account',failed)
        raise
    finally:
        clock_release.set()
        for process in processes:
            if process.poll() is None: process.kill(); process.wait(5)
        ws.stop.set()
        for server,thread in servers: server.shutdown(); server.server_close(); thread.join(timeout=2)
        oracle.kill(); oracle.communicate(timeout=3); oracle_error.close()
