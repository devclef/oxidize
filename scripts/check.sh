#!/usr/bin/env bash
# One entry point for "is this change OK?": the Crew Task Runner runs it after
# every agent step (taskrunner.test_command), and agents' work must pass it.
# Mirrors the CI jobs that gate a PR (fmt, clippy, tests, frontend tests) plus
# the agent-loop self checks. Owner-only file: agents must not edit it.
set -euo pipefail
cd "$(dirname "$0")/.."
export PYTHONDONTWRITEBYTECODE=1

step() { echo; echo "==> $*"; }

step "agent files match .github/agents.json"
python3 tools/agents/generate_agents.py --check

step "agent-loop tests"
python3 -m unittest discover -s tools/dispatcher/tests -q

step "cargo fmt --check"
cargo fmt --all -- --check

step "cargo clippy"
cargo clippy --locked --all-targets -q -- -D warnings

step "cargo test"
cargo test --locked -q

if [[ ! -d node_modules ]] || [[ package-lock.json -nt node_modules ]]; then
  step "npm ci"
  npm ci --no-audit --no-fund
fi
step "npm test"
npx vitest run

echo
echo "All checks passed."
