#!/usr/bin/env bash
# Run from any directory to collect and verify Linux durability evidence.
set -euo pipefail
cd "$(dirname "$0")/.."
if ! command -v strace >/dev/null; then
    echo 'SKIP trace_mock_fsync: strace missing' >&2
    exit 0
fi
if [[ $# == 0 ]]; then
    exec cargo test -p pm-mock-exchange --test venue trace_mock_fsync -- --exact --nocapture
fi
trace=$(mktemp)
trap 'rm -f "$trace"' EXIT
PM_MOCK_TRACE_CHILD=1 strace -f -y -s 512 -e trace=openat,write,fsync,fdatasync,rename,sendto,accept4 \
    -o "$trace" "$1" trace_mock_fsync --exact --nocapture
python3 - "$trace" <<'PY'
import re
import sys
from pathlib import Path

# The driver and mock are both traced. Follow the PID writing each ATTEMPT.
events = []
active = None
for line in Path(sys.argv[1]).read_text().splitlines():
    pid, call = line.split(maxsplit=1)
    if re.match(r'write\(\d+<[^>]+/request-log\.txt>, "ATTEMPT', call):
        active = pid
        events.append("ATT")
    elif pid == active:
        if re.match(r'write\(\d+<[^>]+/request-log\.txt>, "OUTCOME', call):
            events.append("OUT")
        elif re.match(r"f(?:data)?sync\(\d+<[^>]+/request-log\.txt>\)\s+= 0", call):
            events.append("FLOG")
        elif re.match(rf"write\(\d+<[^>]+/snapshot\.{pid}\.tmp>,", call):
            events.append("WTMP")
        elif re.match(rf"f(?:data)?sync\(\d+<[^>]+/snapshot\.{pid}\.tmp>\)\s+= 0", call):
            events.append("FTMP")
        elif re.match(rf'rename\("(.+)/snapshot\.{pid}\.tmp", "\1/snapshot"\)\s+= 0', call):
            events.append("REN")
        elif re.match(r"f(?:data)?sync\(\d+<[^>]+/[^/>]*trace-fsync[^/>]*>\)\s+= 0", call):
            events.append("FDIR")
        elif call.startswith("sendto("):
            events.append("SEND")
            active = None
snapshot = ["WTMP", "FTMP", "REN", "FDIR"]
expected = ["ATT", "FLOG"] + 2 * snapshot + ["OUT", "FLOG", "SEND"]
expected += ["ATT", "FLOG"] + snapshot + ["OUT", "FLOG", "SEND"]
if events != expected:
    raise SystemExit(f"unexpected durability trace {events}; expected {expected}")
print(" ".join(events))
PY
