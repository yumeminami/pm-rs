#!/usr/bin/env bash
# Sequential: timing-sensitive process checks never run alongside Cargo jobs.
set -euo pipefail
cd "$(dirname "$0")/.."
reports=$(mktemp -d)
trap 'rm -rf "$reports"' EXIT
cargo clippy -p pm-recorder -p pm-feeds -p pm-journal --all-targets --all-features --locked -- -D warnings
for profile in debug release; do
    flags=()
    if [[ $profile == release ]]; then flags+=(--release); fi
    cargo test -p pm-recorder -p pm-feeds -p pm-journal --all-features --locked "${flags[@]}"
    cargo build -p pm-recorder --features capture --locked "${flags[@]}"
    python3 scripts/smoke_recorder.py --binary "target/$profile/pm-recorder" --output "$reports/$profile.json"
done
cargo clippy -p pm-recorder --all-targets --locked -- -D warnings
scripts/check_layers.sh
scripts/dep_count.sh
if [[ -n ${PM_RECORDER_EVIDENCE_DIR:-} ]]; then
    mkdir -p "$PM_RECORDER_EVIDENCE_DIR"
    cp "$reports/debug.json" "$reports/release.json" "$PM_RECORDER_EVIDENCE_DIR/"
fi
echo 'ci_recorder.sh: passed (loopback feeds, no FVM qualification)'
