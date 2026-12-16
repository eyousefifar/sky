#!/usr/bin/env bash
# Quality gate: docs, format, lint, unit/integration tests, deterministic evals.
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ -f "$HOME/.local/sky-sysroot/env.sh" ]]; then
  # shellcheck disable=SC1091
  source "$HOME/.local/sky-sysroot/env.sh"
fi
scripts/check-docs.sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test -p sky-app --features test-support
cargo run -q -p sky-eval -- commands > eval/results/commands.json
cargo run -q -p sky-eval -- injection > eval/results/injection.json
cargo run -q -p sky-eval -- voice > eval/results/voice_fast_path.json
cargo run -q -p sky-eval -- label --iterations 20 > eval/results/overlay_label.json
cargo run -q -p sky-eval -- tasks > eval/results/tasks.json
