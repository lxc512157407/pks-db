#!/usr/bin/env bash
# 终版七块重跑（2026-10-11 晚）：chunk08-14 吃列序/整除折叠/判定面全部修复。
# 背景：§9.3.15 终审后残余 99 条中 35 条=列序装反族（chunk08-11 旧 binary 账）、
# 58 条=整除折叠变体（chunk12-14 旧账）、6 条漂移。修复已在 binary（4ef5772
# 最新含 1811 锚点 + simple_projection 剥 +/- + agg_always_null + CAST 面），
# 账本未重跑而已。逐块跑，valid_ledger 双门（文件数+账本体量），RESUME 幂等。
set -u
REPO=/f/datachain/pks-db
cd "$REPO"
LOG="$REPO/target/bench_v7_runner.log"
: > "$LOG"
echo "===== v7 七块重跑 start $(date) =====" | tee -a "$LOG"

BIN=/f/datachain/pks-iso-target/debug/deps/slt_corpus_runner-4ef57720084a4f10.exe
echo "$(date) | BIN=$BIN" | tee -a "$LOG"

export SLT_RESUME=1
for c in 08 09 10 11 12 13 14; do
  BASE="$REPO/target/slt-ledger-v6-sqlite-chunk$c"
  if [ -f "$BASE/slt-ledger-latest.json" ] && [ "$(wc -c < "$BASE/slt-ledger-latest.json")" -ge 5000 ]; then
    echo "$(date) | skip chunk$c (真账本已存在)" | tee -a "$LOG"; continue
  fi
  FL=$(cat "$REPO/scripts/v5-chunks/v5_chunk$c.txt")
  echo "$(date) | >>> chunk$c" | tee -a "$LOG"
  SLT_CORPUS_DIR=../pks-corpus/external/sqlite-slt SLT_FILES="$FL" SLT_LEDGER_DIR="$BASE" \
    timeout 7200 "$BIN" slt_corpus_sweep -- --test-threads=1 --nocapture >> "$LOG" 2>&1
  rc=$?
  sz=$( [ -f "$BASE/slt-ledger-latest.json" ] && wc -c < "$BASE/slt-ledger-latest.json" || echo 0 )
  echo "$(date) | <<< chunk$c exit=$rc ledger=${sz}B" | tee -a "$LOG"
  [ "$sz" -lt 5000 ] && { echo "$(date) | !! chunk$c 空跑, 中止" | tee -a "$LOG"; exit 1; }
  sleep 2
done
echo "===== v7 ALL DONE $(date) =====" | tee -a "$LOG"
