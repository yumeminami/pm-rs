#!/usr/bin/env python3
"""Captured public metadata/result, synthetic paper fills, explicit parser migration.

No network or credentials. --capture accepts the output of the Rust lifecycle_probe
and uses its actual receipt time. --legacy-binary creates and verifies the rejected
prefix with an older executable, then checks that it refuses the upgraded journal.
"""
import argparse
import copy
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--binary', type=Path, default=Path('target/debug/pm-engine'))
p.add_argument('--legacy-binary', type=Path)
p.add_argument('--capture', type=Path)
p.add_argument('--output', type=Path)
args = p.parse_args()
engine = args.binary.resolve()
legacy = args.legacy_binary.resolve() if args.legacy_binary else engine
repo = Path(__file__).resolve().parents[1]
metadata_body = (repo / 'fixtures/paired/public-discovery.json').read_text()
metadata = json.loads(metadata_body)
resolution_body = (repo / 'fixtures/paired/public-resolution.json').read_text()
resolution = json.loads(resolution_body)
condition = list(bytes.fromhex(metadata['conditionId'][2:]))
market_id = int(metadata['id'])
start = int(metadata['slug'].rsplit('-', 1)[1])
discovery_provenance = json.loads((repo / 'docs/evidence/paired-cycle/validation.json').read_text())['public_discovery']
assert hashlib.sha256(metadata_body.encode()).hexdigest() == discovery_provenance['sha256']
discovered_ms = int(datetime.fromisoformat(discovery_provenance['captured_at']).timestamp() * 1000)
assert start * 1000 <= discovered_ms < (start + 300) * 1000
resolved_ms = int(datetime.fromisoformat(resolution['data'][0]['resolved_at']).timestamp()) * 1000
received_ms = resolved_ms + 1000  # Recorded-input clock, unless using a public capture.
if args.capture:
    capture = json.loads(args.capture.read_text())
    assert capture['schema'] == 'public-lifecycle-probe-1'
    assert capture['reply']['status'] == capture['discovery']['status'] == 200
    assert capture['reply']['fault'] is None and capture['discovery']['fault'] is None
    assert capture['fault'] is None and capture['reply']['body'] == resolution_body
    actual = json.loads(capture['discovery']['body'])
    for key in ('id', 'slug', 'conditionId', 'endDate', 'outcomes', 'clobTokenIds', 'version', 'negRisk'):
        assert actual[key] == metadata[key], key
    received_ms = capture['received_ms']
assert received_ms >= resolved_ms >= (start + 300) * 1000
assert 'market_type' not in resolution['data'][0]


def invoke(binary, command, *rest, ok=True):
    r = subprocess.run([str(binary), command, *map(str, rest)], capture_output=True, text=True, timeout=30)
    assert (r.returncode == 0) == ok, (command, r.returncode, r.stdout[-2000:], r.stderr[-2000:])
    return json.loads(r.stdout) if ok else r.stderr


def write(file, value):
    file.write_text(json.dumps(value))
    return file


