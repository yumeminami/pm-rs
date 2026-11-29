#!/usr/bin/env python3
"""Continue a 4000-receipt journal with 128 receipts via the real service scheduler.

Synthetic loopback CLOB and two RPC providers; no submission or live qualification.
The seed is built by the pinned engine test binary using real receipt verification.
"""
import argparse
import base64
import copy
import hashlib
import hmac
import json
import os
from pathlib import Path
import selectors
import shutil
import signal
import subprocess
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from socketserver import TCPServer
from urllib.parse import parse_qs, urlsplit

p = argparse.ArgumentParser()
p.add_argument('--binary', type=Path, required=True)
p.add_argument('--seed-test', type=Path, required=True)
p.add_argument('--legacy-binary', type=Path, required=True,
               help='frozen 6112930 reader, which already understands order history')
p.add_argument('--output', type=Path, required=True)
p.add_argument('--retain-account', type=Path)
a = p.parse_args()
if a.retain_account and a.retain_account.exists():
    p.error('retained account destination exists')
root = Path(__file__).resolve().parents[1]
env = dict(os.environ, PYTHONDONTWRITEBYTECODE='1')
env.pop('PM_ENGINE_PAUSE_AT', None)
env.pop('CREDENTIALS_DIRECTORY', None)
creds = json.loads((root / 'fixtures/discovery_auth.json').read_text())['credentials']
creds['api_key'] = 'test-owner'
creds['address'] = '0x1a642f0e3c3af545e7acbd38b07251b3990914f1'
errors, servers, processes = [], [], []
counts = dict(pages=0, receipts=0, post=0, delete=0)
manifest = None
changed_anchor = False


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def first_execution_retirement(data):
    # Locate an unchanged PMJ1 frame in this synthetic single-segment fixture.
    # The legacy reader validates CRCs and the complete prefix independently.
    offset = 0
    while offset < len(data):
        assert data[offset:offset + 4] == b'PMJ1'
        length = int.from_bytes(data[offset + 4:offset + 8], 'little')
        end = offset + 44 + length
        assert length <= 1 << 20 and end <= len(data)
        payload = data[offset + 44:end]
        if payload.startswith(b'engine_json='):
            value = json.loads(payload[len(b'engine_json='):])
            if isinstance(value, dict) and value.get('history_version') == 2:
                assert value['event']['history'] == 'retire_execution'
                return offset, end
        offset = end
    raise AssertionError('execution retirement frame missing')


def transaction(number):
    return '0x' + format(number, '064x')


def receipt(number):
    index = (number + 1) % 2
    value = copy.deepcopy(json.loads(manifest['prototypes'][index]['readings'][0]['receipt'])['result'])
    value['transactionHash'] = transaction(number)
    for log in value['logs']:
        log['transactionHash'] = value['transactionHash']
    if changed_anchor and number == 1:
        value['blockHash'] = '0x' + '66' * 32
        for log in value['logs']:
            log['blockHash'] = value['blockHash']
    return value


