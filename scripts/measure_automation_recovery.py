#!/usr/bin/env python3
"""Measure offline recovery on copies of a stopped synthetic account journal.

The default 60-second deadline is the cycle acceptance limit. A larger explicit
--timeout is diagnostic only. CPU samples must be taken in separate runs.
"""
import argparse
import hashlib
import json
import math
import os
import platform
import shutil
import signal
import subprocess
import tempfile
import time
from pathlib import Path


def digest(path):
    sha = hashlib.sha256()
    with path.open('rb') as source:
        while block := source.read(1 << 20):
            sha.update(block)
    return sha.hexdigest()


def journals(directory):
    return {str(p.relative_to(directory)): digest(p)
            for p in sorted(directory.glob('*.pmj'))}


p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--binary', type=Path, required=True)
p.add_argument('--account', type=Path, required=True)
p.add_argument('--reference', type=Path, required=True,
               help='Exact INFO stdout from the unchanged reference binary')
p.add_argument('--output', type=Path, required=True, help='New result directory')
p.add_argument('--timeout', type=float, default=60)
a = p.parse_args()
if not math.isfinite(a.timeout) or a.timeout <= 0 or a.output.exists():
    p.error('positive timeout and a new output directory required')
before = journals(a.account)
if not before:
    p.error('account has no PMJ files')
expected = digest(a.reference)
a.output.mkdir(parents=True)
report = dict(platform=platform.platform(), binary_sha256=digest(a.binary),
              journals=before, reference_sha256=expected, timeout_seconds=a.timeout,
              cache='warm filesystem; no concurrent builds or profilers', runs=[])
for command in ['info', 'auto-resimulate']:
    with tempfile.TemporaryDirectory(prefix='pm-recovery-measure-') as directory:
        account = Path(directory)/'account'
        shutil.copytree(a.account, account)
        prefix = a.output/command
        args = [str(a.binary.resolve()), command, str(account)]
        if Path('/usr/bin/time').exists():
            args = ['/usr/bin/time', '-l' if platform.system() == 'Darwin' else '-v',
                    '-o', str(prefix)+'.time', *args]
        with Path(str(prefix)+'.json').open('wb') as stdout, \
                Path(str(prefix)+'.stderr').open('wb') as stderr:
            start = time.perf_counter()
            process = subprocess.Popen(args, stdout=stdout, stderr=stderr, start_new_session=True)
            timed_out = False
            try:
                process.wait(timeout=a.timeout)
            except subprocess.TimeoutExpired:
                timed_out = True
            finally:
                if process.poll() is None:
                    os.killpg(process.pid, signal.SIGKILL)
                    process.wait()
            elapsed = time.perf_counter()-start
        row = dict(command=command, seconds=elapsed, timeout=timed_out,
                   returncode=process.returncode, journal_unchanged=journals(account) == before,
                   stdout_sha256=digest(Path(str(prefix)+'.json')))
        row['matches_reference'] = row['stdout_sha256'] == expected
        report['runs'].append(row)
        (a.output/'results.json').write_text(json.dumps(report, indent=2)+'\n')
        print(json.dumps(row), flush=True)
        if timed_out or process.returncode or not row['journal_unchanged'] or not row['matches_reference']:
            raise SystemExit('recovery failed, exceeded its deadline, or differed from the reference')
if journals(a.account) != before:
    raise SystemExit('source journal changed during measurement')