report = dict(
    profile='captured-public-resolution-paper-migration',
    engine_sha256=hashlib.sha256(engine.read_bytes()).hexdigest(),
    legacy_sha256=hashlib.sha256(legacy.read_bytes()).hexdigest() if args.legacy_binary else None,
    public_discovery_sha256=hashlib.sha256(metadata_body.encode()).hexdigest(),
    public_resolution_sha256=hashlib.sha256(resolution_body.encode()).hexdigest(),
    public_capture_receipt=args.capture is not None, received_ms=received_ms,
    discovery_received_ms=discovered_ms,
    synthetic_inputs=['reference', 'book', 'trade'], live_orders=False, cases=[],
)
with tempfile.TemporaryDirectory(prefix='pm-public-resolution-') as temp:
    for leg, expected_cash, expected_profit in [('down', 16_000_000, 6_000_000), ('up', 6_000_000, -4_000_000)]:
        home = Path(temp) / leg
        home.mkdir()
        journal = home / 'journal'
        config = json.loads((repo / 'fixtures/paired/config.json').read_text())
        config['markets'] = []
        config['params']['shrink_ppt'] = 10**12
        invoke(legacy, 'paired-init', journal, write(home/'config.json', config))
        policy = dict(version=1, symbols=['btc'], gamma_origin='https://gamma-api.polymarket.com',
                      data_origin='https://data-api.polymarket.com', book_provider=[7]*32,
                      quote_delay_s=0, quote_cutoff_s=0, settlement_delay_ms=1000)
        events = []

        def event(at, kind, **kw):
            value = dict(sequence=len(events)+1, at_ms=at, input=dict(kind=kind, **kw))
            events.append(value)
            return value

        def response(body=resolution_body):
            return dict(kind='cycle_reply', received_ms=received_ms, age_ms=0,
                        reply=dict(request=dict(kind='resolve', condition=condition), status=200, fault=None, body=body))

        at = discovered_ms
        event(at, 'cycle_start', policy=copy.deepcopy(policy))
        event(at, 'cycle_reply', received_ms=at, age_ms=0,
              reply=dict(request=dict(kind='discover', slug=metadata['slug']), status=200, fault=None, body=metadata_body))
        event(at, 'reference', symbol='btc', twap=False,
              points=[[t*1000, 100_000_000_000+(8_000_000 if t % 2 else 0)] for t in range(start-60, at//1000+1)])
        event(at, 'reference', symbol='btc', twap=True,
              points=[[start*1000, 100_000_000_000], [at, 100_000_000_000]])
        for side in ('up', 'down'):
            event(at, 'book', market=market_id, leg=side, source_ms=at, bids=[[4000,20_000_000]], asks=[[6000,20_000_000]])
        event(at, 'resume')
        event(at+250, 'clock')
        event(at+251, 'trade', market=market_id, leg=leg, source_ms=at+251,
              sell_aggressor=True, price_pips=4000, qty_micros=10_000_000)
        event(at+252, 'pause')
        event(received_ms, **response())
        prefix = invoke(legacy, 'paired-apply', journal, write(home/'prefix.json', dict(version=1, events=events)))
        assert prefix['balances']['exposure_cash'] == 6_000_000
        assert prefix['lifecycle']['markets'][str(market_id)]['resolution'] is None
        assert prefix['lifecycle']['last']['fault'] == 'observation_rejected'
        assert invoke(engine, 'paired-info', journal) == prefix
        resim = invoke(engine, 'paired-resim', journal)
        resim['resimulation_verified'] = False
        assert resim == prefix

        def apply(*values):
            batch = [event(received_ms, **value) for value in values]
            return invoke(engine, 'paired-apply', journal, write(home/'next.json', dict(version=1, events=batch)))

        policy['version'] = 2
        upgrade = apply(dict(kind='cycle_start', policy=policy))
        assert upgrade['balances'] == prefix['balances']
        assert upgrade['lifecycle']['last'] == prefix['lifecycle']['last']
        assert upgrade['lifecycle']['markets'] == prefix['lifecycle']['markets']
        if args.legacy_binary:
            assert 'paired cycle policy' in invoke(legacy, 'paired-info', journal, ok=False)
        for field, value in [
            ('market_type', 'ATOMIC_NEGRISK'), ('resolution_source', 'derived'),
            ('condition_id', '0x'+'03'*32), ('payouts', [1000000, 1000000]),
            ('resolved_at', datetime.fromtimestamp(start, timezone.utc).isoformat()),
            ('resolved_at', datetime.fromtimestamp(received_ms//1000+1, timezone.utc).isoformat()),
        ]:
            bad = copy.deepcopy(resolution)
            bad['data'][0][field] = value
            rejected = apply(response(json.dumps(bad)))
            assert rejected['balances'] == prefix['balances'], field
            assert rejected['lifecycle']['markets'][str(market_id)]['resolution'] is None, field
            assert rejected['lifecycle']['last']['fault'] == 'observation_rejected', field
        settled = apply(response())
        assert settled['balances']['settled_cash'] == expected_cash, settled['balances']
        assert settled['realized_pnl_micros'] == expected_profit
        assert len(settled['executions']) == 1 and settled['executions'][0]['status'] == 'final'
        retried = apply(response())
        assert retried['balances'] == settled['balances']
        assert retried['realized_pnl_micros'] == expected_profit
        assert invoke(engine, 'paired-info', journal) == retried
        resim = invoke(engine, 'paired-resim', journal)
        resim['resimulation_verified'] = False
        assert resim == retried
        report['cases'].append(dict(leg=leg, settled_cash_micros=expected_cash, realized_micros=expected_profit,
                                   old_rejection_preserved=True, upgrade_did_not_settle=True,
                                   malformed_results_rejected=6, payout_once=True, replay_resim_identical=True,
                                   legacy_refused_upgrade=bool(args.legacy_binary), state_sha256=retried['state_sha256']))
if args.output:
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, indent=2)+'\n')
print(json.dumps(report, sort_keys=True))
