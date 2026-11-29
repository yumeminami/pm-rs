#!/usr/bin/env python3
"""Seal a copied stopped account; verify replay, old-reader refusal and held repair.

Use the same exact INFO reference and 60-second deadline as unsegmented recovery.
No credentials, live peers, history rewrites or source-account changes are used.
"""
import argparse
import hashlib
import json
import os
import platform
import shutil
import signal
import subprocess
import tempfile
import time
from pathlib import Path


def digest(path):
    value = hashlib.sha256()
    with path.open('rb') as source:
        while block := source.read(65536):
            value.update(block)
    return value.hexdigest()


def files(path):
    return {str(p.relative_to(path)): digest(p) for p in sorted(path.rglob('*'))
            if p.is_file() and p.name != 'LOCK'}


p = argparse.ArgumentParser(description=__doc__)
for name in ['binary', 'previous-binary', 'account', 'reference', 'output']:
    p.add_argument('--' + name, type=Path, required=True)
a = p.parse_args()
if a.output.exists():
    p.error('output directory must be new')
before = files(a.account)
expected = a.reference.read_bytes()
a.output.mkdir(parents=True)
report = dict(platform=platform.platform(), timeout_seconds=60,
              cache='warm filesystem; no concurrent builds or profilers',
              binary_sha256=digest(a.binary), previous_sha256=digest(a.previous_binary),
              reference_sha256=digest(a.reference), source_files=before, runs=[])


def save():
    (a.output / 'results.json').write_text(json.dumps(report, indent=2) + '\n')


def run(label, command, binary=None, success=True, exact=False):
    binary = binary or a.binary
    args = [str(binary.resolve()), command, str(account)]
    if Path('/usr/bin/time').exists():
        args = ['/usr/bin/time', '-l' if platform.system() == 'Darwin' else '-v',
                '-o', str(a.output / (label + '.time')), *args]
    stdout, stderr = a.output / (label + '.json'), a.output / (label + '.stderr')
    with stdout.open('wb') as out, stderr.open('wb') as err:
        start = time.perf_counter()
        child = subprocess.Popen(args, stdout=out, stderr=err, start_new_session=True)
        timed_out = False
        try:
            child.wait(timeout=60)
        except subprocess.TimeoutExpired:
            timed_out = True
        finally:
            if child.poll() is None:
                os.killpg(child.pid, signal.SIGKILL)
                child.wait()
        elapsed = time.perf_counter() - start
    row = dict(label=label, command=command, seconds=elapsed, returncode=child.returncode,
               timeout=timed_out, stdout_sha256=digest(stdout))
    row['matches_reference'] = stdout.read_bytes() == expected if exact else None
    report['runs'].append(row)
    save()
    print(json.dumps(row), flush=True)
    if timed_out or ((child.returncode == 0) != success) or (exact and not row['matches_reference']):
        raise SystemExit('command failed, exceeded deadline, or changed semantic output')
    return json.loads(stdout.read_bytes()) if success else None


with tempfile.TemporaryDirectory(prefix='pm-order-segments-') as directory:
    account = Path(directory) / 'account'
    shutil.copytree(a.account, account)
    stats = run('seal', 'journal-rotate')
    assert stats['segments'] == 2 and not stats['placement_hold']
    chain = files(account)
    assert all(chain[name] == value for name, value in before.items())
    run('info', 'info', exact=True)
    run('resimulate', 'auto-resimulate', exact=True)
    assert files(account) == chain
    run('old-reader', 'info', binary=a.previous_binary, success=False)
    assert files(account) == chain
    active = account / 'seg-00000000000000000002.pmj'
    intact = active.read_bytes()
    with active.open('ab') as out:
        out.write(b'PMJ1')
    damaged = active.read_bytes()
    repaired = run('repair', 'info')
    assert repaired['placement_hold']
    repaired['placement_hold'] = False
    assert repaired == json.loads(expected)
    assert active.read_bytes() == intact
    backups = list((account / 'backup').glob('*.cut-*'))
    assert any(p.read_bytes() == damaged for p in backups if p.is_file())
    stats = run('held-seal', 'journal-rotate')
    assert stats['segments'] == 3 and stats['placement_hold']
    stats = run('held-reopen', 'journal-info')
    assert stats['segments'] == 3 and stats['placement_hold']
    run('held-resimulate', 'auto-resimulate', exact=True)
    final_files = files(account)
    assert all(final_files[name] == value for name, value in before.items())
    report.update(sealed_replay_identical=True, old_reader_refused_without_mutation=True,
                  active_repair_exact_backup=True, hold_survived_rotation=True,
                  final_files=final_files)
assert files(a.account) == before
report['source_unchanged'] = True
save()
