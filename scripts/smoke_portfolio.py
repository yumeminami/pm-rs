#!/usr/bin/env python3
"""Two signed instruments, one cash owner. Public fixtures, loopback servers only."""
import argparse
import base64
import hashlib
import hmac
import json
import os
import subprocess
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from socketserver import TCPServer

p = argparse.ArgumentParser()
p.add_argument('--binary', type=Path, required=True)
p.add_argument('--legacy-binary', type=Path, required=True)
p.add_argument('--mode', choices=('eoa', 'owner', 'session'), default='eoa')
p.add_argument('--crash', action='store_true')
p.add_argument('--maintenance', action='store_true')
p.add_argument('--ctl', type=Path)
p.add_argument('--output', type=Path, required=True)
a = p.parse_args()
assert not a.maintenance or (a.mode == 'eoa' and a.ctl)
root = Path(__file__).resolve().parents[1]
rows = json.loads((root/'docs/evidence/signing/portfolio_vectors.json').read_text())['rows']
orders = [r for r in rows if r['mode'] == a.mode and r['kind'] == 'portfolio']
assert len(orders) == 4
first = orders[0]
tokens = [r['fields']['tokenId'] for r in orders[:2]]
f = first['fields']
identity = dict(protocol_version=3, chain_id=137, exchange=first['exchange'], signature_type=f['signatureType'],
                maker=f['maker'], signer=first['authorizer'], builder=f['builder'], metadata=f['metadata'])
if a.mode == 'session': identity['wallet_signer'] = 'session_key'
credentials = json.loads((root/'fixtures/discovery_auth.json').read_text())['credentials']
credentials['address'] = first['authorizer']
maker = identity['maker']
topic = json.loads((root/'fixtures/ctf_v2_receipts.json').read_text())['topic']
pusd = '0xc011a7e12a19f7b1f670d46f03b03f3342e82dfb'
positions = '0x006f54f7f9a22e0000cc2ab60031000000ae9fef'
metadata = json.loads((root/'fixtures/market_position_5m.json').read_text())
metadata.update(slug='btc-updown-5m-1795709400',closed=True)
def word(n): return format(n, '064x')
def challenge(row):
    raw = bytes.fromhex(row['signature'][2:])
    return '0x1626ba7e' + row['order_digest'][2:] + word(64) + word(len(raw)) + raw.hex() + '00' * (-len(raw) % 32)
challenges = {challenge(r): r for r in rows if r['mode'] == a.mode and r['kind'] == 'challenge'}

