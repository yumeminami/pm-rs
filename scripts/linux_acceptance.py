#!/usr/bin/env python3
"""Run a verified, cross-compiled bundle on native Linux without trading authority.

The caller supplies an isolated unprivileged process/supervisor. Each child is
bounded, commands are serial, and failed work leaves an inspectable result prefix.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import signal
import subprocess
import sys
import time


def digest(path):
    value = hashlib.sha256()
    with path.open('rb') as stream:
        for block in iter(lambda: stream.read(1024**2), b''):
            value.update(block)
    return value.hexdigest()


def check(condition, reason):
    if not condition:
        raise RuntimeError(reason)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bundle',type=Path,required=True)
    parser.add_argument('--output',type=Path,required=True)
    parser.add_argument('--profiles',nargs='+',choices=['debug','release'],default=['debug','release'])
    args = parser.parse_args()
    root = args.bundle.resolve(); output = args.output.resolve(); source = root/'source'
    check(sys.platform == 'linux' and platform.machine() == 'x86_64', 'native x86_64 Linux required')
    check(os.getuid() != 0, 'run acceptance as an unprivileged user')
    manifest = json.loads((root/'bundle-manifest.json').read_text())
    check(str(root) == manifest['canonical_root'], 'compiled test path mismatch')
    def path(name):
        value = root/name
        check(value.is_file() and not value.is_symlink() and root in value.resolve().parents, 'bundle path/file type')
        return value
    def verify():
        for name,item in manifest['files'].items():
            value = path(name)
            check(value.stat().st_size == item['bytes'] and digest(value) == item['sha256'], 'bundle hash mismatch: '+name)
    verify()
    output.mkdir(mode=0o700,parents=True,exist_ok=False)
    environment = dict(os.environ, PYTHONDONTWRITEBYTECODE='1')
    for key in ['CREDENTIALS_DIRECTORY','PM_ENGINE_PAUSE_AT','PM_ENGINE_FAULT_AT','PM_MOCK_TRACE_CHILD']:
        environment.pop(key,None)
    summary = dict(version=1,complete=False,passed=False,source_base_commit=manifest['source_base_commit'],
        bundle_manifest_sha256=digest(root/'bundle-manifest.json'),system=platform.platform(),
        python=sys.version,uid=os.getuid(),profiles=args.profiles,checks=[],rust_tests={},
        real_orders=False,real_reference_access=False,fvm_qualified=False)
    def save():
        temporary = output/'summary.tmp'
        temporary.write_text(json.dumps(summary,indent=2)+'\n')
        temporary.replace(output/'summary.json')
    def run(label, command, timeout=180):
        check(re.fullmatch(r'[a-zA-Z0-9_-]+',label) is not None, 'check name')
        item = dict(name=label,command=list(map(str,command)),started_unix=time.time(),complete=False)
        summary['checks'].append(item);save()
        with (output/(label+'.stdout')).open('wb') as stdout, (output/(label+'.stderr')).open('wb') as stderr:
            child = subprocess.Popen(item['command'],cwd=source,env=environment,stdout=stdout,stderr=stderr,start_new_session=True)
            item['pid'] = child.pid;save()
            try:
                code = child.wait(timeout=timeout)
            except subprocess.TimeoutExpired:
                os.killpg(child.pid,signal.SIGKILL)
                child.wait(timeout=10)
                item.update(complete=True,timed_out=True,elapsed_seconds=time.time()-item['started_unix'])
                save();raise RuntimeError('acceptance timeout: '+label)
        item.update(complete=True,exit_code=code,elapsed_seconds=time.time()-item['started_unix'])
        save();check(code == 0,'acceptance failed: '+label)
        return output/(label+'.stdout')
    def program(profile,name):
        value = path(manifest['programs'][profile][name])
        with value.open('rb') as stream: header = stream.read(20)
        check(header[:6] == b'\x7fELF\x02\x01' and header[18:20] == b'\x3e\x00','wrong ELF architecture')
        return value
    started = time.monotonic()
    try:
        run('projection-tests',[sys.executable,'scripts/test_capture_projection.py'])
        expected = json.loads((source/'fixtures/capture-replay/expected.json').read_text())
        for profile in args.profiles:
            run('frozen-'+profile,[sys.executable,'scripts/replay_capture.py','fixtures/capture-replay/capture',
                '--parameters','fixtures/capture-replay/parameters.json','--output',output/('frozen-'+profile),
                '--recorder',program(profile,'pm-recorder'),'--engine',program(profile,'pm-engine'),'--diagnostic'])
            actual = json.loads((output/('frozen-'+profile)/'result.json').read_text())
            check(actual['state_sha256'] == expected['state_sha256'] and actual['counts'] == expected['counts'], 'frozen cross-platform drift')
        for profile in args.profiles:
            totals = dict(passed=0,failed=0,ignored=0,executables=0,doctests_run=False)
            summary['rust_tests'][profile] = totals
            for index,test in enumerate(manifest['tests'][profile]):
                label = f'rust-{profile}-{index:02d}-{test["target"]}'
                log = run(label,[path(test['path']),'--test-threads=1'],timeout=900)
                matches = re.findall(r'test result: ok\. (\d+) passed; (\d+) failed; (\d+) ignored;',log.read_text())
                # A traced subprocess harness writes its own summary directly to
                # stdout. The containing harness always writes the final summary.
                check(bool(matches), 'missing Rust completion: '+label)
                for offset,key in enumerate(['passed','failed','ignored']): totals[key] += int(matches[-1][offset])
                totals['executables'] += 1;save()
        for profile in args.profiles:
            engine,recorder = program(profile,'pm-engine'),program(profile,'pm-recorder')
            run('runtime-'+profile,[sys.executable,'scripts/smoke_runtime.py','--binary',engine])
            run('recorder-'+profile,[sys.executable,'scripts/smoke_recorder.py','--binary',recorder,'--output',output/('recorder-'+profile+'.json')])
            for scenario in ['parameters','budget']:
                run('paired-'+scenario+'-'+profile,[sys.executable,'scripts/smoke_paired_stream.py','--'+scenario,
                    '--binary',engine,'--offline-binary',engine,'--output',output/('paired-'+scenario+'-'+profile+'.json')])
            run('paired-crash-'+profile,[sys.executable,'scripts/smoke_paired_stream.py','--parameters','--crash',
                '--binary',engine,'--offline-binary',engine,'--output',output/('paired-crash-'+profile+'.json')])
        commands = [sys.executable,'scripts/smoke_capture_replay.py','--recorder',program(args.profiles[-1],'pm-recorder'),
            '--output',output/'live-loopback']
        for profile in args.profiles: commands.extend(['--engine',program(profile,'pm-engine')])
        run('capture-replay',commands,timeout=240)
        verify()
        summary.update(complete=True,passed=True,bundle_unchanged=True)
    except Exception as error:
        summary.update(complete=True,passed=False,error=str(error))
        raise
    finally:
        summary['elapsed_seconds'] = time.monotonic()-started
        save()
    print(json.dumps(summary))


if __name__ == '__main__':
    main()
