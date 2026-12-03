#!/usr/bin/env python3
"""Compare current Python and Rust BTC5 opening prices on local recordings."""
import argparse
import gzip
import json
import math
from pathlib import Path
import subprocess
import sys
import tempfile
from types import SimpleNamespace
from unittest.mock import patch


def book(row):
    if row is None:
        return None
    return dict(zip(('bid', 'ask', 'ts'), row[:3]))


def pips(price):
    if price is None:
        return None
    units = round(price * 10_000)
    if abs(price - units / 10_000) > 1e-10:
        raise ValueError(f'unsupported price precision: {price}')
    return units


def bbo(value, now):
    if value is None or value['ts'] is None:
        return None
    at_ms = value['ts'] * 1000
    # Preserve causality when a future receipt rounds down to this sample's millisecond.
    observed = math.floor(at_ms) if value['ts'] <= now else round(now * 1000) + 1
    return {'bid_pips': pips(value['bid']), 'ask_pips': pips(value['ask']),
            'observed_at_ms': observed}


def sizing_case(start, scenario, pair, minimum, tick, dual_mm):
    """Apply the Python sizing oracle to constructed, explicitly supplied risk states."""
    from live.control import DUAL_MM_DEFAULTS
    from live.dangerous import Reservation

    settings = dict(DUAL_MM_DEFAULTS)
    opening = ('BTC5', start)
    other = ('ETH5', start if scenario == 4 else start - 300)
    inventory = {opening: {'Up': (0, 0), 'Down': (0, 0)}}
    pending = []
    realized = 0
    if scenario == 1:
        settings.update(capital=30, window_cost=20, loss_limit=25)
        inventory[other] = {'Up': (19.234567, 15.0324214705), 'Down': (0, 0)}
        realized = -5
    elif scenario == 2:
        pending = [Reservation(other, 'Up', 22.345678, 9.2354321089),
                   Reservation(other, 'Down', 14.452134, 6.7539091)]
    elif scenario == 3:
        inventory[other] = {'Up': (2.34, 1.8312445), 'Down': (0, 0)}
        realized = -94
    elif scenario == 4:
        inventory[other] = {'Up': (32, 14.63264331), 'Down': (0, 0)}
    elif scenario == 5:
        realized = -97

    markets = list(dict.fromkeys([*inventory, *(order.window for order in pending)]))
    empty = {'Up': (0, 0), 'Down': (0, 0)}
    positions = []
    for key in markets:
        up, down = (inventory.get(key, empty)[side] for side in ('Up', 'Down'))
        positions.append(dict(window_start=key[1], up_micros=round(up[0]*1e6),
                              down_micros=round(down[0]*1e6), spent_picos=round((up[1]+down[1])*1e12)))
    orders = [dict(market=markets.index(r.window), outcome=r.outcome,
                   quantity_micros=round(r.remaining*1e6), cost_picos=round(r.cost*1e12)) for r in pending]
    spec = dict(markets=positions, reservations=orders, opening_market=0, realized_micros=round(realized*1e6),
                desired_micros=round(settings['clip_shares']*1e6), minimum_micros=round(minimum*1e6),
                cumulative_loss_micros=round(settings['loss_limit']*1e6), window_loss_micros=7_500_000,
                portfolio=dict(market_net_micros=round(settings['max_net']*1e6),
                               market_cost_micros=round(settings['window_cost']*1e6),
                               total_net_micros=round(dual_mm.mm_simulation.TOTAL_NET*1e6),
                               total_cost_micros=round(settings['capital']*1e6)))
    if pair is None:
        return spec, None
    intents = [dual_mm.OrderIntent('dual_mm', side, 'BUY', price, settings['clip_shares'],
                                  window_start=start, asset='BTC5', tick=tick, outcome=side)
               for side, price in zip(('Up', 'Down'), pair, strict=True)]
    result = dual_mm._size_paired_opening(intents, settings, inventory, pending, realized, minimum, 7.50)
    sized = (dict(quantity_micros=round(result[0][0].size*1e6),
                  reserved_micros=[round(reservation.cost*1e6) for _, reservation in result]) if result else None)
    return spec, sized


