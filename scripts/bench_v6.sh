#!/usr/bin/env bash
# v6：sqlite-slt 15 块全量复跑（2026-10-10 晚，漂移空表根修后）。
# 背景：e38aaf32d（内存 compact shadow 原子换入）消灭 §9.3.11 漂移空表
# 缺陷；红绿对照验证（slt_good_26：旧 binary 2/2 复现 vs 新 3/3 全净）
# 通过——§9.3.11 登记的"修复后 v6 复跑"前提成立。本轮单一 binary
# （4ef5772）全新账本，跑完与 v5 对拍量化漂移伪影清除量。
# v5 旧账已归档 target/archive-v5-sqlite-run-20261010/。
set -u
REPO=/f/datachain/pks-db
cd "$REPO"
LOG="$REPO/target/bench_v6_runner.log"
: > "$LOG"
echo "===== bench_v6 start $(date) =====" | tee -a "$LOG"

BIN=${SLT_BIN:-$(ls -t /f/datachain/pks-iso-target/debug/deps/slt_corpus_runner-*.exe | head -1)}
BT=$(ls --time-style=full-iso -l "$BIN" | awk '{print $6, $7}')
echo "$(date) | BIN=$BIN (built $BT)" | tee -a "$LOG"

valid_ledger() {
  local d="$1"
  [ -f "$d/slt-ledger-latest.json" ] && [ "$(wc -c < "$d/slt-ledger-latest.json")" -ge 5000 ]
}

export SLT_RESUME=1

for i in $(seq 0 14); do
  f="$REPO/scripts/v5-chunks/v5_chunk$(printf '%02d' $i).txt"
  [ -f "$f" ] || { echo "$(date) | chunk$i 缺文件, abort" | tee -a "$LOG"; exit 1; }
  CH=$(printf '%02d' $i)
  BASE="$REPO/target/slt-ledger-v6-sqlite-chunk$CH"
  if valid_ledger "$BASE"; then
    echo "$(date) | skip chunk$CH (真账本已存在, 复用)" | tee -a "$LOG"
    continue
  fi
  FL=$(cat "$f")
  echo "$(date) | >>> v6 sqlite chunk$CH" | tee -a "$LOG"
  SLT_CORPUS_DIR=../pks-corpus/external/sqlite-slt SLT_FILES="$FL" SLT_LEDGER_DIR="$BASE" \
    timeout 7200 "$BIN" slt_corpus_sweep -- --test-threads=1 --nocapture >> "$LOG" 2>&1
  rc=$?
  sz=$( [ -f "$BASE/slt-ledger-latest.json" ] && wc -c < "$BASE/slt-ledger-latest.json" || echo 0 )
  echo "$(date) | <<< chunk$CH exit=$rc ledger_size=${sz}B" | tee -a "$LOG"
  if ! valid_ledger "$BASE"; then
    echo "$(date) | !! chunk$CH 空跑/异常(账本<5KB), 中止以防连环假数据" | tee -a "$LOG"
    exit 1
  fi
  sleep 2
done

echo "===== bench_v6 ALL DONE $(date) =====" | tee -a "$LOG"
