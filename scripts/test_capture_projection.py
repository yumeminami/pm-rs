#!/usr/bin/env python3
"""Boundary and causal tests independent of the Rust policy implementation."""
import copy
import json
from pathlib import Path
import tempfile
import unittest
from capture_projection import admission, inputs, ms, project, rows


class ProjectionTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix='pm-capture-projection-')
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.path = self.root/'source.jsonl'
        self.plan = dict(start_ms=1000, bindings={}, markets=[dict(slug='btc-updown-5m-0')])

    def write(self, records):
        entries = []
        for index,(wall,record) in enumerate(records,1):
            entries.append(dict(ordinal=index,observed_ns=wall,observed_mono_ns=wall-900_000_000,record=record))
        self.path.write_text(''.join(json.dumps(e)+'\n' for e in entries))
        return entries

    def fixture(self):
        slug = self.plan['markets'][0]['slug']
        self.write([
            (1_000_000_000,dict(type='start')),
            (1_000_000_000,dict(type='market_open',market=dict(slug=slug))),
            (1_249_000_001,dict(type='book',slug=slug,outcome=0,received_mono_ns=347_000_000,
                event=dict(type='connected',generation=1))),
            (1_250_000_000,dict(type='reference_status',generation=2,online=True,terminal=False,fault=None)),
            (1_250_000_000,dict(type='reference',generation=1,sequence=4,received_ns=1_249_000_000,
                received_mono_ns=349_000_000,fact=dict(kind='authenticated'))),
            (1_251_000_001,dict(type='book',slug=slug,outcome=0,received_mono_ns=350_000_000,
                event=dict(type='frame',generation=1,sequence=1,received_ns=1_250_000_000,text='raw invalid frame'))),
            (1_252_000_000,dict(type='book',slug=slug,outcome=0,received_mono_ns=352_000_000,
                event=dict(type='gap',generation=1,reason='stream-closed'))),
            (1_253_000_000,dict(type='market_close',slug=slug)),
            (1_254_000_000,dict(type='end',discarded_deliveries=0)),
        ])

    def test_rounding_sequence_raw_frames_and_status_before_old_delivery(self):
        self.fixture()
        events = list(inputs(self.path,self.plan))
        self.assertEqual(ms(1_000_001),2)
        link = next((at,data) for at,data,_ in events if data['kind']=='stream_link' and data['source']==1 and data['online'])
        self.assertEqual(link[0],1250)
        reference = next((i,at,data) for i,(at,data,_) in enumerate(events) if data['kind']=='stream_reference')
        self.assertEqual(reference[2]['generation'],1)
        self.assertEqual(events[reference[0]-1][1]['generation'],2)
        self.assertEqual(events[reference[0]+1][:2],(1250,dict(kind='clock')))
        frame = next(data for _,data,_ in events if data['kind']=='stream_market' and data['event']['type']=='frame')
        self.assertEqual(frame['age_ms'],2)
        self.assertEqual(frame['event']['text'],'raw invalid frame')
        gap = next(i for i,(_,data,_) in enumerate(events) if data['kind']=='stream_market' and data['event']['type']=='gap')
        self.assertFalse(events[gap+1][1]['online'])
        self.assertEqual(events[-1][1]['request']['action']['command'],'pause')
        report = project(self.path,self.plan,self.root/'events',self.root/'mapping')
        self.assertEqual(report['last_sequence'],len(events)+1)
        origins = [json.loads(line) for line in (self.root/'mapping').read_text().splitlines()]
        self.assertEqual(sum(r['capture_ordinal'] is None for r in origins),1)

    def test_clock_step_or_receipt_after_observation_rejects(self):
        self.fixture()
        entries = list(rows(self.path))
        for mutate in [lambda es: es[3].update(observed_ns=1_248_000_000),
                lambda es: es[3].update(observed_mono_ns=400_000_001),
                lambda es: es[5]['record'].update(received_mono_ns=352_000_000),
                lambda es: es[5]['record']['event'].update(received_ns=1_252_000_000)]:
            bad=copy.deepcopy(entries);mutate(bad)
            self.path.write_text(''.join(json.dumps(e)+'\n' for e in bad))
            with self.assertRaises(ValueError): list(inputs(self.path,self.plan))

    def test_books_only_and_discarded_or_terminal_runs_fail_admission(self):
        report = dict(complete=True,mode='chainlink',discarded_deliveries=0,utc_regressions=0,
            reference_terminal_observations=0,books={'btc-updown-5m-0/0':{}},
            reference_series={'btcusd/price.crypto':{},'btcusd/price.crypto.twap':{}},
            markets=1,elapsed_mono_ns=1_000_000_000)
        self.assertEqual(admission(report),[])
        for key,value in [('mode','books_only'),('discarded_deliveries',1),('utc_regressions',1),
                ('reference_terminal_observations',1),('reference_series',{}),
                ('reference_series',{'btcusd/price.crypto':{}}),('markets',9),('elapsed_mono_ns',600_000_000_001)]:
            self.assertTrue(admission({**report,key:value}))


if __name__ == '__main__':
    unittest.main()
