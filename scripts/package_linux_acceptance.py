#!/usr/bin/env python3
"""Package existing Cargo JSON test artifacts; emit gzip tar to stdout.

The source directory must already contain the reviewed archive plus any declared
patches. No build, download, remote execution or binary stripping occurs here.
Use a pipe with pipefail; the completed stream hash is printed only to stderr.
"""
import argparse
import gzip
import hashlib
import json
from pathlib import Path
import sys
import tarfile


def digest(path):
    value = hashlib.sha256()
    with path.open('rb') as stream:
        for block in iter(lambda: stream.read(1024**2), b''):
            value.update(block)
    return value.hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bundle',type=Path,required=True)
    parser.add_argument('--provenance',type=Path,required=True,
                        help='JSON with source_base_commit, toolchain, and source_changes')
    args = parser.parse_args()
    root = args.bundle.resolve()
    provenance = json.loads(args.provenance.read_text())
    manifest = dict(version=1,canonical_root=str(root),**provenance,programs={},tests={},files={})
    files = set((root/'source').rglob('*'))
    for profile in ['debug','release']:
        manifest['programs'][profile] = {}
        for name in ['pm-engine','pm-recorder','pm-ctl','pm-mock-exchange']:
            binary = root/'target/x86_64-unknown-linux-gnu'/profile/name
            manifest['programs'][profile][name] = str(binary.relative_to(root))
            files.add(binary)
        rows = [json.loads(line) for line in (root/f'tests-{profile}-build.jsonl').read_text().splitlines()
                if line.startswith('{')]
        artifacts = [row for row in rows if row.get('executable') and row.get('profile',{}).get('test')]
        if not artifacts:
            raise RuntimeError('no test artifacts for '+profile)
        tests = []
        for row in artifacts:
            binary = Path(row['executable']).resolve()
            tests.append(dict(package=row['package_id'],target=row['target']['name'],path=str(binary.relative_to(root))))
            files.add(binary)
        manifest['tests'][profile] = sorted(tests,key=lambda item:(item['package'],item['target'],item['path']))
    for path in sorted(files):
        if path.is_symlink() or not path.exists() or root not in path.resolve().parents:
            raise RuntimeError('unsafe or missing bundle entry: '+str(path))
        if path.is_dir():
            continue
        if not path.is_file():
            raise RuntimeError('not a regular bundle entry: '+str(path))
        manifest['files'][str(path.relative_to(root))] = dict(bytes=path.stat().st_size,sha256=digest(path))
    manifest_path = root/'bundle-manifest.json'
    manifest_path.write_text(json.dumps(manifest,indent=2,sort_keys=True)+'\n')
    class Wire:
        def __init__(self):
            self.sha = hashlib.sha256(); self.bytes = 0
        def write(self,data):
            count = sys.stdout.buffer.write(data)
            if count != len(data):
                raise RuntimeError('short archive write')
            self.sha.update(data); self.bytes += count
            return count
        def flush(self):
            sys.stdout.buffer.flush()
    wire = Wire()
    with gzip.GzipFile(fileobj=wire,mode='wb',compresslevel=6,mtime=0) as compressed:
        with tarfile.open(fileobj=compressed,mode='w|') as archive:
            for name in ['bundle-manifest.json',*sorted(manifest['files'])]:
                archive.add(root/name,arcname=name,recursive=False)
    wire.flush()
    print(json.dumps(dict(complete=True,archive_bytes=wire.bytes,archive_sha256=wire.sha.hexdigest(),
        manifest_sha256=digest(manifest_path),files=len(manifest['files']),
        tests={profile:len(items) for profile,items in manifest['tests'].items()})),file=sys.stderr)


if __name__ == '__main__':
    main()
