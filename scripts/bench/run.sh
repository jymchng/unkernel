#!/usr/bin/env bash
# Run the native-runtime benchmark harness.
#
#   ./scripts/bench/run.sh                  full run -> rust/unkernel-wasmer/benches/results/
#   ./scripts/bench/run.sh --quick          1 sample per workload (smoke test)
#   ./scripts/bench/run.sh --only switch    one workload family
#   ./scripts/bench/run.sh --help           all flags
#
# Everything after the script name is passed to the harness unchanged.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
crate="$repo/rust/unkernel-wasmer"

kernel="${UNKERNEL_KERNEL:-$repo/vendor/build/bundle/unkernel.wasm}"
if [[ ! -f "$kernel" ]]; then
    echo "warning: kernel bundle not found at $kernel" >&2
    echo "         boot/memory workloads will be recorded with an error; build the bundle first" >&2
fi

cd "$crate"
exec cargo run --release --bin unkernel-bench -- --kernel "$kernel" "$@"
