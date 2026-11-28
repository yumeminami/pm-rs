#!/usr/bin/env bash
# Run real engine/mock child processes and kill the engine at durable boundaries.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build -p pm-mock-exchange --locked
cargo test -p pm-engine --features fault-injection --locked --test crash -- --nocapture
