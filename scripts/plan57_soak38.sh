#!/usr/bin/env bash
# plan57 P1 症候 A 排查——38 文件 soak（含挂死位 group_min_max_ps_protocol 38/101）
# 用法（夜间内存窗口，严格独占，不与其他 cargo 并行）：
#   bash scripts/plan57_soak38.sh
# 产物：logs/plan57_soak38_<ts>.log（boundary 曲线 + RUN 行 + 汇总）
# 判读（见 plan57 §P1）：
#   - [boundary] 行 free 单调下跌 + file= 耗时在 38 位附近失速 → 累积坐实
#   - 曲线平直且全过 → 症候 A 单进程复现失败，转 P2 决策门（两半合账维持/子进程隔离）

set -euo pipefail
cd "$(dirname "$0")/.."

TS=$(date +%m%d_%H%M)
LOG="logs/plan57_soak38_${TS}.log"
mkdir -p logs

# 内存起跑门：free < 12GB 不起（soak 全程独占，同事任务在场即放弃）
FREE_MB=$(powershell -NoProfile -Command "'{0}' -f ((Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory/1024)" 2>/dev/null | tr -d '"\r' | grep -o '^[0-9]*' || echo 0)
if [ "${FREE_MB:-0}" -lt 12288 ]; then
  echo "ABORT: free=${FREE_MB}MB < 12288MB（夜间独占窗口未满足，等窗口再跑）"
  exit 9
fi

echo "[$(date '+%m-%d %H:%M:%S')] plan57 soak38 start (free=${FREE_MB}MB) -> $LOG"

# 挂死位前缀重跑：38 文件（expand_file_list 排序后 1..38，末位=group_min_max_ps_protocol）
# SLT_BOUNDARY_STATS=1 开边界曲线；两轮背靠背看第二轮是否仍挂（区分"冷态一次"与"必现"）
for ROUND in 1 2; do
  echo "[$(date '+%m-%d %H:%M:%S')] === ROUND $ROUND ===" | tee -a "$LOG"
  CARGO_BUILD_JOBS=4 \
  SLT_CORPUS_DIR=corpus/mysql-mtr-10pct \
  SLT_FILES="$(paste -sd, target/p57_soak38.list | sed 's|corpus/mysql-mtr-10pct/||g')" \
  SLT_BOUNDARY_STATS=1 \
  SLT_LEDGER_DIR="target/slt-ledger-p57-soak-r${ROUND}" \
  SLT_MIN_AVAIL_COMMIT_MB=8192 \
  timeout 1800 \
  cargo test --release --features sql-compat --test slt_corpus_runner slt_corpus_sweep -- --exact --nocapture --test-threads=1 \
    >> "$LOG" 2>&1
  RC=$?
  echo "[$(date '+%m-%d %H:%M:%S')] ROUND $ROUND done rc=$RC (124=挂死复现)" | tee -a "$LOG"
  if [ "$RC" = "124" ]; then
    echo "[$(date '+%m-%d %H:%M:%S')] 挂死复现！取日志最后 30 行（最后 RUN 行 + boundary 曲线尾）归因" | tee -a "$LOG"
    tail -30 "$LOG"
    break
  fi
done

echo "[$(date '+%m-%d %H:%M:%S')] soak38 finished -> $LOG"
echo "判读指引：grep '\[boundary\]' $LOG | awk 看.free列斜率与.file=列失速点"
