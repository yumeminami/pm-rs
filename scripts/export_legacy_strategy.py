#!/usr/bin/env python3
"""Read-only bounded export from legacy HTTP capture and reference SQLite.

Print public market metadata/books and reference records only. Do not copy the
live SQLite main file without its WAL; read one consistent transaction instead.
No services, configuration, credentials, wallet labels or source DB are changed.
"""
import argparse
from datetime import datetime, timezone
import gzip
import hashlib
import json
from pathlib import Path
import sqlite3


def main():
    if not __debug__:
        raise RuntimeError('bounded export requires Python assertions')
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--capture',type=Path,required=True)
    parser.add_argument('--reference-db',type=Path,required=True)
    parser.add_argument('--start-s',type=int,required=True)
    args=parser.parse_args()
    assert args.start_s>0 and args.start_s%300==0
    start=args.start_s*1000;end=start+300_000;warm=start-120_000
    assert args.capture.stat().st_size<=32*1024*1024, 'compressed capture bound'
    digest=hashlib.sha256()
    with args.capture.open('rb') as stream:
        for block in iter(lambda:stream.read(65536),b''):digest.update(block)
    metadata=dict(kind='export_manifest',version=1,selected_start_ms=start,selected_end_ms=end,warmup_start_ms=warm,
        source_capture_sha256=digest.hexdigest(),source_capture_name=args.capture.name,
        purpose='historical engineering conformance only; no target wallet labels or outcomes exported',
        exported_at_utc=datetime.now(timezone.utc).isoformat())
    # The export becomes visible only after all reads and bounds succeed. This
    # keeps an interrupted or invalid source from looking like a usable prefix.
    output=[json.dumps(metadata,separators=(',',':'))]
    slugs={f'{s}-updown-5m-{args.start_s}' for s in ('btc','eth')}
    total=0
    with gzip.open(args.capture,'rt') as stream:
        for line in iter(lambda:stream.readline(1_048_577),''):
            total+=len(line)
            assert len(line)<=1_048_576 and total<=256*1024*1024,'capture expansion bound'
            row=json.loads(line)
            if row.get('kind') not in ('book','market') or row.get('slug') not in slugs:continue
            at=row.get('received_at',0)*1000
            if (row['kind']=='market' and at<=start) or (row['kind']=='book' and warm<=at<end):
                output.append(line.rstrip('\n'))
    db=sqlite3.connect(args.reference_db.resolve().as_uri()+'?mode=ro',uri=True,timeout=3)
    try:
        db.execute('PRAGMA query_only=ON');db.execute('BEGIN')
        columns=['symbol','series','ts_ms','value','full_accuracy_value','received_ms','source']
        for row in db.execute('SELECT symbol,kind,ts_ms,value,full_accuracy_value,received_ms,source '
                'FROM ticks WHERE ts_ms>=? AND ts_ms<? AND received_ms<? '
                'ORDER BY received_ms,symbol,kind,ts_ms',(warm,end,end)):
            output.append(json.dumps(dict(kind='recorded_reference',row=dict(zip(columns,row))),separators=(',',':')))
            assert len(output)<=10_000,'export record bound'
    finally:
        db.close()
    encoded='\n'.join(output)+'\n'
    assert len(encoded.encode())<=16_777_216,'export byte bound'
    print(encoded,end='')


if __name__=='__main__':main()
