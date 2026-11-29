"""Boundary tests for historical availability and source identity, not returns."""
import copy
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from replay_recorded_strategy import prepare


class RecordedInputTests(unittest.TestCase):
    def setUp(self):
        self.temporary=tempfile.TemporaryDirectory(prefix='pm-recorded-input-')
        self.root=Path(self.temporary.name)
        self.addCleanup(self.temporary.cleanup)
        self.start=1_800_000_000_000
        self.rows=[dict(kind='export_manifest',version=1,selected_start_ms=self.start,
            selected_end_ms=self.start+300_000,warmup_start_ms=self.start-120_000)]
        for index,symbol in enumerate(('btc','eth'),1):
            slug=f'{symbol}-updown-5m-{self.start//1000}';tokens=[str(index*10),str(index*10+1)]
            m=dict(slug=slug,clobTokenIds=tokens,outcomes=['Up','Down'],conditionId='condition-'+symbol,
                orderPriceMinTickSize='0.01',orderMinSize='5')
            self.rows.append(dict(kind='market',slug=slug,received_at=str(self.start//1000-1),data=m))
            for token in tokens:
                book=dict(market=m['conditionId'],asset_id=token,timestamp=str(self.start),tick_size='0.01',
                    min_order_size='5',bids=[dict(price='0.40',size='5.00')],asks=[])
                self.rows.append(dict(kind='book',asset=symbol,slug=slug,
                    received_at=str(self.start//1000)+'.0001',data=book))
            for series,topic,exact in [('spot','crypto_prices',None),('twap60','crypto_prices_twap_sixty','100123456500000000000')]:
                self.rows.append(dict(kind='recorded_reference',row=dict(symbol=symbol+'/usd',series=series,
                    ts_ms=self.start,received_ms=self.start+30_000,source=topic,value=100,
                    full_accuracy_value=exact)))

    def run_prepare(self, rows=None):
        path=self.root/'input.jsonl';path.write_text(''.join(json.dumps(r)+'\n' for r in (rows or self.rows)))
        return prepare(path)

    def test_availability_is_receive_time_and_exact_legacy_price_wins(self):
        quality,_,__,events=self.run_prepare()
        refs=[e for e in events if e['input']['kind']=='reference']
        self.assertTrue(all(e['at_ms']==self.start+30_000 for e in refs))
        self.assertTrue(all(e['input']['points'][0][0]==self.start for e in refs))
        self.assertEqual([e['input']['points'][0][1] for e in refs if e['input']['twap']], [100_123_456]*2)
        books=[e for e in events if e['input']['kind']=='book']
        self.assertTrue(all(e['at_ms']==self.start+1 for e in books))
        self.assertEqual(quality['empty_book_sides'],4)
        self.assertFalse(quality['qualified_for_strategy_validation'])
        self.assertEqual(quality['reference_topic_mismatches'],2)

    def test_default_rejects_before_opening_a_binary_or_creating_a_journal(self):
        self.run_prepare()
        output=self.root/'strict'
        p=subprocess.run([sys.executable,str(Path(__file__).with_name('replay_recorded_strategy.py')),
            str(self.root/'input.jsonl'),'--output',str(output),'--binary',str(self.root/'does-not-exist')],
            capture_output=True,text=True,timeout=10)
        self.assertEqual(p.returncode,2,p.stderr)
        self.assertEqual([p.name for p in output.iterdir()],['quality.json'])

    def test_validation_cannot_run_with_python_assertions_disabled(self):
        p=subprocess.run([sys.executable,'-O',str(Path(__file__).with_name('replay_recorded_strategy.py')),'--help'],
            capture_output=True,text=True,timeout=10)
        self.assertNotEqual(p.returncode,0)
        self.assertIn('require Python assertions',p.stderr)

    def test_future_reference_duplicate_identity_and_token_alias_are_rejected(self):
        reference=next(i for i,r in enumerate(self.rows) if r['kind']=='recorded_reference')
        future=copy.deepcopy(self.rows);future[reference]['row']['ts_ms']=self.start+30_001
        with self.assertRaises(AssertionError):self.run_prepare(future)
        with self.assertRaises(AssertionError):self.run_prepare(self.rows+[self.rows[reference]])
        token=copy.deepcopy(self.rows);next(r for r in token if r['kind']=='book')['data']['asset_id']='foreign'
        with self.assertRaises(AssertionError):self.run_prepare(token)

    def test_tick_change_fences_instead_of_using_the_old_price_grid(self):
        next(r for r in self.rows if r['kind']=='book')['data']['tick_size']='0.001'
        quality,_,__,events=self.run_prepare()
        self.assertEqual(len(quality['unsupported_tick_changes']),1)
        self.assertEqual(len([e for e in events if e['input']['kind']=='book_gap']),1)
        self.assertEqual(len([e for e in events if e['input']['kind']=='book']),3)

    def test_book_quantities_must_be_exact_and_wallet_labels_are_not_inputs(self):
        bad=copy.deepcopy(self.rows)
        next(r for r in bad if r['kind']=='book')['data']['bids'][0]['size']='5.0000001'
        with self.assertRaises(AssertionError):self.run_prepare(bad)
        with self.assertRaises(AssertionError):self.run_prepare(self.rows+[dict(kind='target_trade_unique')])


if __name__=='__main__':unittest.main()
