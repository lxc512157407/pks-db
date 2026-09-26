#!/usr/bin/env bash
# 2026-09-26 SET 回归 + pgvector 冒烟的自动等窗（同事 sql-compat 拆分残壳阻塞）。
# 每 5 分钟单包探窗（--features sql-compat），窗开即连跑两笔验证债并落日志。
cd "$(dirname "$0")/.." || exit 1
LOG=target/sqlcompat_window_probe.log
echo "probe start $(date +%H:%M:%S)" > "$LOG"
for i in $(seq 1 36); do   # 最多 3 小时
  if CARGO_BUILD_JOBS=4 cargo check -p pks-sql-compat --features sql-compat >/dev/null 2>&1; then
    echo "WINDOW OPEN at $(date +%H:%M:%S) poll#$i" >> "$LOG"
    echo "== SET regression ==" >> "$LOG"
    CARGO_BUILD_JOBS=4 cargo test -p pks-datafusion --features sql-compat --lib \
      set_session_statements_noop_accepted -- --test-threads=2 >> "$LOG" 2>&1
    echo "set_rc=$?" >> "$LOG"
    echo "== pgvector smoke ==" >> "$LOG"
    SLT_CORPUS_DIR=corpus/pgvector-slt SLT_FILES='bit.slt,cast.slt' CARGO_BUILD_JOBS=4 \
      cargo test --test slt_corpus_runner slt_corpus_sweep >> "$LOG" 2>&1
    echo "pgvector_rc=$?" >> "$LOG"
    echo "DONE $(date +%H:%M:%S)" >> "$LOG"
    exit 0
  fi
  echo "poll#$i still closed $(date +%H:%M:%S)" >> "$LOG"
  sleep 300
done
echo "TIMEOUT 3h window never opened" >> "$LOG"
exit 2
