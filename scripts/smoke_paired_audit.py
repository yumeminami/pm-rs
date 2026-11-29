#!/usr/bin/env python3
"""Process-level audit checks: sequential cash, real fills, old logs and bad output."""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import signal
import subprocess
import tempfile
import time

from compare_paired_audit import compare


def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('--binary',type=Path,default=Path('target/release/pm-engine'))
    p.add_argument('--legacy-binary',type=Path)
    p.add_argument('--crash-journal',type=Path,help='Copy a stopped, sufficiently long journal for a real audit SIGKILL')
    p.add_argument('--output',type=Path,required=True)
    a=p.parse_args();engine=a.binary.resolve();legacy=a.legacy_binary.resolve() if a.legacy_binary else engine
    repo=Path(__file__).resolve().parents[1];reports=[];crash=None
    def call(*args,binary=engine,ok=True):
        r=subprocess.run([str(binary),*map(str,args)],capture_output=True,text=True,timeout=30)
        assert (r.returncode==0)==ok,(args,r.returncode,r.stderr)
        return json.loads(r.stdout) if ok else r.stderr
    def save(path,value):
        path.write_text(json.dumps(value));return path
    def journal_bytes(home):
        return b''.join(v.read_bytes() for v in sorted(home.glob('seg-*.pmj')))
    with tempfile.TemporaryDirectory(prefix='pm-paired-audit-') as temporary:
        root=Path(temporary)
        for scenario in ('maker','taker'):
            home=root/scenario;home.mkdir();journal=home/'journal'
            config=json.loads((repo/'fixtures/paired/config.json').read_text())
            events=json.loads((repo/'fixtures/paired/events.json').read_text())
            if scenario=='maker':
                config['params'].update(shrink_ppt=10**12,delta_ppt=100_000_000_000)
                events['events']=events['events'][:5]
                events['events'][2]['input']['asks']=[[6000,20_000_000]]
                events['events'].extend([
                    dict(sequence=6,at_ms=1_000_250,input=dict(kind='clock')),
                    dict(sequence=7,at_ms=1_000_251,input=dict(kind='trade',market=1,leg='up',source_ms=1_000_251,
                        sell_aggressor=True,price_pips=4000,qty_micros=25_000_000)),
                    dict(sequence=8,at_ms=1_000_252,input=dict(kind='pause'))])
            call('paired-init',journal,save(home/'config.json',config),binary=legacy)
            view=call('paired-apply',journal,save(home/'events.json',events),binary=legacy)
            before=journal_bytes(journal)
            audit=home/'audit.jsonl';footer=call('paired-audit',journal,audit)
            assert footer['state_sha256']==view['state_sha256']
            assert call('paired-resim',journal)['state_sha256']==view['state_sha256']
            assert journal_bytes(journal)==before
            report=compare(audit);assert report['passed'],report
            rows=[json.loads(line) for line in audit.read_text().splitlines()]
            policies=[r for r in rows if r['kind']=='policy']
            if scenario=='maker':
                first=[r for r in policies if r['sequence']==5]
                assert first[0]['case']['portfolio']['reservations']==[]
                assert first[1]['case']['portfolio']['reservations'][0]['id']==1
                assert report['counts']['policy_with_inventory']>0
                assert len(view['executions'])==1
            reports.append(dict(scenario=scenario,state_sha256=footer['state_sha256'],
                counts=report['counts'],audit_sha256=report['audit_sha256']))
            # Existing files and symlinks are not overwritten. Output is separate
            # from the journal; an interrupted export is never accepted.
            assert call('paired-audit',journal,audit,ok=False)
            assert compare(audit)==report
            alias=home/'alias.jsonl';alias.symlink_to(audit)
            call('paired-audit',journal,alias,ok=False)
            call('paired-audit',journal,journal/'inside.jsonl',ok=False)
            assert not (journal/'inside.jsonl').exists()
            for name,content in [('partial',rows[:-1]),('trailing',rows+[rows[-1]]),
                    ('count',rows[:-1]+[dict(rows[-1],policies=999)])]:
                path=home/(name+'.jsonl');path.write_text(''.join(json.dumps(v)+'\n' for v in content))
                try:compare(path)
                except AssertionError:pass
                else:raise AssertionError('accepted '+name)
            # A journal from another owner fails and removes the incomplete file.
            bad=home/'bad';shutil.copytree(journal,bad)
            segment=next(bad.glob('seg-*.pmj'));data=bytearray(segment.read_bytes());data[0]^=1;segment.write_bytes(data)
            call('paired-audit',bad,home/'bad.jsonl',ok=False)
            assert not (home/'bad.jsonl').exists()
            assert journal_bytes(journal)==before
        if a.crash_journal:
            journal=root/'crash-journal';shutil.copytree(a.crash_journal,journal)
            before=journal_bytes(journal);partial=root/'partial-kill.jsonl'
            child=subprocess.Popen([str(engine),'paired-audit',str(journal),str(partial)],
                stdout=subprocess.PIPE,stderr=subprocess.PIPE)
            try:
                deadline=time.monotonic()+20
                while not (partial.exists() and partial.stat().st_size>=65536):
                    assert child.poll() is None and time.monotonic()<deadline,'audit ended before kill checkpoint'
                    time.sleep(.001)
                child.send_signal(signal.SIGKILL);child.communicate(timeout=10)
                assert child.returncode==-signal.SIGKILL
                try:compare(partial)
                except (AssertionError,json.JSONDecodeError):pass
                else:raise AssertionError('killed audit produced a complete artifact before checkpoint')
            finally:
                if child.poll() is None:child.kill();child.communicate(timeout=10)
            footer=call('paired-audit',journal,root/'recovered.jsonl')
            assert compare(root/'recovered.jsonl')['complete']==footer
            assert call('paired-resim',journal)['state_sha256']==footer['state_sha256']
            assert journal_bytes(journal)==before
            crash=dict(sigkill=True,partial_rejected=True,recovered_state_sha256=footer['state_sha256'],
                journal_bytes_unchanged=True)
    result=dict(engine_sha256=hashlib.sha256(engine.read_bytes()).hexdigest(),
        scenarios=reports,existing_output_preserved=True,incomplete_rejected=True,corruption_rejected=True,
        journal_bytes_unchanged=True,legacy_writer=bool(a.legacy_binary),crash=crash)
    a.output.write_text(json.dumps(result,indent=2)+'\n');print(json.dumps(result))


if __name__=='__main__':main()
