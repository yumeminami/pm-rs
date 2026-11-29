#!/usr/bin/env python3
"""Capture one independent loopback tape, then replay it with supplied engines."""
import argparse
from datetime import datetime, timezone
import json
from pathlib import Path
import subprocess
import threading
import time
import strategy_stream_peer as protocol
from capture_projection import sha256
from replay_capture import run


class Peer(protocol.Peer):
    def do_GET(self):
        if not self.path.startswith('/markets/slug/'):
            return super().do_GET()
        slug = self.path.removeprefix('/markets/slug/')
        start = int(slug.rsplit('-',1)[1])
        tokens = [str(start*2),str(start*2+1)]
        condition = '0x'+f'{start:064x}'
        for token in tokens:
            if token not in protocol.tokens: protocol.tokens.append(token)
            protocol.ticks[token] = '0.01'; protocol.conditions[token] = condition
        body = json.dumps(dict(id=str(start),slug=slug,conditionId=condition,version='v1',
            outcomes=['Up','Down'],outcomePrices=['0.5','0.5'],clobTokenIds=tokens,negRisk=False,
            orderPriceMinTickSize='0.01',orderMinSize='1',
            endDate=datetime.fromtimestamp(start+300,timezone.utc).isoformat().replace('+00:00','Z'),
            active=True,acceptingOrders=True,enableOrderBook=True,closed=False)).encode()
        self.send_response(200); self.send_header('Content-Length',str(len(body))); self.end_headers()
        self.wfile.write(body)


def hashes(directory):
    return {str(p.relative_to(directory)):sha256(p) for p in directory.rglob('*') if p.is_file()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--recorder',type=Path,required=True)
    parser.add_argument('--engine',type=Path,action='append',required=True)
    parser.add_argument('--output',type=Path,required=True)
    args = parser.parse_args(); root = args.output.resolve(); root.mkdir(parents=True,exist_ok=False)
    # Fixed quote offsets are 30..270 s. Bound this real-clock fixture's start
    # window; no test silently changes timestamps or pricing windows to pass.
    deadline = time.monotonic()+90
    while not 35 <= time.time()%300 <= 250:
        assert time.monotonic() < deadline, 'quote-window fixture timeout'
        time.sleep(.1)
    protocol.start_s = int(time.time())//300*300
    protocol.condition = '0x'+f'{protocol.start_s:064x}'
    server = protocol.Server(('127.0.0.1',0),Peer)
    thread = threading.Thread(target=server.serve_forever,daemon=True); thread.start()
    ws = f'ws://127.0.0.1:{server.server_port}'
    config = dict(version=1,mode='chainlink',symbols=['btcusd'],
        gamma_origin=f'http://127.0.0.1:{server.server_port}',market_endpoint=ws+'/ws/market',
        reference_endpoint=ws+'/ws',duration_seconds=8,max_bytes=16*1024**2)
    (root/'capture-config.json').write_text(json.dumps(config))
    credentials = root/'synthetic-credentials.json'; credentials.write_text(json.dumps(protocol.secrets)); credentials.chmod(0o600)
    process = subprocess.Popen([str(args.recorder.resolve()),'record',str(root/'capture'),
        str(root/'capture-config.json'),str(credentials)],stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
    try:
        end = time.monotonic()+5
        while not (sum(bool(p.token) and not p.closed.is_set() for p in protocol.peers)>=2
                and any(p.path=='/ws' and len(p.seq)==2 for p in protocol.peers)):
            assert time.monotonic()<end and not protocol.errors,protocol.errors
            time.sleep(.02)
        time.sleep(1)
        current = next(p for p in protocol.peers if p.token and not p.closed.is_set())
        current.commands.put('trade')
        time.sleep(.5)
        current.emit(b'{"capture_deliberately_invalid":true}')
        current.commands.put('close')
        time.sleep(.5)
        reference = next(p for p in protocol.peers if p.path=='/ws' and not p.closed.is_set())
        reference.commands.put('gap')
        stdout,stderr = process.communicate(timeout=25)
        assert process.returncode == 0,(stdout,stderr)
        capture_report = json.loads(stdout)
        (root/'capture-report.json').write_text(json.dumps(capture_report,indent=2)+'\n')
    finally:
        if process.poll() is None:
            process.kill(); process.communicate(timeout=5)
        credentials.unlink()
        protocol.stop.set(); server.shutdown(); server.server_close(); thread.join(timeout=3)
    assert not protocol.errors,protocol.errors
    assert sum(b['gaps'] for b in capture_report['books'].values())>=1
    assert sum(b['invalid_frames'] for b in capture_report['books'].values())>=1
    assert capture_report['reference_generations']>=2
    params = json.loads(Path('examples/paired-parameters.json').read_text())
    params['reference'] = 'capture-loopback-frozen-validation-v1'
    for profile in params['profiles']: profile['shrink_ppt'] = 750_000_000_000
    parameter_file = root/'parameters.json';parameter_file.write_text(json.dumps(params))
    before = hashes(root/'capture'); results=[]
    for index,engine in enumerate(args.engine):
        output = root/f'replay-{index}'
        result,code = run(root/'capture',output,args.recorder,engine,parameter_file,200_000_000,True)
        assert code == 0 and result['comparison_matches'],result
        assert result['counts']['model_ready']>0 and result['counts']['policy_with_fair_value']>0,result
        account = json.loads((output/'account.json').read_text())
        assert account['paused'] and account['orders'], account
        binary = str(engine.resolve()); journal = output/'journal'
        retry = subprocess.run([binary,'paired-apply-lines',str(journal),str(output/'events.jsonl')],capture_output=True,text=True,timeout=180)
        assert retry.returncode==0 and json.loads(retry.stdout)['state_sha256']==result['state_sha256'],retry.stderr
        journal_before = hashes(journal)
        bad = output/'malformed.jsonl'; bad.write_bytes((output/'events.jsonl').read_bytes()+b'{bad}\n')
        rejected = subprocess.run([binary,'paired-apply-lines',str(journal),str(bad)],capture_output=True,text=True,timeout=180)
        assert rejected.returncode!=0 and hashes(journal)==journal_before
        results.append(dict(**result,engine_sha256=sha256(engine),exact_retry=True,malformed_preflight_unchanged=True))
    assert len({r['state_sha256'] for r in results})==1,results
    assert hashes(root/'capture')==before
    for path in root.rglob('*'):
        if path.is_file():
            data=path.read_bytes()
            assert all(v.encode() not in data for v in protocol.secrets.values()),path
    summary=dict(capture=capture_report,results=results,capture_unchanged=True,secret_canaries_absent=True,
        real_reference_access=False,fvm_qualified=False,fill_calibrated=False)
    (root/'summary.json').write_text(json.dumps(summary,indent=2)+'\n')
    print(json.dumps(dict(output=str(root),results=results)))


if __name__=='__main__':
    main()
