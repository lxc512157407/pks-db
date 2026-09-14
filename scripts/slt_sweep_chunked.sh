#!/usr/bin/env bash
# SLT duckdb-slt 全库分块 sweep（防黑屏版，2026-09-11 事故后定案）
#
# 背景：@all 单进程全库 sweep 执行中 commit 冲爆（上限 59GB = 47GB RAM +
# 12GB 固定 pagefile），Event 2004 资源耗尽 → Kernel-Power 41 黑屏两次。
#
# 三层护栏：
#   1. 每个子目录独立进程（cargo test 一次一目录）——爆炸目录只死自己
#   2. 目录间内存门：空闲物理内存 < 12GB 即中止（同事任务挤压时保机器）
#   3. 进程内 watchdog：SLT_MIN_AVAIL_COMMIT_MB=8192，文件边界复查，
#      低于阈值熔断并落 watchdog_halt 台账（slt_corpus_runner 内实现）
#
# 断点续跑：已产出 slt-ledger-latest.json 的目录自动跳过。
# 汇总：全部跑完后用 aggregate_slT_chunk_ledgers 之类脚本聚合（或直接 python 拼）。
set -u
cd "$(dirname "$0")/.."
CORPUS=../pks-corpus/external/duckdb-slt
OUT=target/slt-ledger-chunked
LOGS=target/slt-logs-chunked
STATUS="$OUT/_status.log"
mkdir -p "$OUT" "$LOGS"

free_mb() {
  # 取整放最外层：旧写法 [int](x)/1KB 是"先取整再除"，除法产生 double → 整数比较报错
  powershell -NoProfile -Command "[math]::Floor((Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1KB)" 2>/dev/null \
    | tr -d '\r'
}

# 检查目录是否含 .test 文件（跳过无测试用例的目录如 aoc24/append）
has_slt_tests() {
  local dir="$1"
  find "$dir" -name "*.test" -type f 2>/dev/null | head -1 | grep -q .
}

for d in $(ls "$CORPUS" | grep -v '\.txt$\|\.md$\|^CMake'); do
  [ -d "$CORPUS/$d" ] || continue

  # catalog 目录降级：更短超时 + 更高内存门（防止栈溢出炸全目录）
  if [ "$d" = "catalog" ]; then
    DIR_TIMEOUT=300
    DIR_MEM_GATE=15360  # 15GB
  else
    DIR_TIMEOUT=600
    DIR_MEM_GATE=12288  # 12GB
  fi

  if [ -f "$OUT/$d/slt-ledger-latest.json" ]; then
    echo "$(date +%H:%M:%S) SKIP $d (已完成)" | tee -a "$STATUS"
    continue
  fi
  FM=$(free_mb)
  if [ "${FM:-0}" -lt "$DIR_MEM_GATE" ]; then
    echo "$(date +%H:%M:%S) ABORT：free=${FM}MB < ${DIR_MEM_GATE}MB，中止剩余目录（保机器）" | tee -a "$STATUS"
    exit 9
  fi
  echo "$(date +%H:%M:%S) RUN $d (free=${FM}MB, timeout=${DIR_TIMEOUT}s)" | tee -a "$STATUS"
  # 跳过无 .test 文件的目录
  if ! has_slt_tests "$CORPUS/$d"; then
    echo "$(date +%H:%M:%S) SKIP $d (无 .test 文件)" | tee -a "$STATUS"
    continue
  fi
  CARGO_BUILD_JOBS=4 \
  SLT_CORPUS_DIR="$CORPUS" \
  SLT_FILES="$d" \
  SLT_LEDGER_DIR="$OUT/$d" \
  SLT_MIN_AVAIL_COMMIT_MB=8192 \
  timeout "$DIR_TIMEOUT" \
  cargo test --test slt_corpus_runner slt_corpus_sweep -- --exact --nocapture --test-threads=1 \
    > "$LOGS/$d.log" 2>&1
  RC=$?  # 立即捕获退出码，防止后面的命令覆盖
  echo "$(date +%H:%M:%S) DONE $d rc=$RC (free=$(free_mb)MB)" | tee -a "$STATUS"
done
echo "$(date +%H:%M:%S) ALL DONE" | tee -a "$STATUS"
