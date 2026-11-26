#!/usr/bin/env bash
# Keep build outputs out of the index. Report every tracked target path and fail.
# Query Git because ignore rules alone cannot detect previously tracked files.
set -euo pipefail
cd "$(dirname "$0")/.."
paths=$(git ls-files -- target)
if [[ -n $paths ]]; then
    printf 'Tracked target paths:\n%s\n' "$paths" >&2
    exit 1
fi