def block(height):
    value = '44' if height == 100 else '77'
    if changed_anchor and height == 100:
        value = '66'
    return dict(number=hex(height), hash='0x' + value * 32, timestamp=hex(int(time.time()) - 2))


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def send(self, value):
        body = json.dumps(value).encode()
        self.send_response(200)
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def handle_request(self):
        try:
            self.respond()
        except (BrokenPipeError, ConnectionResetError):
            pass
        except Exception as error:
            errors.append(repr(error))
            self.send(dict(error=repr(error)))

    do_POST = do_GET = do_DELETE = handle_request

    def respond(self):
        body = self.rfile.read(int(self.headers.get('Content-Length', '0')))
        path = urlsplit(self.path)
        if path.path == '/time':
            self.send(int(time.time()))
            return
        if path.path in ('/ws', '/ws/market'):
            # The enrolled strategy stays paused with unavailable feeds. Receipt
            # maintenance still has to finish while placement remains held.
            self.send_response(503)
            self.send_header('Content-Length', '0')
            self.end_headers()
            return
        if path.path.startswith(('/data/', '/order')):
            signed = (self.headers['POLY_TIMESTAMP'] + self.command + path.path).encode() + body
            expected = base64.urlsafe_b64encode(hmac.new(base64.urlsafe_b64decode(creds['api_secret']), signed, hashlib.sha256).digest()).decode()
            assert hmac.compare_digest(expected, self.headers['POLY_SIGNATURE'])
            assert self.headers['POLY_ADDRESS'] == creds['address']
            if path.path == '/order':
                counts[self.command.lower()] += 1
                raise AssertionError('unexpected submission/cancellation in paused receipt scenario')
            if path.path.startswith('/data/order/'):
                hashes = ['0x' + bytes(value).hex() for value in manifest['hashes']]
                order_hash = path.path.rsplit('/', 1)[1]
                index = hashes.index(order_hash)
                self.send(dict(id=order_hash, status='CANCELED', asset_id=('1234', '5678')[index],
                    side='BUY', price='0.40', original_size='1', size_matched='0.2064',
                    expiration='1300', owner='test-owner', maker_address=creds['address'], order_type='GTD'))
                return
            assert path.path == '/data/trades'
            query = parse_qs(path.query)
            assert query['maker_address'] == [creds['address']]
            token = query['asset_id'][0]
            assert token in ('1234', '5678') and query['next_cursor'] == ['MA==']
            index = 0 if token == '1234' else 1
            order_hash = '0x' + bytes(manifest['hashes'][index]).hex()
            selected = [n for n in range(4001, 4129) if (n + 1) % 2 == index]
            rows = [dict(id='capacity-fill-' + str(n), taker_order_id='0x' + '88' * 32,
                         asset_id=token, side='SELL', size='0.0001', price='0.40',
                         status='TRADE_STATUS_MINED', match_time='1000', owner='other-owner',
                         maker_address='0x' + '66' * 20, trader_side='MAKER', transaction_hash=transaction(n),
                         maker_orders=[dict(order_id=order_hash, owner='test-owner', maker_address=creds['address'],
                                            asset_id=token, side='BUY', matched_amount='0.0001', price='0.40')])
                    for n in selected]
            counts['pages'] += 1
            self.send(dict(limit=100, count=len(rows), data=rows, next_cursor='LTE='))
            return
        assert path.path == '/rpc'
        request = json.loads(body)
        method, params = request['method'], request['params']
        if method == 'eth_chainId':
            result = '0x89'
        elif method == 'eth_getTransactionReceipt':
            number = int(params[0], 16)
            assert 1 <= number <= 4128
            result = receipt(number)
            counts['receipts'] += 1
        elif method == 'eth_getBlockByNumber':
            result = block(102 if params[0] == 'finalized' else int(params[0], 16))
        else:
            assert method == 'eth_call' and params[1]['requireCanonical']
            assert params[1]['blockHash'] == block(102)['hash']
            data = params[0]['data']
            assert data[10:74] == creds['address'][2:].rjust(64, '0')
            selector = data[2:10]
            amount = {'70a08231': 9_830_752, 'dd62ed3e': 5_000_000,
                      'e985e9c5': 1, '00fdd58e': 206_400}[selector]
            result = '0x' + format(amount, '064x')
        self.send(dict(jsonrpc='2.0', id=request['id'], result=result))


class Server(ThreadingHTTPServer):
    def server_bind(self):
        TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address


