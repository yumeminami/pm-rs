#!/usr/bin/env python3
"""Kill real owners on either side of request, result and money publication."""
import argparse
import hashlib
import json
import os
import selectors
import shutil
import signal
import subprocess
import tempfile
import time
from pathlib import Path

p = argparse.ArgumentParser(description=__doc__)
for name in ('binary', 'tests', 'legacy-binary', 'output'):
    p.add_argument('--'+name, type=Path, required=True)
a = p.parse_args()
for name in ('binary', 'tests', 'legacy_binary', 'output'):
    setattr(a, name, getattr(a, name).resolve())
if a.output.exists(): p.error('output must be new')
a.output.parent.mkdir(parents=True, exist_ok=True)
env = dict(os.environ, PYTHONDONTWRITEBYTECODE='1')
for key in ('PM_ENGINE_PAUSE_AT', 'CREDENTIALS_DIRECTORY', 'RUST_TEST_THREADS'):
    env.pop(key, None)
fixture = 'engine::automation_commands::tests::redemption_tests::redemption_work_process_fixture'

def digest(path): return hashlib.sha256(path.read_bytes()).hexdigest()

def run(binary, *args, extra=None):
    result = subprocess.run([str(binary), *map(str, args)], env=dict(env, **(extra or {})),
                            capture_output=True, text=True, timeout=30)
    assert result.returncode == 0, (args, result.stdout, result.stderr)
    return result.stdout

def snapshot(path):
    text = run(a.binary, 'info', path)
    state = json.loads(text)
    assert state['cash_fees_micros'] == 4000 and not state['live_placement_qualified']
    assert not state['financial_pending']
    return text

def operate(path, mode, hook=None):
    extra = dict(PM_REDEMPTION_WORK_DIR=str(path), PM_REDEMPTION_WORK_MODE=mode)
    args = ['--exact', fixture, '--ignored', '--nocapture', '--test-threads=1']
    if hook is None:
        run(a.tests, *args, extra=extra)
        return
    with tempfile.TemporaryFile() as stderr:
        proc = subprocess.Popen([str(a.tests), *args], env=dict(env, **extra, PM_ENGINE_PAUSE_AT=hook),
                                stdout=subprocess.PIPE, stderr=stderr, start_new_session=True)
        try:
            os.set_blocking(proc.stdout.fileno(), False)
            with selectors.DefaultSelector() as select:
                select.register(proc.stdout, selectors.EVENT_READ)
                output = bytearray()
                marker = f'CHECKPOINT {hook}\n'.encode()
                deadline = time.monotonic()+25
                while marker not in output and time.monotonic() < deadline:
                    if not select.select(.5): continue
                    try: chunk = os.read(proc.stdout.fileno(), 65536)
                    except BlockingIOError: continue
                    if not chunk: break
                    output.extend(chunk)
                    assert len(output) < 65536
                stderr.seek(0)
                assert marker in output, (mode, hook, proc.poll(), bytes(output), stderr.read())
            os.killpg(proc.pid, signal.SIGKILL)
            assert proc.wait(5) == -signal.SIGKILL
        finally:
            if proc.poll() is None:
                os.killpg(proc.pid, signal.SIGKILL); proc.wait(5)
            proc.stdout.close()

report = dict(status='failed', binary_sha256=digest(a.binary), tests_sha256=digest(a.tests),
              legacy_sha256=digest(a.legacy_binary), real_sigkill=True,
              submitted_transactions=0, cases=[])
try:
    with tempfile.TemporaryDirectory(prefix='pm-redemption-work-crash-') as directory:
        root = Path(directory)
        reference = root/'reference'
        operate(reference, 'seed')
        assert run(a.legacy_binary, 'info', reference) == snapshot(reference)
        report['pre_work_reader_compatible'] = True
        operate(reference, 'resolve')
        for mode in ('request', 'result', 'money'):
            before = snapshot(reference)
            baseline = root/(mode+'-baseline')
            shutil.copytree(reference, baseline)
            operate(reference, mode)
            after = snapshot(reference)
            state = json.loads(after)
            assert state['cash_micros'] == (10_462_666 if mode == 'money' else 6_796_000)
            assert state['redemption_work'][0]['status'] == {
                'request':'requested', 'result':'receipt_pending', 'money':'confirmed'}[mode]
            suffix = 'redemption-commit' if mode == 'money' else 'redemption-work-commit'
            for phase, expected in [('before', before), ('after', after)]:
                path = root/(mode+'-'+phase)
                shutil.copytree(baseline, path)
                operate(path, mode, phase+'-'+suffix)
                assert snapshot(path) == expected, (mode, phase, 'wrong committed prefix')
                operate(path, mode)
                assert snapshot(path) == after
                journal = path/'seg-00000000000000000001.pmj'
                sha = digest(journal)
                operate(path, mode)
                assert snapshot(path) == after and digest(journal) == sha
                assert run(a.binary, 'auto-resimulate', path) == after and digest(journal) == sha
                old = subprocess.run([str(a.legacy_binary), 'info', str(path)], env=env,
                                     capture_output=True, text=True, timeout=30)
                assert old.returncode != 0 and any(reason in old.stderr for reason in ('Json', 'automation cycle discovery only'))
                report['cases'].append(dict(operation=mode, killed=phase+'-commit',
                    recovered_cash_micros=json.loads(expected)['cash_micros'],
                    completed_cash_micros=state['cash_micros'], repeat_no_append=True,
                    offline_replay_exact=True, legacy_refused=True, legacy_error=old.stderr.strip(), journal_sha256=sha))
                print(mode+' '+phase+': durable prefix and exactly-once replay passed', flush=True)
    report['status'] = 'passed'
finally:
    a.output.write_text(json.dumps(report, indent=2)+'\n')
