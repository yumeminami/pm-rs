"""Causal projection of verified recorder JSONL onto existing paired stream inputs.

No book/reference parser, numerical model, fill model or trading authority lives
here. The caller must first export a complete archive using pm-recorder.
"""
from collections import Counter
import hashlib
import json

FILE_LIMIT = 8 * 1024**3
EVENT_LIMIT = 1_000_000
OUTPUT_LIMIT = 256 * 1024**2


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def sha256(path):
    digest = hashlib.sha256()
    with path.open('rb') as stream:
        for block in iter(lambda: stream.read(1024**2), b''):
            digest.update(block)
    return digest.hexdigest()


def ms(ns):
    require(type(ns) is int and ns >= 0, 'unsigned integral nanoseconds')
    return (ns + 999_999) // 1_000_000


def rows(path):
    require(path.stat().st_size <= FILE_LIMIT, 'capture export byte bound')
    previous_wall = previous_mono = total = 0
    with path.open('rb') as stream:
        for index, raw in enumerate(iter(lambda: stream.readline(1_048_577), b''), 1):
            total += len(raw)
            require(index <= EVENT_LIMIT and total <= FILE_LIMIT, 'capture export bound')
            require(len(raw) <= 1_048_576 and raw.endswith(b'\n'), 'capture line framing')
            entry = json.loads(raw)
            require(entry['ordinal'] == index, 'capture ordinal')
            wall, mono = entry['observed_ns'], entry['observed_mono_ns']
            ms(wall); ms(mono)
            require(wall >= previous_wall and mono >= previous_mono, 'capture clock regression')
            if index > 1:
                require(abs((wall-previous_wall)-(mono-previous_mono)) <= 50_000_000,
                        'capture wall/monotonic discontinuity')
            previous_wall, previous_mono = wall, mono
            yield entry


def admission(report):
    reasons = []
    symbols = {key.split('-updown-5m-',1)[0]+'usd' for key in report['books']}
    channels = {symbol+'/'+channel for symbol in symbols for channel in ('price.crypto','price.crypto.twap')}
    for okay, reason in [
        (report['complete'], 'capture incomplete'),
        (report['mode'] == 'chainlink', 'missing authenticated Chainlink reference input'),
        (report['discarded_deliveries'] == 0, 'capture discarded queued deliveries'),
        (report['utc_regressions'] == 0, 'capture UTC regression'),
        (report['reference_terminal_observations'] == 0, 'terminal reference observation'),
        (bool(report['reference_series']), 'no reference series'),
        (channels <= set(report['reference_series']), 'missing reference channels for observed markets'),
        (0 < report['markets'] <= 8, 'unsupported market count'),
        (report['elapsed_mono_ns'] <= 600_000_000_000, 'capture exceeds 600-second replay scope'),
    ]:
        if not okay:
            reasons.append(reason)
    return reasons


def catalog(path, document, cash_micros):
    markets, books, sources, end, start, counts = [], [], None, None, None, Counter()
    for entry in rows(path):
        record = entry['record']; kind = record['type']; counts[kind] += 1
        require(end is None, 'record after capture end')
        if kind == 'start':
            require(sources is None and entry['ordinal'] == 1 and record['version'] == 1, 'capture start')
            sources = record['sources']; start = entry
            require(sources['mode'] == 'chainlink' and sources['reference_binding'], 'missing reference source')
        elif kind == 'market_open':
            market = record['market']; slug = market['slug']; symbol = slug.split('-')[0]
            require(symbol in ('btc', 'eth'), 'market symbol')
            start_s = int(slug.rsplit('-', 1)[1])
            require(slug == f'{symbol}-updown-5m-{start_s}' and start_s % 300 == 0, 'market window')
            require(market['end_ns'] == (start_s+300)*1_000_000_000 and market['labels'] == ['Up','Down'], 'market contract')
            require(market['active'] and market['accepting'] and market['order_book'] and not market['closed'], 'inactive market')
            require(len(markets) < 8 and all(m['slug'] != slug for m in markets), 'market scope')
            identity = len(markets)+1
            markets.append(dict(id=identity, slug=slug, symbol=symbol, start_s=start_s,
                quote_start_s=start_s+30, quote_end_s=start_s+270,
                up=str(int.from_bytes(bytes(market['instruments'][0]), 'big')),
                down=str(int.from_bytes(bytes(market['instruments'][1]), 'big')),
                tick_pips=market['tick_pips'], min_qty_micros=market['minimum_micros']))
            books.extend(dict(market=identity, leg=leg, book=binding)
                for leg,binding in zip(('up','down'),record['bindings']))
        elif kind == 'end':
            end = entry
    require(start is not None and end is not None and markets, 'capture boundaries/markets')
    require(end['observed_mono_ns']-start['observed_mono_ns'] <= 600_000_000_000, 'capture duration')
    require({m['symbol']+'usd' for m in markets} == set(sources['symbols']), 'market/reference symbol scope')
    require(not document.get('v3_budget_taker'), 'Python audit currently requires the pinned share-taker profile')
    params = {k:v for k,v in document['profiles'][0].items() if k != 'symbol'}
    params.update({k:document[k] for k in ('total_net_micros','total_cost_micros')})
    config = dict(paired_version=1, policy='r4-local-fixed-v1',
        parameter_ref='capture-diagnostic-opening-v1', cash_micros=cash_micros, optimistic=False,
        markets=[{k:v for k,v in m.items() if k != 'slug'} for m in markets], params=params)
    bindings = dict(version=1, reference_provider=sources['reference_binding'], symbols=sources['symbols'], books=books)
    return dict(config=config, bindings=bindings, markets=markets, start_ms=ms(start['observed_ns']),
        end_ms=ms(end['observed_ns']), records=sum(counts.values()), record_counts=dict(counts), sources=sources)


