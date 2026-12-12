#!/bin/sh
# QA run: core tests, release build, then the headless QA runner (ENGINE-SPEC [qa]).
#   tools/qa.sh quick|full|accept      (accept stores new view references and perf baselines)
set -u
mode="${1:-quick}"
cd "$(dirname "$0")/.." || exit 1
command -v cargo >/dev/null 2>&1 || PATH="$PATH:$HOME/.cargo/bin"
fail=0
if [ "$mode" != "accept" ]; then
  echo "== core tests"
  out="$(cargo test -p smokesteel_core --release 2>&1)" || fail=1
  printf '%s\n' "$out" | grep -E "^test result|FAILED|panicked"
fi
echo "== release build"
cargo build -p smokesteel_app --release 2>&1 | grep -E "^(warning|error)" && fail=1
mkdir -p dist && cp target/release/smokesteel.exe target/release/smokesteel.pdb dist/ 2>/dev/null
echo "== qa $mode"
QA_DATE="$(date +%Y-%m-%d)" ./target/release/smokesteel --qa "$mode" || fail=1
[ "$fail" = 0 ] && echo "QA PASSED" || echo "QA FAILED"
exit $fail
