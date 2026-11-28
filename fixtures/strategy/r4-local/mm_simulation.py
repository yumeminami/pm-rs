"""Conservative execution and risk checks for dual_mm/WVM paper strategies only."""
import time

def supported_market(st):
    text = (st.market.get("description", "") + " " + st.market.get("resolution_source", "")).lower()
    # Official 2026-08-14 change: five-minute Chainlink markets use 60s TWAP.
    # Require each market itself to name TWAP and Chainlink, not just its slug.
    return (st.series["duration"] == 300 and st.start >= 1786665600
            and "chainlink" in text and "twap-60s" in text)


LATENCY = 0.25
FV_MAX_AGE = 10.0
TOTAL_COST = 200.0
TOTAL_NET = 40.0


def cancel_all(st, now):
    for token, order in st.orders.items():
        order['cancel_ready'] = now+LATENCY
        st.retiring.append((token, order))
    st.orders.clear()


def valid_fv(st, now):
    if st.fv is None or not 0 <= now - st.fv_ts <= FV_MAX_AGE:
        cancel_all(st, now)
        if hasattr(st, 'pending_take'):
            st.pending_take.clear()
        return False
    return True


def room(st, con, prefix, side, unit_cost, desired, max_net, max_cost):
    """Reserve all live orders; count every unresolved market, including orphans."""
    fee = 'SUM(f.fee)' if prefix == 'wvm' else '0'
    rows = con.execute(f'''SELECT f.window_start,f.asset,
        SUM(CASE WHEN f.side='Up' THEN f.size ELSE -f.size END),
        SUM(f.cost)+{fee} FROM {prefix}_fills f LEFT JOIN {prefix}_trades t
        ON f.window_start=t.window_start AND f.asset=t.asset WHERE t.id IS NULL
        GROUP BY f.window_start,f.asset''').fetchall()
    realized = con.execute(f'SELECT COALESCE(SUM(pnl),0) FROM {prefix}_trades').fetchone()[0]
    cash_limit = min(TOTAL_COST, TOTAL_COST + realized)
    total_cost = sum(r[3] or 0 for r in rows)
    total_net = sum(abs(r[2] or 0) for r in rows)
    local_cost = sum(st.cost.values()) + getattr(st, 'fees', 0)
    local_reserved = 0.0
    same_side = 0.0
    for other in getattr(st, 'portfolio', [st]):
        orders = list(other.orders.values()) + list(getattr(other, 'pending_take', {}).values())
        orders += [o for _, o in getattr(other, 'retiring', []) if o['cancel_ready'] > time.time()]
        for order in orders:
            qty = order['remaining']
            reserved = qty * order.get('unit_cost', order['price'])
            total_cost += reserved
            total_net += qty  # conservative: either side may fill first
            if other is st:
                local_reserved += reserved
                if order['side'] == side:
                    same_side += qty
    net = st.shares['Up'] - st.shares['Down']
    directional = net if side == 'Up' else -net
    return max(0., min(desired, max_net - directional - same_side,
                       (max_cost-local_cost-local_reserved)/unit_cost,
                       (cash_limit-total_cost)/unit_cost, max(0., TOTAL_NET-total_net) + max(0., -directional-same_side)))


def quote(st, feed, con, prefix, now, delta, size, max_net, max_cost, min_edge=0):
    now = max(now, time.time())
    st.quote_status = {"checked_at": now}
    if not valid_fv(st, now):
        st.quote_status["reason"] = "invalid_fv"
        return
    st.retiring[:] = [(t,o) for t,o in st.retiring if o['cancel_ready'] > now]
    net = st.shares['Up'] - st.shares['Down']
    skew = max(-.01, min(.01, net/max_net*.01))
    for side, fv in [('Up', st.fv), ('Down', 1-st.fv)]:
        status = st.quote_status[side] = {}
        token = st.market['tokens'][side]
        old = st.orders.pop(token, None)
        if old:
            old['cancel_ready'] = now+LATENCY
            st.retiring.append((token, old))
        book = feed.book(token)
        if not book or book.get('ask') is None or book.get('bid') is None:
            status['reason'] = 'missing_book'
            continue
        raw = fv-delta + (-skew if side == 'Up' else skew)
        price = round(min(raw, book['ask']-.01, book['bid']), 3)
        status.update(fv=fv, price=price, bid=book['bid'], ask=book['ask'])
        # Queue is only known at the displayed bid, with contemporaneous size.
        # Deeper/inside quotes are not awarded speculative paper fills.
        if price < .01 or fv-price < min_edge or abs(price-book['bid']) > 1e-8:
            status['reason'] = 'price_or_edge_not_at_visible_bid'
            continue
        if book.get('bid_size') is None or not 0 <= now-book.get('depth_ts', 0) <= 2:
            status['reason'] = 'missing_or_stale_depth'
            continue
        qty = room(st, con, prefix, side, price, size, max_net, max_cost)
        if qty <= 1e-9:
            status['reason'] = 'risk_limit'
            continue
        if old and old['price'] == price:
            # Its reservation already counts; preserve rather than replace queue.
            st.retiring.remove((token, old))
            old.pop('cancel_ready', None)
            qty = room(st, con, prefix, side, price, size, max_net, max_cost)
            if old['remaining'] <= qty:
                st.orders[token] = old
            else:
                old['cancel_ready'] = now+LATENCY
                st.retiring.append((token, old))
        else:
            st.orders[token] = dict(price=price, remaining=qty, side=side,
                                    placed=now, ready=now+LATENCY,
                                    queue=max(0., book['bid_size']),
                                    expires=st.start+st.series["duration"]-30)
        status['reason'] = 'quoted' if token in st.orders else 'cancel_pending'


def maker_size(order, tr):
    received = tr.get('received_at', tr.get('ts'))
    if (received is None or received <= order.get('ready', float('inf'))
            or received >= order.get('expires', float('inf'))):
        return 0.
    # Exchange timestamp is a separate clock; when supplied also reject old prints.
    event = tr.get('event_ts')
    if event is not None and event < order['placed']:
        return 0.
    if tr['price'] > order['price']:
        return 0.
    size = max(0., tr['size'])
    ahead = min(size, order['queue'])
    order['queue'] -= ahead
    return min(order['remaining'], size-ahead)


def print_fills(st, tr):
    """Consume a print once, including cancels still in flight."""
    left = tr['size']
    candidates = [(t,o) for t,o in st.retiring if t == tr['token']]
    order = st.orders.get(tr['token'])
    if order:
        candidates.append((tr['token'], order))
    for token, order in sorted(candidates, key=lambda x:x[1]['placed']):
        received = tr.get('received_at', tr.get('ts', 0))
        if received >= order.get('cancel_ready', float('inf')):
            continue
        piece = dict(tr, size=left)
        queue_before = order['queue']
        qty = maker_size(order, piece)
        left -= queue_before-order['queue']
        if qty <= 0:
            continue
        left -= qty
        order['remaining'] -= qty
        if order['remaining'] <= 1e-9 and st.orders.get(token) is order:
            del st.orders[token]
        yield order, qty
        if left <= 0:
            break
