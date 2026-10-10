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
  [ -f "$d/slt-ledger-latest.json" ] || return 1
  [ "$(wc -c < "$d/slt-ledger-latest.json")" -ge 5000 ] || return 1
  # §9.3.13/§9.3.14 编排教训固化（体积门曾连放 5 次残账/假账）：
  # ①文件数=清单数（挡截断：chunk05 26/30、chunk06 5/30 漏检）
  # ②elapsed_secs>=60（挡假账：残留 -partial 被 SLT_RESUME 回载 2 秒
  #   产出 elapsed=0 的"满额假完整账"，见 archive-v6-fake-resume-artifacts）
  node -e '
    const j = JSON.parse(require("fs").readFileSync(process.argv[1], "utf8"));
    const spec = (j.files_spec || "").split(",").filter(s => s.trim()).length;
    const files = (j.files || []).length;
    const ok = spec > 0 && files === spec && (j.elapsed_secs || 0) >= 60;
    process.exit(ok ? 0 : 1);
  ' "$d/slt-ledger-latest.json" 2>/dev/null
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
