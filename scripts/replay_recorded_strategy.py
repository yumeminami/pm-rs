#!/usr/bin/env python3
"""Qualify a bounded legacy export; explicitly opt in to diagnostic paper replay.

No network, credentials, wallet labels, settlement labels or parameter fitting.
Default: write a quality report and reject this incomplete historical format.
--legacy-diagnostic runs the actual paired owner despite its documented data
limitations. Such a replay cannot qualify trading performance or fill models.
"""
import argparse
from collections import Counter, defaultdict
from decimal import Decimal, ROUND_CEILING, ROUND_HALF_EVEN
import hashlib
import json
from pathlib import Path
import subprocess

from compare_paired_audit import compare


def scaled(value, scale, *, rounding=None):
    number = Decimal(str(value))*scale
    assert number.is_finite() and number >= 0, "invalid unsigned decimal"
    integer = number.to_integral_value(rounding=rounding or ROUND_HALF_EVEN)
    assert rounding is not None or integer == number, "off-grid exact decimal"
    assert integer <= 2**63-1, "decimal range"
    return int(integer)


def prepare(path):
    with path.open('rb') as stream:
        raw = stream.read(16_777_217)
    assert len(raw) <= 16_777_216, "source export bound"
    rows = [json.loads(line) for line in raw.splitlines()]
    assert 1 < len(rows) <= 10_000, "source record bound"
    manifest = rows[0]
    assert manifest['kind'] == 'export_manifest' and manifest['version'] == 1
    start, end, warm = (manifest[k] for k in ('selected_start_ms','selected_end_ms','warmup_start_ms'))
    assert all(type(v) is int for v in (start,end,warm)) and start % 300_000 == 0
    assert end == start+300_000 and start-120_000 <= warm < start
    markets, books, references = {}, [], []
    for row in rows[1:]:
        kind = row['kind']
        if kind == 'market':
            m = row['data'];symbol = m['slug'].split('-')[0]
            assert symbol in ('btc','eth') and m['slug'] == f'{symbol}-updown-5m-{start//1000}'
            assert row['slug'] == m['slug'] and scaled(row['received_at'],1000,rounding=ROUND_CEILING) <= start
            assert symbol not in markets, "ambiguous metadata"
            tokens = json.loads(m['clobTokenIds']) if isinstance(m['clobTokenIds'],str) else m['clobTokenIds']
            outcomes = json.loads(m['outcomes']) if isinstance(m['outcomes'],str) else m['outcomes']
            assert len(tokens) == 2 and outcomes == ['Up','Down'] and tokens[0] != tokens[1]
            markets[symbol] = (m,tokens)
        elif kind == 'book':
            books.append(row)
        elif kind == 'recorded_reference':
            references.append(row['row'])
        else:
            raise AssertionError('unexpected source record; export only metadata/books/references')
    assert set(markets) == {'btc','eth'} and books and references
    counts, ref_ages, ref_arrivals, grouped, source_mismatches = Counter(), defaultdict(list), defaultdict(set), defaultdict(list), 0
    identities = set()
    for row in references:
        assert row['symbol'] in ('btc/usd','eth/usd') and row['series'] in ('spot','twap60')
        stamp, arrival = row['ts_ms'], row['received_ms']
        assert type(stamp) is int and type(arrival) is int and warm <= stamp <= arrival < end
        identity = (row['symbol'],row['series'],stamp)
        assert identity not in identities, "duplicate reference identity"
        identities.add(identity)
        key = row['symbol']+':'+row['series']
        expected = 'crypto_prices_twap_sixty' if row['series'] == 'twap60' else 'crypto_prices_chainlink'
        source_mismatches += row['source'] != expected
        counts[key+':'+row['source']] += 1
        ref_ages[key].append(arrival-stamp);ref_arrivals[key].add(arrival)
        exact = row['full_accuracy_value']
        if exact is not None:
            # This exporter reads legacy E18 TWAP values, never PolyBolt decimal strings.
            assert row['series'] == 'twap60' and str(exact).isdigit(), "legacy exact-price encoding"
            price = scaled(Decimal(exact)/10**18,10**6,rounding=ROUND_HALF_EVEN)
        else:
            price = scaled(row['value'],10**6,rounding=ROUND_HALF_EVEN)
        assert 1 <= price <= 10_000_000_000_000, "reference price bound"
        grouped[(arrival,row['symbol'][:3],row['series']=='twap60')].append([stamp,price])
    ref_metrics = {}
    for key, ages in ref_ages.items():
        ages.sort();arrivals = sorted(ref_arrivals[key])
        ref_metrics[key] = dict(rows=len(ages),arrival_instants=len(arrivals),
            age_min_ms=ages[0],age_median_ms=ages[len(ages)//2],age_max_ms=ages[-1],
            max_arrival_gap_ms=max((b-a for a,b in zip(arrivals,arrivals[1:])),default=0))
    normalized, book_arrivals, tick_changes = [], defaultdict(list), []
    config_markets = []
    for index, symbol in enumerate(('btc','eth'),1):
        m,tokens = markets[symbol]
        config_markets.append(dict(id=index,symbol=symbol,start_s=start//1000,quote_start_s=start//1000+30,
            quote_end_s=start//1000+270,up=tokens[0],down=tokens[1],
            tick_pips=scaled(m['orderPriceMinTickSize'],10_000),min_qty_micros=scaled(m['orderMinSize'],1_000_000)))
    for index,row in enumerate(books):
        symbol = row['asset'];assert symbol in markets
        m,tokens = markets[symbol];book = row['data']
        assert row['slug'] == m['slug'] and book['market'] == m['conditionId']
        assert book['asset_id'] in tokens
        arrival = scaled(row['received_at'],1000,rounding=ROUND_CEILING)
        stamp = int(book['timestamp'])
        assert warm <= arrival < end and 0 <= stamp <= arrival, "book causality"
        assert scaled(book['min_order_size'],1_000_000) == scaled(m['orderMinSize'],1_000_000)
        leg = ('up','down')[tokens.index(book['asset_id'])]
        book_arrivals[symbol+':'+leg].append(arrival)
        if scaled(book['tick_size'],10_000) != scaled(m['orderPriceMinTickSize'],10_000):
            # Normalized legacy Book inputs do not carry dynamic tick changes.
            # Invalidate both sides instead of trading with the original grid.
            tick_changes.append(dict(symbol=symbol,leg=leg,at_ms=arrival,tick_size=book['tick_size']))
            normalized.append((arrival,1,index,dict(kind='book_gap',market=1 if symbol=='btc' else 2)))
            continue
        data = dict(kind='book',market=1 if symbol=='btc' else 2,leg=leg,source_ms=stamp)
        for side in ('bids','asks'):
            assert len(book[side]) <= 1024
            data[side] = [[scaled(v['price'],10_000),scaled(v['size'],1_000_000)] for v in book[side]]
        normalized.append((arrival,1,index,data))
    for index,((arrival,symbol,twap),points) in enumerate(sorted(grouped.items())):
        normalized.append((arrival,0,index,dict(kind='reference',symbol=symbol,twap=twap,points=sorted(points))))
    # The input has no scheduler log. This is an explicit diagnostic clock, not
    # an assertion about Python's original refresh/decision cadence.
    normalized.extend((at,2,0,dict(kind='clock')) for at in range(warm,end+251,250))
    normalized.append((warm,-1,0,dict(kind='resume')))
    normalized.sort(key=lambda r:r[:3])
    # Sequence 1 is the paused effective-parameter configuration by the runner.
    events = [dict(sequence=i+2,at_ms=at,input=data) for i,(at,_,__,data) in enumerate(normalized)]
    assert len(events) <= 4096
    params = dict(shrink_ppt=750_000_000_000,delta_ppt=10_000_000_000,maker_edge_ppt=10_000_000_000,
        taker_edge_ppt=20_000_000_000,fee_rate_ppt=50_000_000_000,base_qty_micros=5_000_000,
        market_net_micros=20_000_000,market_cost_micros=100_000_000)
    document = dict(version=1,reference='legacy-recording-diagnostic-r4-constants',
        total_net_micros=40_000_000,total_cost_micros=200_000_000,
        profiles=[dict(symbol=s,**{**params,'fee_rate_ppt':rate}) for s,rate in (('btc',50_000_000_000),('eth',10_000_000_000))])
    config = dict(paired_version=1,policy='r4-local-fixed-v1',parameter_ref='legacy-recording-diagnostic-opening',
        cash_micros=200_000_000,optimistic=False,markets=config_markets,
        params=dict(**params,total_net_micros=document['total_net_micros'],total_cost_micros=document['total_cost_micros']))
    quality = dict(version=1,qualified_for_strategy_validation=False,source_sha256=hashlib.sha256(raw).hexdigest(),
        selection=manifest,reference_sources=dict(counts),reference_metrics=ref_metrics,
        reference_topic_mismatches=source_mismatches,
        book_metrics={k:dict(rows=len(v),max_arrival_gap_ms=max((b-a for a,b in zip(sorted(v),sorted(v)[1:])),default=0)) for k,v in book_arrivals.items()},
        empty_book_sides=sum(not r['data'][side] for r in books for side in ('bids','asks')),
        unsupported_tick_changes=tick_changes,
        blockers=['legacy provider identity is not authenticated or retained in raw frames',
            'SQLite first-timestamp deduplication lost raw sequence, repeats and exact cross-source arrival order',
            'HTTP books are sampled and truncated; no continuous depth or sell-aggressor trade tape',
            'original strategy evaluation clock and original account state are absent'],
        diagnostic_conventions=['receive time controls availability; never event-time backdating',
            'round HTTP receive seconds up to milliseconds; reference database has only millisecond resolution',
            'equal receive milliseconds: reference groups sorted by symbol/series, then books in export order, then clock',
            'reference groups sort by source timestamp; grouping/order is reconstructed, not proven delivery order',
            'dynamic tick changes in legacy HTTP rows fence both books; no price-grid substitution',
            '250ms diagnostic scheduler; fixed r4 WVM constants, synthetic 200 dollar opening account',
            'no target wallet labels, settlement, order-flow synthesis, gap interpolation or parameter search'],
        events=len(events),source_records=len(rows))
    return quality,config,document,events


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('source',type=Path);p.add_argument('--output',type=Path,required=True)
    p.add_argument('--binary',type=Path,default=Path('target/release/pm-engine'))
    p.add_argument('--legacy-diagnostic',action='store_true')
    a=p.parse_args();quality,config,document,events=prepare(a.source)
    a.output.mkdir(parents=True,exist_ok=False)
    def save(name,value):
        path=a.output/name;path.write_text(json.dumps(value,indent=2)+'\n');return path
    save('quality.json',quality)
    if not a.legacy_diagnostic:
        print(json.dumps(dict(status='rejected_for_strategy_validation',quality=str(a.output/'quality.json'))))
        return 2
    engine=a.binary.resolve();journal=a.output/'journal'
    def call(*args):
        r=subprocess.run([str(engine),*map(str,args)],capture_output=True,text=True,timeout=180)
        assert r.returncode==0,(args,r.returncode,r.stderr)
        return json.loads(r.stdout)
    call('paired-init',journal,save('config.json',config))
    current=call('paired-parameters',journal)
    call('paired-configure',journal,events[0]['at_ms']-1,current['sha256'],save('parameters.json',document))
    actual=call('paired-apply',journal,save('events.json',dict(version=1,events=events)))
    save('account.json',actual)
    replay=call('paired-resim',journal)
    assert replay['state_sha256']==actual['state_sha256'] and replay['resimulation_verified']
    footer=call('paired-audit',journal,a.output/'audit.jsonl')
    assert footer['state_sha256']==actual['state_sha256']
    report=compare(a.output/'audit.jsonl');save('comparison.json',report)
    result=dict(engine_sha256=hashlib.sha256(engine.read_bytes()).hexdigest(),
        source_sha256=quality['source_sha256'],state_sha256=actual['state_sha256'],
        events=actual['sequence'],executions=len(actual['executions']),counts=report['counts'],
        comparison_matches=report['passed'],conformance_status=report['conformance_status'],
        qualified_for_strategy_validation=False)
    save('result.json',result);print(json.dumps(result))
    return 0 if report['passed'] else 1


if __name__=='__main__':
    raise SystemExit(main())
