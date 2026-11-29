#!/usr/bin/env python3
"""Bounded real public-book capture. Explicit opt-in; never run by CI or use keys."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
import platform
from pathlib import Path
import shutil
import subprocess
import sys
import time

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('--binary', type=Path, default=Path('target/release/pm-recorder'))
parser.add_argument('--output', type=Path, required=True, help='new artifact directory')
parser.add_argument('--seconds', type=int, default=330)
parser.add_argument('--max-bytes', type=int, default=1024*1024*1024)
parser.add_argument('--proxy', help='existing numeric-loopback HTTP CONNECT proxy')
args = parser.parse_args()
if not 1 <= args.seconds <= 86400 or not 16*1024*1024 <= args.max_bytes <= 8*1024*1024*1024:
    parser.error('duration or byte bound')
repo = Path(__file__).resolve().parents[1]
root = args.output.resolve()
root.mkdir(mode=0o700, parents=True)
binary = root/'pm-recorder'
shutil.copyfile(args.binary.resolve(), binary)
binary.chmod(0o700)

def digest(path):
    h = hashlib.sha256()
    with path.open('rb') as file:
        while block := file.read(1024*1024):
            h.update(block)
    return h.hexdigest()

config = json.loads((repo/'examples/recorder-books.json').read_text())
config.update(duration_seconds=args.seconds, max_bytes=args.max_bytes)
if args.proxy:
    config.update(market_proxy=args.proxy, lifecycle_proxy=args.proxy)
(root/'config.json').write_text(json.dumps(config, indent=2)+'\n')
subprocess.run([str(binary), 'check-config', str(root/'config.json')], check=True, timeout=10)
files = sorted(p for p in (repo/'crates').rglob('*') if p.is_file() and (p.suffix == '.rs' or p.name == 'Cargo.toml'))
files += [repo/'Cargo.toml', repo/'Cargo.lock']
hashes = {str(p.relative_to(repo)): digest(p) for p in files}
provenance = dict(binary_sha256=digest(binary), binary_path=str(binary),
    repo_base_commit=subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=repo, text=True).strip(),
    repo_source_files_at_run=hashes,
    repo_source_manifest_sha256=hashlib.sha256(json.dumps(hashes, sort_keys=True).encode()).hexdigest(),
    source_note='Repository snapshot at invocation; caller must bind its supplied binary to the build.',
    started_at=datetime.now(timezone.utc).isoformat(), platform=platform.platform(), machine=platform.machine(),
    python=sys.version, real_orders=False, reference_mode='books_only')
(root/'provenance.json').write_text(json.dumps(provenance, indent=2)+'\n')
started = time.monotonic()
samples = []
timed_out = False
with (root/'stdout.json').open('w') as out, (root/'stderr.log').open('w') as err:
    process = subprocess.Popen([str(binary), 'record', str(root/'capture'), str(root/'config.json')], stdout=out, stderr=err)
    print(json.dumps({'capture': str(root), 'pid': process.pid}), flush=True)
    try:
        while process.poll() is None:
            elapsed = time.monotonic()-started
            if elapsed > args.seconds+120:
                timed_out = True
                process.kill()
                process.wait()
                break
            rss = subprocess.run(['ps', '-o', 'rss=', '-p', str(process.pid)], capture_output=True, text=True, timeout=5).stdout.strip()
            if rss:
                samples.append(dict(elapsed_s=round(elapsed, 3), rss_kib=int(rss)))
            time.sleep(5)
    finally:
        if process.poll() is None:
            process.kill()
            process.wait(timeout=10)
result = dict(exit_code=process.returncode, elapsed_s=round(time.monotonic()-started, 3), watchdog_expired=timed_out,
    rss_samples=samples, max_sampled_rss_kib=max((s['rss_kib'] for s in samples), default=0), sample_interval_seconds=5)
(root/'process.json').write_text(json.dumps(result, indent=2)+'\n')
manifest = {str(p.relative_to(root)): dict(bytes=p.stat().st_size, sha256=digest(p))
            for p in sorted(root.rglob('*')) if p.is_file()}
(root/'manifest.json').write_text(json.dumps(manifest, indent=2)+'\n')
print(json.dumps({k:v for k,v in result.items() if k != 'rss_samples'}))
raise SystemExit(0 if process.returncode == 0 and not timed_out else 1)