with tempfile.TemporaryDirectory(prefix='pm-portfolio-smoke-') as directory:
    work = Path(directory)
    key_dir = work/'credentials'; key_dir.mkdir(mode=0o700)
    key_file = key_dir/'pm-signing-key'; api_file = work/'api.json'
    env = dict(os.environ, CREDENTIALS_DIRECTORY=str(key_dir))
    env.pop('PM_ENGINE_PAUSE_AT', None)
    servers, errors, snapshots = [], [], []
    received, settled = set(), set()
    counts = dict(post=0, get=0, delete=0, receipt=0, market=0, balance_tokens={t: 0 for t in tokens}, authorization=0)
    sample = dict(height=99, hash='0x'+'03'*32, timestamp=int(time.time())-10, cash=10_000_000)
    inventories = {t: 0 for t in tokens}
    process = None
    def key():
        key_file.write_text(first['private_key']+'\n'); key_file.chmod(0o600)
    def run(action, *args, refuse=None, crash=False, binary=None):
        cmd = [str((binary or a.binary).resolve()), action, str(work/'account')]
        if action in ('place-clob', 'recover-clob', 'cancel-clob'): cmd += [str(work/'clob.json')]
        if crash:
            proc = subprocess.Popen(cmd+list(args), text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                    env=dict(env, PM_ENGINE_PAUSE_AT='after-response-commit'))
            try: out, err = proc.communicate(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill(); out, err = proc.communicate(timeout=3)
                assert proc.returncode == -9 and 'CHECKPOINT after-response-commit' in out, (out, err)
                return
            raise AssertionError(('crash hook did not stop', out, err))
        proc = subprocess.run(cmd+list(args), text=True, capture_output=True, env=env, timeout=12)
        assert not errors, errors
        if refuse:
            assert proc.returncode != 0 and refuse in proc.stderr, (action, proc.stdout, proc.stderr)
            return
        assert proc.returncode == 0, (action, proc.stderr)
        return json.loads(proc.stdout)
    def receipt(order_id):
        row = orders[order_id-1]; fields = row['fields']; side = fields['side']
        tx = '0x'+f'{0x32+order_id:02x}'*32; block = '0x'+f'{3+order_id:02x}'*32
        cash, fee = (1_000_000, 10_000) if side == 0 else (1_250_000, 5_000)
        making, taking = (cash, 2_500_000) if side == 0 else (2_500_000, cash)
        data = '0x'+''.join(word(v) for v in (side, int(fields['tokenId']), making, taking, fee))
        data += fields['builder'][2:]+fields['metadata'][2:]
        logs = [dict(address=identity['exchange'], topics=[topic,row['order_digest'],'0x'+maker[2:].rjust(64,'0'),'0x'+'00'*12+'66'*20],
                     data=data,blockHash=block,blockNumber=hex(99+order_id),transactionHash=tx,logIndex=hex(i),removed=False) for i in range(2)]
        return dict(transactionHash=tx,blockHash=block,blockNumber=hex(99+order_id),status='0x1',logs=logs)
    class Handler(BaseHTTPRequestHandler):
        def log_message(self,*args): pass
        def send(self,value,status=200):
            body=json.dumps(value).encode(); self.send_response(status); self.send_header('Content-Length',str(len(body)))
            self.end_headers(); self.wfile.write(body)
        def do_GET(self): self.handle_request()
        def do_POST(self): self.handle_request()
        def do_DELETE(self): self.handle_request()
        def handle_request(self):
            try: self.respond()
            except Exception as exc:
                errors.append(repr(exc)); self.send(dict(error=str(exc)),500)
        def respond(self):
            body=self.rfile.read(int(self.headers.get('Content-Length','0')))
            if self.path=='/time': self.send(int(time.time())); return
            if self.path.startswith('/markets'):
                counts['market']+=1; self.send(metadata); return
            if self.path.startswith('/order') or self.path.startswith('/data/'):
                ts=self.headers['POLY_TIMESTAMP']
                signed=(ts+self.command+self.path.split('?')[0]).encode()+body
                expected=base64.urlsafe_b64encode(hmac.new(base64.urlsafe_b64decode(credentials['api_secret']),signed,hashlib.sha256).digest()).decode()
                assert hmac.compare_digest(expected,self.headers['POLY_SIGNATURE'])
                assert self.headers['POLY_API_KEY']==credentials['api_key'] and self.headers['POLY_PASSPHRASE']==credentials['passphrase']
                assert self.headers['POLY_ADDRESS']==identity['signer']
                counts[self.command.lower()]+=1
                if self.path.startswith('/data/trades'):
                    self.send(dict(data=[],next_cursor='LTE=',limit=100,count=0)); return
                if self.command=='POST':
                    actual=json.loads(body); order_id=actual['order']['salt']; assert order_id in (1,2,3,4) and order_id not in received
                    row=orders[order_id-1]; assert actual==dict(row['envelope'],postOnly=False), (order_id,actual)
                    received.add(order_id); self.send(dict(success=True,orderID=row['order_digest'],status='LIVE')); return
                assert self.command=='GET', 'terminal cancel must not DELETE'
                row=next(r for r in orders if self.path=='/data/order/'+r['order_digest']); order_id=int(row['fields']['salt'])
                assert order_id in received
                self.send(dict(id=row['order_digest'],status='MATCHED' if order_id in settled else 'LIVE',asset_id=row['fields']['tokenId'],
                               side=row['envelope']['order']['side'],price='0.44',original_size='5',size_matched='5' if order_id in settled else '0',
                               expiration='2000000000',owner=credentials['api_key'],maker_address=maker,order_type='GTD')); return
            req=json.loads(body); method,params=req['method'],req['params']
            if method=='eth_chainId': result='0x89'
            elif self.path.startswith('/receipt/'):
                order_id=int(self.path.rsplit('/',1)[1]); proof=receipt(order_id); counts['receipt']+=1
                if method=='eth_getTransactionReceipt':
                    assert params==[proof['transactionHash']]; result=proof
                else:
                    assert method=='eth_getBlockByNumber' and params[0] in ('finalized',proof['blockNumber'])
                    result=dict(number=proof['blockNumber'],hash=proof['blockHash'])
            elif method=='eth_getBlockByNumber':
                assert params[0] in ('finalized',hex(sample['height']))
                result=dict(number=hex(sample['height']),hash=sample['hash'],timestamp=hex(sample['timestamp']))
            elif method=='eth_getCode':
                assert params==[maker,dict(blockHash=sample['hash'],requireCanonical=True)]
                result='0x6000'
            else:
                assert self.path=='/rpc' and method=='eth_call'
                assert params[1]==dict(blockHash=sample['hash'],requireCanonical=True)
                data=params[0]['data']; selector=data[2:10]
                if selector=='1626ba7e':
                    oracle=challenges[data]
                    assert oracle['block']['hash']==list(bytes.fromhex(sample['hash'][2:]))
                    assert params[0]==dict(to=maker,data=data,**{'from':identity['exchange']})
                    result='0x1626ba7e'+'00'*28
                else:
                    assert selector in ('70a08231','00fdd58e','dd62ed3e','e985e9c5')
                    assert data[10:74]==maker[2:].rjust(64,'0')
                    cash=selector in ('70a08231','dd62ed3e')
                    assert params[0]['to']==(pusd if cash else positions)
                    if selector in ('dd62ed3e','e985e9c5'):
                        assert data[74:]==identity['exchange'][2:].rjust(64,'0'); counts['authorization']+=1
                        value=5_000_000 if cash else 1
                    elif cash: value=sample['cash']
                    else:
                        t=str(int(data[74:],16)); assert t in tokens; counts['balance_tokens'][t]+=1; value=inventories[t]
                    result='0x'+word(value)
            self.send(dict(jsonrpc='2.0',id=req['id'],result=result))
    class Server(ThreadingHTTPServer):
        def server_bind(self):
            TCPServer.server_bind(self); self.server_name,self.server_port=self.server_address
    try:
        origins=[]
        for _ in range(3):
            server=Server(('127.0.0.1',0),Handler); thread=threading.Thread(target=server.serve_forever,daemon=True); thread.start()
            servers.append((server,thread)); origins.append('http://127.0.0.1:'+str(server.server_port))
        key(); api_file.write_text(json.dumps(credentials)); api_file.chmod(0o600)
        (work/'clob.json').write_text(json.dumps(dict(endpoint=origins[0],credentials_file=api_file.name)))
        (work/'identity.json').write_text(json.dumps(identity))
        (work/'portfolio.json').write_text(json.dumps(dict(version=1,instruments=[dict(token=t,tick='0.01') for t in tokens])))
        (work/'providers.json').write_text(json.dumps(dict(providers=[o+'/rpc' for o in origins[1:]])))
        opened=run('init-portfolio','10000000',str(work/'portfolio.json'),str(work/'identity.json'),str(work/'clob.json'))
        assert opened['accounting_version']==6 and not opened['portfolio_qualified'] and not opened['live_placement_qualified']
        before=[p.read_bytes() for p in sorted((work/'account').glob('*.pmj'))]
        rejected=subprocess.run([str(a.legacy_binary.resolve()),'info',str(work/'account')],capture_output=True,text=True,env=env,timeout=8)
        assert rejected.returncode!=0 and before==[p.read_bytes() for p in sorted((work/'account').glob('*.pmj'))]
        (work/'identity.json').unlink(); run('check-clock')
        for t in tokens:
            for _ in range(2): run('reconcile-balances',t,str(work/'providers.json'))
            run('check-authorizations',t,str(work/'providers.json'))
        assert run('info')['portfolio_qualified']
        def write_order(order_id, asset=None, side=None):
            row=orders[min(order_id,4)-1]; f=row['fields']
            value=dict(id=order_id,token=asset or f['tokenId'],side=side or row['envelope']['order']['side'],price='0.44',size='5',order_type='GTD',
                       expiration=2000000000,salt=order_id,timestamp_ms=1700000000000,cash_fee_cap=100000)
            (work/'input.json').write_text(json.dumps(value))
        for order_id in (1,2):
            write_order(order_id); run('place-clob',str(work/'input.json'),crash=(a.crash and order_id==2))
        assert counts['post']==2
        held=run('info'); assert len(held['orders'])==2 and held['available_cash_micros']==400_000, held
        key_file.unlink(); write_order(9,tokens[0],'BUY')
        run('place-clob',str(work/'input.json'),refuse='insufficient available funds')
        assert counts['post']==2 and len(run('info')['orders'])==2
        key()
        for order_id in (1,2,3,4):
            if order_id>=3:
                write_order(order_id); run('place-clob',str(work/'input.json'))
            proof=receipt(order_id)
            config=work/'receipts.json'; config.write_text(json.dumps(dict(providers=[o+'/receipt/'+str(order_id) for o in origins[1:]])))
            result=run('settle',str(order_id),proof['transactionHash'],str(config)); settled.add(order_id)
            t=orders[order_id-1]['fields']['tokenId']; buy=order_id<=2
            sample.update(height=99+order_id,hash=proof['blockHash'],timestamp=int(time.time())-2,
                          cash=sample['cash']+(-2_020_000 if buy else 2_490_000))
            inventories[t]+=5_000_000 if buy else -5_000_000
            assert result['cash_micros']==sample['cash']
            actual={r['token']:r['inventory_micros'] for r in result['instruments']}; assert actual==inventories
            run('recover-clob')
            for t in tokens:
                run('reconcile-balances',t,str(work/'providers.json')); run('check-authorizations',t,str(work/'providers.json'))
            if order_id==1:
                write_order(9,tokens[1],'SELL'); key_file.unlink()
                run('place-clob',str(work/'input.json'),refuse='insufficient available funds')
                assert counts['post']==2; key()
            snapshots.append(dict(after_order=order_id,cash=sample['cash'],inventories=dict(inventories)))
        assert sample['cash']==10_940_000 and all(n==0 for n in inventories.values())
        for order_id in (1,2,3,4): run('cancel-clob',str(order_id))
        assert counts['post']==4 and counts['delete']==0
        maintenance=False
        if a.maintenance:
            socket=str(work/'control.sock')
            service=dict(version=1,socket=socket,poll_ms=100,transport=dict(kind='clob',config=str(work/'clob.json')),
                         maintenance=dict(version=1,providers=[o+'/rpc' for o in origins[1:]],balances_ms=100,authorizations_ms=100,discovery_ms=100,receipt_ms=100))
            (work/'service.json').write_text(json.dumps(service)); baseline=dict(counts['balance_tokens'])
            with (work/'service.log').open('w') as log:
                process=subprocess.Popen([str(a.binary.resolve()),'serve',str(work/'account'),str(work/'service.json')],stdout=log,stderr=log,env=env)
                deadline=time.monotonic()+12
                while time.monotonic()<deadline:
                    assert process.poll() is None,(work/'service.log').read_text()
                    if Path(socket).exists():
                        info=subprocess.run([str(a.ctl.resolve()),'info',socket],capture_output=True,text=True,timeout=3)
                        if info.returncode==0:
                            data=json.loads(info.stdout)['data']
                            if data['portfolio_qualified'] and all(counts['balance_tokens'][t]>=baseline[t]+2 for t in tokens): break
                    time.sleep(.05)
                else: raise AssertionError('maintenance did not qualify both instruments')
                stopped=subprocess.run([str(a.ctl.resolve()),'shutdown',socket,str(data['runtime']['session']),'portfolio-stop','fixture complete'],capture_output=True,text=True,timeout=3)
                assert stopped.returncode==0,stopped.stderr
                assert process.wait(timeout=5)==0
                process=None; maintenance=True
        key_file.unlink()
        for t,outcome in zip(tokens,('Up','Down')):
            (work/'market.json').write_text(json.dumps(dict(endpoint=origins[0],market_id=metadata['id'],outcome=outcome)))
            closed=run('check-market',t,str(work/'market.json'))
            row=next(r for r in closed['instruments'] if r['token']==t)
            assert row['market']['state']['closed_seen'] and row['market']['gate']=='Held'
        before=run('info'); assert before['cash_fees_micros']==60_000
        api_file.unlink(); after=run('info'); assert before==after
        data=b''.join(p.read_bytes() for p in (work/'account').glob('*.pmj'))
        for secret in [credentials['api_key'],credentials['api_secret'],credentials['passphrase'],first['private_key']]+[r['signature'] for r in orders]:
            assert secret.encode() not in data
        report=dict(mode=a.mode,crash=a.crash,maintenance_both_instruments=maintenance,
                    binary_sha256=hashlib.sha256(a.binary.read_bytes()).hexdigest(),legacy_binary_sha256=hashlib.sha256(a.legacy_binary.read_bytes()).hexdigest(),
                    sdk_vectors_sha256=hashlib.sha256((root/'docs/evidence/signing/portfolio_vectors.json').read_bytes()).hexdigest(),
                    old_reader_refused_without_journal_mutation=True,signed_wire_matches_sdk=True,shared_allowance_and_cash=True,per_instrument_market_bound=True,
                    cross_instrument_sell_refused=True,keyless_replay_identical=True,redacted_journal=True,
                    counts=counts,snapshots=snapshots,final_cash_micros=sample['cash'],live_orders_sent=0,real_credentials_used=False)
        a.output.write_text(json.dumps(report,indent=2,sort_keys=True)+'\n')
        print(json.dumps(dict(mode=a.mode,orders=counts['post'],final_cash=sample['cash'],maintenance=maintenance)))
    finally:
        if process is not None and process.poll() is None: process.kill(); process.wait(timeout=5)
        for server,thread in servers: server.shutdown(); server.server_close(); thread.join(timeout=3)
