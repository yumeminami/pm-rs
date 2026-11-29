#!/usr/bin/env python3
"""Compare offline auto-cut recovery on copies of a stopped synthetic account.

Both binaries must preserve the same full backup, placement hold and exact
INFO/resimulation output. No network command or source-account mutation occurs.
Each child keeps the unchanged 60-second recovery deadline.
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


def digest(path, suffix=b''):
    sha = hashlib.sha256()
    with path.open('rb') as source:
        while block := source.read(1 << 20):
            sha.update(block)
    sha.update(suffix)
    return sha.hexdigest()


def files(directory):
    return {str(p.relative_to(directory)): digest(p)
            for p in sorted(directory.rglob('*')) if p.is_file()}


def run(binary, command, account, prefix):
    args = [str(binary.resolve()), command, str(account)]
    if Path('/usr/bin/time').exists():
        args = ['/usr/bin/time', '-l' if platform.system() == 'Darwin' else '-v',
                '-o', str(prefix)+'.time', *args]
    start = time.perf_counter()
    with Path(str(prefix)+'.json').open('wb') as stdout, \
            Path(str(prefix)+'.stderr').open('wb') as stderr:
        process = subprocess.Popen(args, stdout=stdout, stderr=stderr, start_new_session=True)
        timed_out = False
        try:
            process.wait(timeout=60)
        except subprocess.TimeoutExpired:
            timed_out = True
        finally:
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
    row = dict(command=command, seconds=time.perf_counter()-start, timeout=timed_out,
               returncode=process.returncode, stdout_sha256=digest(Path(str(prefix)+'.json')))
    print(json.dumps(row), flush=True)
    if timed_out or process.returncode:
        raise SystemExit('repair failed or exceeded its deadline')
    view = json.loads(Path(str(prefix)+'.json').read_text())
    if command == 'info' and (view['placement_hold'] is not True or view['alarm'] is not True):
        raise SystemExit('automatic cut did not retain placement hold')
    return row


p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--binary', type=Path, required=True)
p.add_argument('--reference-binary', type=Path, required=True)
p.add_argument('--account', type=Path, required=True)
p.add_argument('--output', type=Path, required=True, help='New result directory')
a = p.parse_args()
segments = list(a.account.glob('*.pmj'))
if len(segments) != 1 or (a.account/'backup').exists() or a.output.exists():
    p.error('clean single-segment synthetic account and new output directory required')
source = files(a.account)
segment = segments[0]
suffix = b'PMJ1'
expected_backup = digest(segment, suffix)
a.output.mkdir(parents=True)
report = dict(platform=platform.platform(), timeout_seconds=60, synthetic=True,
              source=source, suffix_hex=suffix.hex(), backup_sha256=expected_backup, runs=[])
reference = None
for name, binary in [('reference', a.reference_binary), ('candidate', a.binary)]:
    with tempfile.TemporaryDirectory(prefix='pm-repair-measure-') as temporary:
        account = Path(temporary)/'account'
        shutil.copytree(a.account, account)
        journal = account/segment.name
        with journal.open('ab') as output:
            output.write(suffix)
            output.flush()
            os.fsync(output.fileno())
        row = dict(name=name, binary_sha256=digest(binary), runs=[])
        row['runs'].append(run(binary, 'info', account, a.output/(name+'-info')))
        if digest(journal) != source[segment.name]:
            raise SystemExit('repair did not preserve the complete original prefix')
        backups = files(account/'backup')
        notes = list((account/'backup').glob('*.note'))
        if len(notes) != 1 or digest(notes[0].with_suffix('')) != expected_backup:
            raise SystemExit('backup differs from the original complete damaged file')
        # Derive the sidecar without changing a cut-generation suffix.
        inventory = Path(str(notes[0].with_suffix(''))+'.inventory')
        inventory.unlink()
        row['runs'].append(run(binary, 'info', account,
                               a.output/(name+'-inventory-upgrade')))
        # Existing auto-resimulate output is the semantic account projection;
        # it omits the operational placement hold. Check that hold with INFO and
        # compare each command only with the same command from the old binary.
        row['runs'].append(run(binary, 'auto-resimulate', account,
                               a.output/(name+'-resimulate')))
        if files(account/'backup') != backups or digest(journal) != source[segment.name]:
            raise SystemExit('inventory upgrade changed backup, hold or recovered journal')
        output_hashes = [run['stdout_sha256'] for run in row['runs']]
        if output_hashes[0] != output_hashes[1]:
            raise SystemExit('inventory upgrade changed recovered state')
        identity = (output_hashes, backups)
        if reference is None:
            reference = identity
        elif identity != reference:
            raise SystemExit('candidate differs from reference state or durable evidence')
        row.update(backup_files=backups, journal_matches_original=True,
                   inventory_upgrade_exact=True, placement_held=True)
        report['runs'].append(row)
        (a.output/'results.json').write_text(json.dumps(report, indent=2)+'\n')
if files(a.account) != source:
    raise SystemExit('source account changed during measurement')
