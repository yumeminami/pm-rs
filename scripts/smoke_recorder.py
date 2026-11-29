#!/usr/bin/env python3
"""Independent loopback HTTP/WS capture, failure and read-only process checks."""
import argparse
import hashlib
import json
import shutil
import subprocess
import tempfile
import threading
import time
from datetime import datetime, timezone
from pathlib import Path
import strategy_stream_peer as protocol

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--binary', type=Path, default=Path('target/debug/pm-recorder'))
parser.add_argument('--output', type=Path)
args = parser.parse_args()
binary = args.binary.resolve()
flood = False

def iso(at):
    return datetime.fromtimestamp(at, timezone.utc).isoformat().replace('+00:00', 'Z')

class Peer(protocol.Peer):
    def do_GET(self):
        if not self.path.startswith('/markets/slug/'):
            return super().do_GET()
        slug = self.path.removeprefix('/markets/slug/')
        start = int(slug.rsplit('-', 1)[1])
        tokens = [str(start * 2), str(start * 2 + 1)]
        condition = '0x' + f'{start:064x}'
        for token in tokens:
            if token not in protocol.tokens:
                protocol.tokens.append(token)
            protocol.ticks[token] = '0.01'
            protocol.conditions[token] = condition
        body = json.dumps(dict(id=str(start), slug=slug, conditionId=condition, version='v1',
            outcomes=['Up', 'Down'], outcomePrices=['0.5', '0.5'], clobTokenIds=tokens, negRisk=False,
            orderPriceMinTickSize='0.01', orderMinSize='1', endDate=iso(start+300), active=True,
            acceptingOrders=True, enableOrderBook=True, closed=False)).encode()
        self.send_response(200)
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def text(self, payload):
        before = self.token
        super().text(payload)
        if flood and before is None and self.token:
            for _ in range(320):
                # Public invalid data is retained; it cannot be called a valid book.
                self.emit(b'{"public_padding":"' + b'x' * 96_000 + b'"}')
        elif before is None and self.token:
            for index in range(200):
                self.emit(dict(event_type='last_trade_price', market=protocol.conditions[self.token],
                    asset_id=self.token, timestamp=str(protocol.stamp()), price='0.4', size='1',
                    side='SELL', capture_burst=index))

def run(*commands, ok=True):
    result = subprocess.run([str(binary), *map(str, commands)], capture_output=True, text=True, timeout=40)
    assert (result.returncode == 0) == ok, (commands, result.returncode, result.stdout[-2000:], result.stderr)
    return result

def hashes(directory):
    return {str(p.relative_to(directory)): hashlib.sha256(p.read_bytes()).hexdigest()
            for p in directory.rglob('*') if p.is_file()}

def wait(test, seconds=8):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if test():
            return
        assert not protocol.errors, protocol.errors
        time.sleep(.02)
    raise AssertionError('peer condition timed out')