def cases(capture, sample_ms, with_sizing):
    from live import dual_mm
    from market_data import chainlink_feed
    from market_data.binance_paper_feed import BinancePaperFeed
    from research.btc5_direction.captured_spot import read_capture

    with gzip.open(capture / 'tape.json.gz', 'rt') as stream:
        tape = json.load(stream)
    feed = BinancePaperFeed()
    batches = iter(read_capture(capture / 'spot.jsonl').batches)
    pending = next(batches, None)
    now = 0.0
    clock = SimpleNamespace(time=lambda: now)
    with patch.object(dual_mm.rsi, 'load', return_value={}), patch.object(chainlink_feed, 'time', clock):
        planner = dual_mm.DualMMPlanner(feed, {'delta': .024, 'shrink': .75})
        for key, rows in sorted(tape['grid'].items(), key=lambda item: int(item[0])):
            start = int(key)
            market = tape['markets'][key]
            rules = [row['data'] for row in tape['recorded_markets'][market['slug']]
                     if row['received_at'] <= start]
            tick = float(rules[-1]['orderPriceMinTickSize'])
            minimum = float(rules[-1]['orderMinSize'])
            for offset, up_row, down_row in rows:
                if offset % sample_ms:
                    continue
                now = start + offset / 1000
                while pending is not None and pending.received_at <= now:
                    pending.ingest(feed)
                    pending = next(batches, None)
                up, down = book(up_row), book(down_row)
                fair = planner._fair_value('BTC5', start, now, up, down)
                expected = (dual_mm._paired_opening_prices({'Up': up, 'Down': down}, tick, now, fair=fair)
                            if fair is not None else None)
                row = {'id': f'{start}/{offset}', 'now_ms': start * 1000 + offset,
                       'tick_pips': pips(tick), 'up': bbo(up, now), 'down': bbo(down, now),
                       'fair_up_ppt': None if fair is None else round(fair * 10**12)}
                output = {'id': row['id'], 'prices_pips': None if expected is None else list(map(pips, expected))}
                if with_sizing:
                    row['sizing'], output['sizing'] = sizing_case(start, (offset//sample_ms) % 6,
                                                                expected, minimum, tick, dual_mm)
                yield row, output


def compare(binary, path, pending):
    path.write_text(json.dumps({'version': 1, 'cases': [row for row, _ in pending]}))
    command = [str(binary), 'strategy-btc5-opening', str(path)]
    actual = json.loads(subprocess.check_output(command, text=True))['cases']
    expected = [result for _, result in pending]
    return [(want, got) for want, got in zip(expected, actual, strict=True) if want != got]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--python-repo', required=True, type=Path)
    parser.add_argument('--binary', required=True, type=Path)
    parser.add_argument('--sample-ms', default=250, type=int)
    parser.add_argument('--with-sizing', action='store_true', help='include six constructed risk states')
    parser.add_argument('captures', type=Path, nargs='+')
    args = parser.parse_args()
    if args.sample_ms < 50 or args.sample_ms % 50:
        parser.error('--sample-ms must be a positive multiple of 50')
    sys.path.insert(0, str(args.python_repo.resolve()))
    binary = args.binary.resolve(strict=True)
    with tempfile.TemporaryDirectory() as temporary:
        path = Path(temporary) / 'batch.json'
        failed = False
        for capture in args.captures:
            pending, mismatches, windows = [], [], set()
            count = qualified = with_fair = admitted = 0
            for row, expected in cases(capture, args.sample_ms, args.with_sizing):
                windows.add(row['id'].split('/')[0])
                count += 1
                with_fair += row['fair_up_ppt'] is not None
                qualified += expected['prices_pips'] is not None
                admitted += expected.get('sizing') is not None
                pending.append((row, expected))
                if len(pending) == 4096:
                    mismatches.extend(compare(binary, path, pending))
                    pending.clear()
            if pending:
                mismatches.extend(compare(binary, path, pending))
            if count == 0:
                raise ValueError(f'no BTC5 observations in {capture}')
            report = {'capture': str(capture), 'windows': len(windows), 'snapshots': count,
                      'with_fair_value': with_fair, 'eligible_pairs': qualified,
                      'mismatches': len(mismatches), 'examples': mismatches[:5]}
            if args.with_sizing:
                report.update(eligible_sizes=admitted, risk_states='constructed')
            print(json.dumps(report), flush=True)
            failed |= bool(mismatches)
    return int(failed)


if __name__ == '__main__':
    sys.exit(main())