def control(action, identifier):
    return dict(kind='control', uid=0, request=dict(version=1, session=1,
        request_id=identifier, action=action))


def inputs(path, plan):
    start = plan['start_ms']
    yield start, dict(kind='stream_start', uid=0, bindings=plan['bindings']), 1
    yield start, control(dict(command='resume', approval='offline-capture-diagnostic'), 'capture-resume'), 1
    slots = {(m['slug'],outcome):2*index+outcome+1 for index,m in enumerate(plan['markets']) for outcome in (0,1)}
    generations = {slot:0 for slot in slots.values()}
    active = set()
    tick = start+250
    for entry in rows(path):
        at, ordinal = ms(entry['observed_ns']), entry['ordinal']
        while tick < at:
            yield tick, dict(kind='clock'), None
            tick += 250
        record = entry['record']; kind = record['type']
        age = 0
        if 'received_mono_ns' in record:
            require(entry['observed_mono_ns'] >= record['received_mono_ns'], 'receipt after observation')
            age = ms(entry['observed_mono_ns']-record['received_mono_ns'])
        if kind == 'market_open':
            active.add(record['market']['slug'])
        elif kind == 'book':
            require(record['slug'] in active, 'inactive capture book')
            slot = slots[(record['slug'],record['outcome'])]; event = record['event']
            if event['type'] == 'connected':
                generations[slot] = event['generation']
                yield at, dict(kind='stream_link', source=slot, generation=event['generation'], online=True, fault=None), ordinal
            if event['type'] == 'frame':
                require(event['received_ns'] <= entry['observed_ns'], 'book wall receipt after observation')
            yield at, dict(kind='stream_market', source=slot, age_ms=age, event=event), ordinal
            if event['type'] == 'gap':
                yield at, dict(kind='stream_link', source=slot, generation=event['generation'], online=False, fault='capture-gap'), ordinal
        elif kind == 'market_close':
            active.remove(record['slug'])
            for outcome in (0,1):
                slot = slots[(record['slug'],outcome)]
                yield at, dict(kind='stream_link', source=slot, generation=generations[slot], online=False, fault='capture-retired'), ordinal
        elif kind == 'reference_status':
            require(not record['terminal'], 'terminal reference status')
            yield at, dict(kind='stream_link', source=0, generation=record['generation'], online=record['online'], fault=record['fault']), ordinal
        elif kind == 'reference':
            require(record['received_ns'] <= entry['observed_ns'], 'reference wall receipt after observation')
            yield at, dict(kind='stream_reference', generation=record['generation'], sequence=record['sequence'],
                received_ns=record['received_ns'], age_ms=age, fact=record['fact']), ordinal
        elif kind == 'end':
            require(not active and record['discarded_deliveries'] == 0, 'incomplete close')
            yield at, control(dict(command='pause', reason='capture-end'), 'capture-pause'), ordinal
        elif kind not in ('start','discovery'):
            raise ValueError('unknown capture record')


def project(path, plan, output, mapping):
    before = sha256(path); count = total = 0; kinds = Counter()
    with output.open('xb') as stream, mapping.open('x') as origins:
        # The caller commits effective parameters as sequence 1 while paused.
        for count,(at,data,ordinal) in enumerate(inputs(path, plan),1):
            raw = (json.dumps(dict(sequence=count+1,at_ms=at,input=data),separators=(',',':'))+'\n').encode()
            total += len(raw)
            require(count <= EVENT_LIMIT and len(raw) <= 1_048_576 and total <= OUTPUT_LIMIT, 'normalized input bound')
            stream.write(raw)
            origins.write(json.dumps(dict(sequence=count+1,capture_ordinal=ordinal))+'\n')
            kinds[data['kind']] += 1
    require(sha256(path) == before, 'capture export changed during projection')
    return dict(events=count, last_sequence=count+1, event_counts=dict(kinds), input_bytes=total,
        export_sha256=before, events_sha256=sha256(output), mapping_sha256=sha256(mapping))