server = protocol.Server(('127.0.0.1', 0), Peer)
thread = threading.Thread(target=server.serve_forever, daemon=True)
thread.start()
origin = f'http://127.0.0.1:{server.server_port}'
ws = f'ws://127.0.0.1:{server.server_port}'
protocol.start_s = int(time.time()) // 300 * 300
processes = []
try:
    with tempfile.TemporaryDirectory(prefix='pm-recorder-smoke-') as temp:
        root = Path(temp)
        credentials = root / 'credentials.json'
        credentials.write_text(json.dumps(protocol.secrets))
        credentials.chmod(0o600)
        config = dict(version=1, mode='chainlink', symbols=['btcusd'], gamma_origin=origin,
            market_endpoint=ws+'/ws/market', reference_endpoint=ws+'/ws', duration_seconds=9,
            max_bytes=16*1024*1024)
        source = root / 'sources.json'
        source.write_text(json.dumps(config))
        run('check-config', source)
        directory = root / 'normal'
        process = subprocess.Popen([str(binary), 'record', str(directory), str(source), str(credentials)],
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        processes.append(process)
        wait(lambda: sum(bool(p.token) and not p.closed.is_set() for p in protocol.peers) >= 2
            and any(p.path == '/ws' and len(p.seq) == 2 for p in protocol.peers))
        old_peers = list(protocol.peers)
        for peer in old_peers:
            if peer.token and not peer.closed.is_set():
                peer.emit(b'{"public_bad_message":true}')
                peer.commands.put('close')
                break
        for peer in old_peers:
            if peer.path == '/ws' and not peer.closed.is_set():
                peer.commands.put('gap')
        # A verifier must not read an active writer's changing tail.
        run('verify', directory, ok=False)
        out, err = process.communicate(timeout=25)
        assert process.returncode == 0, (out, err)
        report = json.loads(out)
        assert report['complete'] and report['reference_generations'] >= 2, report
        assert sum(b['gaps'] for b in report['books'].values()) >= 1, report
        assert sum(b['invalid_frames'] for b in report['books'].values()) >= 1, report
        assert all(s['frames'] and s['points'] for s in report['reference_series'].values()), report
        assert not report['strategy_qualified'] and not report['fill_calibrated']
        before = hashes(directory)
        assert json.loads(run('verify', directory).stdout) == report
        exported = root / 'export.jsonl'
        assert json.loads(run('export', directory, exported).stdout) == report
        assert len(exported.read_text().splitlines()) == report['records']
        bursts = {}
        for line in exported.read_text().splitlines():
            record = json.loads(line)['record']
            if record['type'] == 'book' and record['event']['type'] == 'frame' and record['event']['generation'] == 1:
                message = json.loads(record['event']['text'])
                if isinstance(message, dict) and 'capture_burst' in message:
                    bursts.setdefault((record['slug'], record['outcome']), set()).add(message['capture_burst'])
        assert bursts and all(values == set(range(200)) for values in bursts.values()), bursts
        run('export', directory, exported, ok=False)
        run('export', directory, directory/'not-allowed.jsonl', ok=False)
        run('record', directory, source, credentials, ok=False)
        assert hashes(directory) == before
        captured = exported.read_bytes() + out.encode() + err.encode()
        for secret in protocol.secrets.values():
            assert secret.encode() not in captured
        assert str(credentials).encode() not in captured
        for mode in ['torn', 'crc', 'temporary', 'missing-lock', 'symlink']:
            damaged = root / mode
            shutil.copytree(directory, damaged)
            segment = next(damaged.glob('seg-*.pmj'))
            if mode == 'torn':
                with segment.open('ab') as f: f.write(b'PMJ')
            elif mode == 'crc':
                data = bytearray(segment.read_bytes()); data[-10] ^= 1; segment.write_bytes(data)
            elif mode == 'temporary':
                (damaged/'fact-chain.manifest.tmp').write_text('incomplete')
            elif mode == 'missing-lock':
                (damaged/'LOCK').unlink()
            else:
                segment.unlink(); segment.symlink_to(next(directory.glob('seg-*.pmj')))
            original = hashes(damaged)
            run('verify', damaged, ok=False)
            assert hashes(damaged) == original
        killed = root/'killed'
        process = subprocess.Popen([str(binary), 'record', str(killed), str(source), str(credentials)],
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        processes.append(process)
        wait(lambda: any(p.stat().st_size > 6000 for p in killed.glob('seg-*.pmj')))
        process.kill(); process.communicate(timeout=10)
        assert process.returncode < 0
        original = hashes(killed)
        killed_result = run('verify', killed, ok=False)
        assert hashes(killed) == original
        if killed_result.stdout:
            assert not json.loads(killed_result.stdout)['complete']
        flood = True
        config.update(mode='books_only', reference_endpoint=None, duration_seconds=18)
        source.write_text(json.dumps(config))
        bounded = root/'bounded'
        bounded_result = run('record', bounded, source)
        bounded_report = json.loads(bounded_result.stdout)
        assert bounded_report['complete'] and bounded_report['end_reason'] == 'byte_limit', bounded_report
        assert sum(p.stat().st_size for p in bounded.iterdir() if p.is_file()) <= config['max_bytes']
        # Credential admission fails before any reference transport is constructed.
        config.update(mode='chainlink', reference_endpoint=ws+'/ws')
        source.write_text(json.dumps(config)); credentials.chmod(0o644)
        run('record', root/'bad-permission', source, credentials, ok=False)
        assert not list((root/'bad-permission').glob('seg-*'))
        result = dict(passed=True, binary_sha256=hashlib.sha256(binary.read_bytes()).hexdigest(),
            normal=report, bounded=bounded_report, sigkill=True, readonly_damage_cases=5,
            secret_canaries_absent=True, burst_frames_per_first_connection=200, live_feeds_tested=False)
        if args.output:
            args.output.write_text(json.dumps(result, indent=2)+'\n')
        print(json.dumps(result))
finally:
    for process in processes:
        if process.poll() is None:
            process.kill(); process.communicate(timeout=10)
    protocol.stop.set(); server.shutdown(); server.server_close(); thread.join(timeout=5)
assert not protocol.errors, protocol.errors
