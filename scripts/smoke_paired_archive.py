#!/usr/bin/env python3
"""One paper account across settled markets, archived fills and process recovery.

Synthetic normalized inputs, no network or credentials. --stress crosses both
128 markets and 4096 fills. Every one-share maker fill costs 0.4 and pays 1;
money is independently calculated, not inferred from the engine's final state.
"""
import argparse
import copy
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import platform
import queue
import resource
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time


def write(file, value):
    file.write_text(json.dumps(value, sort_keys=True))
    return file


def invoke(engine, *words, ok=True):
    p = subprocess.run([str(engine), *map(str, words)], capture_output=True,
                       text=True, timeout=300)
    assert (p.returncode == 0) == ok, (words, p.returncode, p.stdout, p.stderr)
    return json.loads(p.stdout) if ok else p


def iso(seconds):
    return datetime.fromtimestamp(seconds, timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ')


def fixture(stress):
    markets, fills = (160, 32) if stress else (66, 2)
    cfg = json.loads(Path('fixtures/paired/config.json').read_text())
    cfg.update(markets=[], cash_micros=100_000_000, parameter_ref='archive-continuity-v1')
    cfg['params'].update(shrink_ppt=10**12, base_qty_micros=fills*1_000_000)
    policy = dict(version=1, symbols=['btc'], gamma_origin='https://gamma-api.polymarket.com',
                  data_origin='https://data-api.polymarket.com', book_provider=[7]*32,
                  quote_delay_s=0, quote_cutoff_s=0, settlement_delay_ms=1000)
    rows, boundaries = [], []

    def add(at, kind, **fields):
        rows.append(dict(sequence=len(rows)+1, at_ms=at, input=dict(kind=kind, **fields)))

    def reply(at, request, body):
        add(at, 'cycle_reply', reply=dict(request=request, status=200,
            body=json.dumps(body, sort_keys=True), fault=None), received_ms=at, age_ms=0)

    add(1_200_000, 'cycle_start', policy=policy)
    for market in range(1, markets+1):
        boundaries.append(len(rows))
        start = 1200+(market-1)*300
        at = max(start*1000, rows[-1]['at_ms'])
        condition = market.to_bytes(32, 'big')
        slug = f'btc-updown-5m-{start}'
        data = dict(id=str(market), slug=slug, conditionId='0x'+condition.hex(),
                    version='v1', outcomes=['Up', 'Down'], outcomePrices=['0.5', '0.5'],
                    clobTokenIds=[str(market*2-1), str(market*2)], negRisk=False,
                    orderPriceMinTickSize='0.01', orderMinSize='1', endDate=iso(start+300),
                    active=True, acceptingOrders=True, enableOrderBook=True, closed=False)
        reply(at, dict(kind='discover', slug=slug), data)
        add(at, 'reference', symbol='btc', twap=False,
            points=[[t*1000, 100_000_000_000+(8_000_000 if t % 2 else 0)]
                    for t in range(start-60, at//1000+1)])
        add(at, 'reference', symbol='btc', twap=True, points=[[start*1000, 100_000_000_000]])
        for leg in ('up', 'down'):
            add(at, 'book', market=market, leg=leg, source_ms=at,
                bids=[[4000, 100_000_000]], asks=[[6000, 100_000_000]])
        add(at, 'resume')
        add(at+250, 'clock')
        for index in range(fills):
            add(at+251+index, 'trade', market=market, leg='up', source_ms=at+251+index,
                sell_aggressor=True, price_pips=4000, qty_micros=1_000_000)
        add(at+251+fills, 'pause')
        end = (start+300)*1000+1000
        reply(end, dict(kind='resolve', condition=list(condition)), dict(data=[dict(
            condition_id='0x'+condition.hex(), status='resolved', payouts=[1_000_000, 0],
            resolved_at=iso(start+300), resolved_block=market, log_index='0',
            transaction_hash='0x'+'07'*32, market_type='BINARY', resolution_source='reported')]))
    return cfg, rows, boundaries, markets, fills


def batches(engine, home, rows, root):
    for offset in range(0, len(rows), 4096):
        view = invoke(engine, 'paired-apply', home,
                      write(root/'batch.json', dict(version=1, events=rows[offset:offset+4096])))
    return view


def log_hash(home):
    return {p.name: hashlib.sha256(p.read_bytes()).hexdigest()
            for p in sorted(home.glob('*.pmj'))}


def summary(view):
    return {key: view[key] for key in ('state_sha256', 'sequence', 'market_archive',
            'execution_retention', 'realized_pnl_micros', 'order_retention', 'journal')}


def check_final(view, markets, fills):
    archive, retained = view['market_archive'], view['execution_retention']
    assert archive['markets'] == markets-63, archive
    assert archive['executions'] == (markets-63)*fills, archive
    assert archive['realized_micros'] == (markets-63)*fills*600_000, archive
    assert retained == dict(allocated=markets*fills, archived=(markets-63)*fills,
                            resident=63*fills, resident_limit=4096), retained
    assert len(view['lifecycle']['markets']) == 63
    assert len(view['executions']) == 63*fills
    assert [r['id'] for r in view['executions']] == list(range((markets-63)*fills+1, markets*fills+1))
    assert all(r['status'] == 'final' for r in view['executions'])
    assert not view['lifecycle']['halted'] and view['paused']
    assert view['realized_pnl_micros'] == markets*fills*600_000
    b = view['balances']
    assert (b['exposure_cash'], b['settled_cash'], b['available_cash']) == (100_000_000+markets*fills*600_000,)*3, b
    assert b['reserved_cash'] == b['cash_fees'] == 0
    assert all(i['exposure'] == i['settled'] == i['available'] == 0 for i in b['inventories'])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, default=Path('target/release/pm-engine'))
    parser.add_argument('--legacy-binary', type=Path)
    parser.add_argument('--stress', action='store_true')
    parser.add_argument('--crash', action='store_true')
    parser.add_argument('--output', type=Path)
    args = parser.parse_args()
    assert not args.legacy_binary or args.stress, 'legacy capacity proof requires --stress'
    started = time.monotonic()
    engine = args.binary.resolve()
    cfg, rows, boundaries, markets, fills = fixture(args.stress)
    root = Path(tempfile.mkdtemp(prefix='pm-paired-archive-'))
    try:
        config = write(root/'config.json', cfg)
        home = root/'journal'
        invoke(engine, 'paired-init', home, config)
        apply_start = time.monotonic()
        view = batches(engine, home, rows, root)
        apply_seconds = time.monotonic()-apply_start
        check_final(view, markets, fills)
        hashed = log_hash(home)
        assert invoke(engine, 'paired-info', home) == view
        assert invoke(engine, 'paired-resim', home)['state_sha256'] == view['state_sha256']
        assert batches(engine, home, rows, root) == view
        assert log_hash(home) == hashed
        capsule = invoke(engine, 'paired-archive', home, 1)
        assert capsule['market']['id'] == 1 and len(capsule['executions']) == fills
        assert capsule['tracked']['payout']['realized_micros'] == fills*600_000
        old_fill = invoke(engine, 'paired-execution', home, 1)
        assert old_fill == dict(archived=True, archive_ordinal=1, execution=capsule['executions'][0])
        assert invoke(engine, 'paired-execution', home, markets*fills) == dict(
            archived=False, execution=view['executions'][-1])
        bad = dict(sequence=len(rows)+1, at_ms=rows[-1]['at_ms'],
                   input=dict(kind='finality', execution=1, reversed=True))
        invoke(engine, 'paired-apply', home, write(root/'bad.json', dict(version=1, events=[bad])), ok=False)
        assert log_hash(home) == hashed
        report = dict(scope='paired-settled-market-archive', network=False,
                      engine_sha256=hashlib.sha256(engine.read_bytes()).hexdigest(),
                      fixture_sha256=hashlib.sha256(json.dumps(dict(config=cfg, events=rows), sort_keys=True).encode()).hexdigest(),
                      lifetime_markets=markets, lifetime_executions=markets*fills,
                      final=summary(view), cash_micros=view['balances']['settled_cash'],
                      retry_identical=True, recorded_replay=True, policy_resimulation=True,
                      archived_inspection=True, conflicting_finality_refused=True, journal_sha256=hashed)
        if args.legacy_binary:
            old = args.legacy_binary.resolve()
            legacy = root/'legacy'
            invoke(old, 'paired-init', legacy, config)
            boundary = boundaries[128]
            prefix = batches(old, legacy, rows[:boundary], root)
            assert len(prefix['lifecycle']['markets']) == 128 and len(prefix['executions']) == 4096
            assert invoke(engine, 'paired-resim', legacy)['state_sha256'] == prefix['state_sha256']
            # Reclaim at a clock boundary before admitting market 129; no new
            # account. The old full registry cannot admit a new market first.
            continued_rows = copy.deepcopy(rows[boundary:])
            continued_rows.insert(0, dict(sequence=0, at_ms=prefix['clock_ms'], input=dict(kind='clock')))
            for index, row in enumerate(continued_rows, boundary+1):
                row['sequence'] = index
            continued = batches(engine, legacy, continued_rows, root)
            check_final(continued, markets, fills)
            assert continued['balances'] == view['balances']
            assert invoke(engine, 'paired-resim', legacy)['state_sha256'] == continued['state_sha256']
            invoke(old, 'paired-info', legacy, ok=False)
            report['migration'] = dict(legacy_engine_sha256=hashlib.sha256(old.read_bytes()).hexdigest(),
                legacy_markets=128, legacy_executions=4096, legacy_state_sha256=prefix['state_sha256'],
                continued=summary(continued), old_reader_refused=True)
        if args.crash:
            crash = root/'crash'
            invoke(engine, 'paired-init', crash, config)
            index = boundaries[63]
            batches(engine, crash, rows[:index], root)
            event = write(root/'archive-event.json', dict(version=1, events=[rows[index]]))
            point = 'after-paired-market-archive-commit'
            p = subprocess.Popen([str(engine), 'paired-apply', str(crash), str(event)],
                                 stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                                 env=dict(os.environ, PM_ENGINE_PAUSE_AT=point))
            lines = queue.Queue()
            threading.Thread(target=lambda: lines.put(p.stdout.readline()), daemon=True).start()
            try:
                assert lines.get(timeout=60).strip() == 'CHECKPOINT '+point
                p.kill()
                p.communicate(timeout=5)
                assert p.returncode == -signal.SIGKILL
            finally:
                if p.poll() is None:
                    p.kill()
                    p.communicate(timeout=5)
            recovered = invoke(engine, 'paired-info', crash)
            assert recovered['sequence'] == rows[index]['sequence']
            assert recovered['market_archive']['markets'] == 1
            assert recovered['balances']['settled_cash'] == 100_000_000+63*fills*600_000
            assert batches(engine, crash, rows, root) == view
            assert log_hash(crash) == hashed
            assert invoke(engine, 'paired-resim', crash)['state_sha256'] == view['state_sha256']
            report['crash'] = dict(point=point, signal='SIGKILL', recovered=summary(recovered),
                                   continuation_identical=True, journal_identical=True)
        rss = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss
        report['measurements'] = dict(elapsed_s=round(time.monotonic()-started, 3),
            apply_s=round(apply_seconds, 3), platform=platform.platform(),
            machine=platform.machine(), child_peak_rss_bytes=rss if sys.platform == 'darwin' else rss*1024,
            scope='maximum individual child RSS across this scenario; cached local filesystem; synthetic event time')
        if args.output:
            write(args.output, report)
        print(json.dumps(report, sort_keys=True))
    except BaseException:
        print(f'Archive failure evidence retained at {root}', file=sys.stderr)
        raise
    else:
        shutil.rmtree(root)


if __name__ == '__main__':
    main()