with tempfile.TemporaryDirectory(prefix='pm-execution-history-') as folder:
    work = Path(folder)
    account, socket = work / 'account', work / 'control.sock'
    ctl = a.binary.resolve().with_name('pm-ctl')
    readiness, service_logs = [], []
    process = None
    maximum_resident = 0
    try:
        origins = []
        for _ in range(3):
            server = Server(('127.0.0.1', 0), Handler)
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            servers.append((server, thread))
            origins.append('http://127.0.0.1:' + str(server.server_port))
        providers = [o + '/rpc' for o in origins[1:]]
        seed = work / 'seed.json'
        seed.write_text(json.dumps(dict(origin=origins[0], providers=providers, account=str(account), manifest=str(work / 'manifest.json'))))
        a.output.parent.mkdir(parents=True, exist_ok=True)
        seed_log = a.output.with_suffix('.seed.log')
        with seed_log.open('w') as log:
            generator = subprocess.Popen([str(a.seed_test.resolve()), 'execution_service_seed', '--ignored', '--nocapture'],
                                         env=dict(env, PM_EXECUTION_SERVICE_SEED=str(seed)), stdout=log, stderr=subprocess.STDOUT,
                                         start_new_session=True)
            try:
                assert generator.wait(timeout=300) == 0, seed_log.read_text()
            except subprocess.TimeoutExpired:
                os.killpg(generator.pid, signal.SIGKILL)
                generator.wait()
                raise
        manifest = json.loads((work / 'manifest.json').read_text())
        assert manifest['seeded_receipts'] == 4000
        key = work / 'api.json'
        key.write_text(json.dumps(creds))
        key.chmod(0o600)
        clob = work / 'clob.json'
        clob.write_text(json.dumps(dict(endpoint=origins[0], credentials_file=key.name)))
        rpc = work / 'providers.json'
        rpc.write_text(json.dumps(dict(providers=providers)))
        reference_key = work / 'reference.json'
        reference_key.write_text(json.dumps({name: 'synthetic-execution-' + name
            for name in ('api_key', 'secret', 'passphrase', 'chainlink_api_key')}))
        reference_key.chmod(0o600)
        websocket = origins[0].replace('http:', 'ws:')
        service = work / 'service.json'
        service.write_text(json.dumps(dict(version=1, socket=socket.name, poll_ms=100,
            transport=dict(kind='clob', config=clob.name), maintenance=dict(version=1, providers=providers,
            balances_ms=500, authorizations_ms=1000, discovery_ms=300, receipt_ms=100),
            strategy_sources=dict(version=1, credentials_file=reference_key.name,
                reference=dict(version=1, endpoint=websocket + '/ws', symbols=['btcusd']),
                markets=[dict(market=1, source=dict(version=1, endpoint=websocket + '/ws/market',
                    condition_id='0x' + '03' * 32))]))))
        print('seed complete: 4000 verified receipts', flush=True)

        def invoke(binary, *args, refuse=None):
            result = subprocess.run([str(binary), *map(str, args)], env=env, capture_output=True, text=True, timeout=60)
            assert not errors, errors
            if refuse:
                assert result.returncode != 0 and refuse in result.stderr, (result.stdout, result.stderr)
                return
            assert result.returncode == 0, (args, result.stdout, result.stderr)
            return json.loads(result.stdout)

        def start_service():
            began = time.monotonic()
            error_path = a.output.with_suffix(f'.service-{len(processes) + 1}.stderr.log')
            error_log = error_path.open('w')
            service_logs.append(error_log)
            proc = subprocess.Popen([str(a.binary.resolve()), 'serve', str(account), str(service)],
                                    env=env, text=True, stdout=subprocess.PIPE, stderr=error_log)
            proc.error_path = error_path
            processes.append(proc)
            with selectors.DefaultSelector() as ready:
                ready.register(proc.stdout, selectors.EVENT_READ)
                assert ready.select(60), ('service readiness deadline', error_path.read_text())
            line = proc.stdout.readline()
            assert line and json.loads(line)['event'] == 'ready', (line, error_path.read_text())
            readiness.append(round(time.monotonic() - began, 3))
            print('service ready seconds: ' + str(readiness[-1]), flush=True)
            return proc

        def wait(predicate, timeout=180):
            global maximum_resident
            until = time.monotonic() + timeout
            while True:
                assert process.poll() is None, process.error_path.read_text()
                state = invoke(ctl, 'info', socket)['data']
                resident = state['history']['executions']['resident']
                maximum_resident = max(maximum_resident, resident)
                assert resident <= 2048 and counts['post'] == counts['delete'] == 0
                if predicate(state):
                    return state
                assert time.monotonic() < until, (counts, state)
                time.sleep(.05)

        process = start_service()
        before_kill = wait(lambda s: s['cash_micros'] <= 9_833_376)
        assert before_kill['cash_micros'] > 9_830_752 and before_kill['financial_pending']
        print('interrupting service with pending receipts', flush=True)
        process.kill()
        assert process.wait(5) == -9
        process = start_service()
        state = wait(lambda s: s['cash_micros'] == 9_830_752 and not s['history']['pending_receipts']
                     and s['history']['executions']['retired'] == 2112)
        assert state['runtime']['paused'] and state['automation']['paused']
        assert not state['financial_pending']
        assert state['cash_fees_micros'] == 4128
        assert [row['inventory_micros'] for row in state['instruments']] == [206_400, 206_400]
        invoke(ctl, 'shutdown', socket, state['runtime']['session'], 'execution-finished', 'fixture complete')
        stdout, stderr = process.communicate(timeout=5)
        assert process.returncode == 0, process.error_path.read_text()
        assert json.loads(stdout)['cash_micros'] == 9_830_752
        # Old verified receipt identity was retired before this service started.
        settled = invoke(a.binary.resolve(), 'settle', account, 1, transaction(1), rpc)
        assert settled['cash_micros'] == 9_830_752 and settled['cash_fees_micros'] == 4128
        before = [f.read_bytes() for f in sorted(account.glob('*.pmj'))]
        changed_anchor = True
        invoke(a.binary.resolve(), 'settle', account, 1, transaction(1), rpc, refuse='changed finalized anchor')
        changed_anchor = False
        assert before == [f.read_bytes() for f in sorted(account.glob('*.pmj'))]
        final = invoke(a.binary.resolve(), 'info', account)
        # ReconcileRecord is untagged, so serde hides the inner unknown variant.
        # Prove refusal is caused by the first new event using adjacent prefixes.
        legacy_case = work / 'legacy-prefix'
        shutil.copytree(account, legacy_case)
        journals = list(legacy_case.glob('*.pmj'))
        assert len(journals) == 1
        journal = journals[0]
        data = journal.read_bytes()
        offset, end = first_execution_retirement(data)
        journal.write_bytes(data[:offset])
        compatible = invoke(a.legacy_binary.resolve(), 'info', legacy_case)
        assert compatible['history']['retired_orders'] == 2
        assert compatible['cash_micros'] == 9_916_032 and compatible['cash_fees_micros'] == 2048
        assert journal.read_bytes() == data[:offset]
        journal.write_bytes(data[:end])
        invoke(a.legacy_binary.resolve(), 'info', legacy_case, refuse='ReconcileRecord')
        assert journal.read_bytes() == data[:end]
        assert invoke(a.binary.resolve(), 'auto-resimulate', account) == final
        assert before == [f.read_bytes() for f in sorted(account.glob('*.pmj'))]
        if a.retain_account:
            shutil.copytree(account, a.retain_account)
        report = dict(engine_sha256=digest(a.binary), seed_test_sha256=digest(a.seed_test),
            legacy_engine_sha256=digest(a.legacy_binary), control_sha256=digest(ctl),
            seeded_verified_receipts=4000, service_verified_receipts=128, lifetime_receipts=4128,
            observed_maximum_resident=maximum_resident, retired_executions=2112, resident_executions=2016,
            ready_seconds=readiness, counts=counts, cash_micros=9_830_752, cash_fees_micros=4128,
            inventories=[206_400, 206_400], pending_crash_restart=True, paused_without_resend=True,
            strategy_sources_available=False,
            old_receipt_exactly_once=True, changed_anchor_refused_before_commit=True,
            offline_resimulation=True, old_history_reader_refused=True,
            old_history_reader_accepted_previous_prefix=True,
            new_event_offset=offset, new_event_end=end,
            journals=[dict(file=f.name, bytes=f.stat().st_size, sha256=digest(f))
                      for f in sorted(account.glob('*.pmj'))],
            production_placement_qualified=final['live_placement_qualified'])
        assert not report['production_placement_qualified']
        a.output.write_text(json.dumps(report, indent=2) + '\n')
        print(json.dumps(report), flush=True)
    finally:
        for proc in processes:
            if proc.poll() is None:
                proc.kill()
                proc.wait(5)
        for log in service_logs:
            log.close()
        if a.retain_account and account.exists() and not a.retain_account.exists():
            shutil.copytree(account, a.retain_account)
        for server, thread in servers:
            server.shutdown()
            server.server_close()
            thread.join(timeout=2)
