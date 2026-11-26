#!/usr/bin/env bash
# Compare two benchmark result files (see compare.py).
#
#   ./scripts/bench/compare.sh benches/results/<a>.json benches/results/<b>.json
#   ./scripts/bench/compare.sh latest.json <older>.json
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
exec python3 "$here/compare.py" "$@"
