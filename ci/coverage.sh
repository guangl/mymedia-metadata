#!/usr/bin/env bash
set -euo pipefail

target="${CARGO_TARGET_DIR:-$PWD/target}"
standalone="$target/standalone"
if [[ ${1:-all} == all || ${1:-all} == build ]]; then
  cargo build --locked --bin mymedia-metadata --target-dir "$standalone"
fi

# Keep the coverage compiler and tooling separate from the stable image build.
toolchain=nightly-2026-12-20
if ! rustc_path=$(rustup which --toolchain "$toolchain" rustc); then
  echo "缺少覆盖率工具链。请执行 rustup toolchain install $toolchain --profile minimal --component llvm-tools-preview" >&2
  exit 1
fi
export RUSTC="$rustc_path"
export RUSTDOC="$(rustup which --toolchain "$toolchain" rustdoc)"
export PATH="$(dirname "$RUSTC"):$PATH"

export CARGO_TARGET_DIR="$target/instrumented"
mkdir -p coverage
variables=$(cargo llvm-cov show-env --branch --sh)
eval "$variables"

build_tests() {
  rm -f coverage/{llvm.json,llvm.lcov,tests.log,targets.jsonl}
  if [[ -d "$CARGO_TARGET_DIR" ]]; then
    cargo llvm-cov clean --workspace
  fi
  # Compile the library once. The test executable includes the actual server
  # entry point and runs it in a child process for the HTTP contract suite.
  cargo test --locked -p metadata-providers --lib --features service-tests --no-run --message-format=json-render-diagnostics > coverage/targets.jsonl
}

run_tests() {
  unset MYMEDIA_FIXTURE_PORT MYMEDIA_TEST_SERVE MYMEDIA_TEST_LOG_HOST
  local providers
  providers=$(jq -ers '
    [.[] | select(.reason == "compiler-artifact" and .profile.test
      and .target.name == "metadata_providers" and .executable) | .executable]
    | unique | if length == 1 then .[0] else error("expected provider test executable") end
  ' coverage/targets.jsonl)
  "$providers" --show-output | tee coverage/tests.log
  PYTHONOPTIMIZE=0 python3 tests/portable.py --harness "$providers" | tee -a coverage/tests.log
  PYTHONOPTIMIZE=0 python3 tests/contract.py "$standalone/debug/mymedia-metadata"
  PYTHONOPTIMIZE=0 python3 tests/contract.py --harness "$providers" | tee -a coverage/tests.log
}

report() {
  cargo llvm-cov report -p metadata-providers -p mymedia-metadata --lcov --output-path coverage/llvm.lcov \
    --ignore-filename-regex '/tests/'
  cargo llvm-cov report -p metadata-providers -p mymedia-metadata --json --output-path coverage/llvm.json \
    --ignore-filename-regex '/tests/'
}

case "${1:-all}" in
  build) build_tests ;;
  run) run_tests ;;
  report) report ;;
  all) python3 -m unittest discover -s tests -p test_check_coverage.py; build_tests; run_tests; report; python3 ci/check_coverage.py ;;
  *) echo '请选择 build、run、report，或不传参数执行全部检查。' >&2; exit 1 ;;
esac
