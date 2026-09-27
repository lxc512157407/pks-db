#!/usr/bin/env bash
# 2026-09-26 rls 杀手修复（scope async 空转 bug）后的等窗验证。
cd "$(dirname "$0")/.." || exit 1
LOG=target/rls_window_probe.log
echo "probe start $(date +%H:%M:%S)" > "$LOG"
for i in $(seq 1 24); do
  if CARGO_BUILD_JOBS=4 cargo test -p pks-auth --lib killer_is_rls_active -- --test-threads=2 >> "$LOG" 2>&1; then
    echo "RLS-KILLER GREEN at $(date +%H:%M:%S) poll#$i" >> "$LOG"
    exit 0
  fi
  echo "poll#$i still red $(date +%H:%M:%S)" >> "$LOG"
  sleep 300
done
echo "TIMEOUT 2h" >> "$LOG"
exit 2
