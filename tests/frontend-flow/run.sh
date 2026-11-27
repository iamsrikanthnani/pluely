#!/usr/bin/env bash
# Frontend flow tests: ordering, cancellation, carry-over and stale-capture handling of Auto-detect,
# run against the real React hook with a faked Tauri backend. Needs Google Chrome and `npm install`.
set -euo pipefail
cd "$(dirname "$0")/../.."
npx vite --port 1420 --strictPort > /tmp/pluely-vite-test.log 2>&1 &
VITE=$!
trap 'kill $VITE 2>/dev/null || true' EXIT
for i in $(seq 1 30); do curl -sf -o /dev/null http://localhost:1420/ && break; sleep 1; done
python3 -I tests/frontend-flow/scenarios.py
