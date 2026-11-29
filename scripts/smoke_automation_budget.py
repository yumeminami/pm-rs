#!/usr/bin/env python3
"""Automatic budget FOK promotion across real SIGKILL, with no network or funds."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import selectors
import shutil
import signal
import subprocess
import tempfile
import time

p = argparse.ArgumentParser(description=__doc__)
for name in ('binary', 'tests', 'legacy-binary', 'output'):
    p.add_argument('--'+name, type=Path, required=True)
a = p.parse_args()
for name in ('binary', 'tests', 'legacy_binary', 'output'):
    setattr(a, name, getattr(a, name).resolve())
if a.output.exists(): p.error('output must be new')
a.output.parent.mkdir(parents=True, exist_ok=True)
env = dict(os.environ, PYTHONDONTWRITEBYTECODE='1')
for key in ('CREDENTIALS_DIRECTORY', 'PM_ENGINE_PAUSE_AT', 'RUST_TEST_THREADS'):
    env.pop(key, None)
fixture = 'engine::automation_commands::tests::budget_tests::automatic_budget_process_fixture'

def digest(path): return hashlib.sha256(path.read_bytes()).hexdigest()

def run(binary, *args, extra=None):
    result = subprocess.run([str(binary), *map(str, args)], env=dict(env, **(extra or {})),
                            capture_output=True, text=True, timeout=30)
    assert result.returncode == 0, (args, result.stdout, result.stderr)
    return result.stdout

def operate(path, mode, hook=None):
    extra = dict(PM_AUTO_BUDGET_DIR=str(path), PM_AUTO_BUDGET_MODE=mode)
    args = ['--exact', fixture, '--ignored', '--nocapture', '--test-threads=1']
    if hook is None:
        return run(a.tests, *args, extra=extra)
    with tempfile.TemporaryFile() as stderr:
        process = subprocess.Popen([str(a.tests), *args], env=dict(env, **extra, PM_ENGINE_PAUSE_AT=hook),
                                   stdout=subprocess.PIPE, stderr=stderr, start_new_session=True)
        try:
            os.set_blocking(process.stdout.fileno(), False)
            output = bytearray()
            with selectors.DefaultSelector() as ready:
                ready.register(process.stdout, selectors.EVENT_READ)
                deadline = time.monotonic()+25
                marker = ('CHECKPOINT '+hook+'\n').encode()
                while marker not in output and time.monotonic() < deadline:
                    if not ready.select(.5): continue
                    try: chunk = os.read(process.stdout.fileno(), 65536)
                    except BlockingIOError: continue
                    if not chunk: break
                    output.extend(chunk)
                    assert len(output) < 65536
                stderr.seek(0)
                assert marker in output, (hook, process.poll(), bytes(output), stderr.read())
            os.killpg(process.pid, signal.SIGKILL)
            assert process.wait(5) == -signal.SIGKILL
        finally:
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGKILL); process.wait(5)
            process.stdout.close()

report = dict(status='failed', binary_sha256=digest(a.binary), tests_sha256=digest(a.tests),
              legacy_sha256=digest(a.legacy_binary), real_sigkill=True, cases=[])
try:
    with tempfile.TemporaryDirectory(prefix='pm-auto-budget-crash-') as directory:
        root = Path(directory)
        legacy = root/'legacy'
        operate(legacy, 'legacy-seed')
        assert run(a.legacy_binary, 'info', legacy) == run(a.binary, 'info', legacy)
        reference = root/'reference'
        operate(reference, 'seed')
        before = run(a.binary, 'info', reference)
        baseline = root/'baseline'; shutil.copytree(reference, baseline)
        operate(reference, 'promote')
        middle = run(a.binary, 'info', reference)
        operate(reference, 'finish')
        after = run(a.binary, 'info', reference)
        state = json.loads(after)
        assert state['cash_micros'] == 9_150_000 and state['cash_fees_micros'] == 50_000
        assert not state['alarm'] and not state['live_placement_qualified']
        assert sorted(i['inventory_micros'] for i in state['instruments']) == [0,0,0,4_000_000]
        for phase, expected in [('before', before), ('after', middle)]:
            account = root/phase; shutil.copytree(baseline, account)
            operate(account, 'promote', phase+'-automation-commit')
            assert run(a.binary, 'info', account) == expected
            operate(account, 'finish')
            assert run(a.binary, 'info', account) == after
            journal = account/'seg-00000000000000000001.pmj'
            sha = digest(journal)
            operate(account, 'finish')
            assert run(a.binary, 'auto-resimulate', account) == after and digest(journal) == sha
            old = subprocess.run([str(a.legacy_binary), 'info', str(account)], env=env,
                                 capture_output=True, text=True, timeout=30)
            assert old.returncode != 0 and 'Json' in old.stderr, old.stderr
            assert digest(journal) == sha
            report['cases'].append(dict(killed=phase+'-commit', recovered_fok=0 if phase=='before' else 1,
                cash_micros=9_150_000, actual_shares_micros=4_000_000,
                repeated_finish_no_append=True, offline_resimulation_exact=True,
                legacy_refused=True, journal_sha256=sha))
        reference = root/'archive-reference'
        operate(reference, 'archive-seed')
        before = run(a.binary, 'info', reference)
        assert 'budget_taken_instruments' not in before
        baseline = root/'archive-baseline'; shutil.copytree(reference, baseline)
        operate(reference, 'archive')
        after = run(a.binary, 'info', reference)
        assert len(json.loads(after)['automation']['budget_taken_instruments']) == 1
        for phase, expected in [('before', before), ('after', after)]:
            account = root/('archive-'+phase); shutil.copytree(baseline, account)
            operate(account, 'archive', phase+'-history-commit')
            assert run(a.binary, 'info', account) == expected
            operate(account, 'archive')
            assert run(a.binary, 'info', account) == after
            journal = account/'seg-00000000000000000001.pmj'
            sha = digest(journal)
            operate(account, 'archive')
            assert run(a.binary, 'auto-resimulate', account) == after and digest(journal) == sha
            report['cases'].append(dict(killed=phase+'-history-commit', taken_instruments=1,
                repeated_finish_no_append=True, offline_resimulation_exact=True, journal_sha256=sha))
        report['prefix_compatible'] = True
        report['status'] = 'passed'
finally:
    a.output.write_text(json.dumps(report, indent=2)+'\n')
print(json.dumps(report))
