#!/usr/bin/env bash
# chunk05 截断账本修复（2026-10-11 凌晨）。
# 背景：v6 chunk05 首跑被 oom_guard(6144MB)+watchdog 熔断——26/30 文件、
# 253002/300606 queries，缺 index/orderby_nosort 尾部 5 文件件 47604 条。
# v5 同 30 文件全绿（300606/300606），环境性截断非引擎回归。
# 处置照 chunk06 先例（archive-v6-chunk06-incomplete → 重跑得干净终账）：
# 等独占窗口（AGENTS.md ⑤：进程连续两次查空≥10s + free≥10GB）→ 归档
# 截断账本（含 partial 旧快照，防 SLT_RESUME 复用）→ bench_v6.sh 只重跑
# chunk05（其余 14 块真账本 valid_ledger 跳过）。
set -u
REPO=/f/datachain/pks-db
cd "$REPO"
LOG="$REPO/target/bench_v6_chunk05_repair.log"
: > "$LOG"
log(){ echo "$(date '+%F %T') | $*" | tee -a "$LOG"; }
log "=== chunk05 repair watcher start ==="

procs_cnt(){ tasklist | grep -icE "cargo|rustc|slt_corpus" || true; }
free_mb(){ powershell -NoProfile -Command "[math]::Round((Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory/1KB)"; }

# 独占窗口判定（纪律 ③+⑥ 本义：测试批次互斥、编译类可并行——chunk12 重跑
# 与 cargo 共存的同事实践同款）：无其他测试批次进程（slt_corpus 等）+
# free≥10GB，连续两次(间隔 12s)；最长等 3h。runner 自带 oom_guard+RESUME 兜底。
DEADLINE=$(( $(date +%s) + 10800 ))
WINDOW=0
while :; do
  p1=$(tasklist | grep -icE "slt_corpus|test|fuzz|pks_|sqlsmith|proptest" || true); f1=$(free_mb)
  if [ "$p1" = "0" ] && [ "$f1" -ge 10240 ]; then
    sleep 12
    p2=$(tasklist | grep -icE "slt_corpus|test|fuzz|pks_|sqlsmith|proptest" || true); f2=$(free_mb)
    if [ "$p2" = "0" ] && [ "$f2" -ge 10240 ]; then WINDOW=1; break; fi
    log "假窗口(12s 后复现 p=$p2 free=${f2}MB), 继续等"
  else
    log "等待中 test_batch=$p1 free=${f1}MB"
  fi
  if [ "$(date +%s)" -ge "$DEADLINE" ]; then log "3h 无独占窗口, 放弃退出"; exit 1; fi
  sleep 60
done
log "独占窗口确认(无测试批次+内存足), 归档截断账本"

TS=$(date +%H%M)
ARCH="target/archive-v6-chunk05-truncated-$TS"
mkdir -p "$ARCH"
mv target/slt-ledger-v6-sqlite-chunk05 "$ARCH/slt-ledger-v6-sqlite-chunk05"
if [ -d target/slt-ledger-v6-sqlite-chunk05-partial ]; then
  mv target/slt-ledger-v6-sqlite-chunk05-partial "$ARCH/slt-ledger-v6-sqlite-chunk05-partial"
fi
mkdir -p target/slt-ledger-v6-sqlite-chunk05 target/slt-ledger-v6-sqlite-chunk05-partial
# 单一 binary 口径（§9.3.12）：钉死与其余 14 块同一 binary（4ef5772，2026-10-10
# 19:14 构建）。并行会话若重编 runner，ls -t 会选错——补跑禁止跟随新 binary。
PIN=/f/datachain/pks-iso-target/debug/deps/slt_corpus_runner-4ef57720084a4f10.exe
if [ ! -x "$PIN" ]; then log "FATAL: 钉定 binary 不存在: $PIN"; exit 1; fi
log "钉定 BIN=$PIN"
SLT_BIN="$PIN" bash scripts/bench_v6.sh >> "$LOG" 2>&1
rc=$?
log "=== bench_v6.sh rc=$rc ==="

# 完备性自验：30 文件满额 + 无熔断条目 + queries≈300606
node -e '
const fs=require("fs");
const j=JSON.parse(fs.readFileSync("target/slt-ledger-v6-sqlite-chunk05/slt-ledger-latest.json","utf8"));
const g=j.global, kc=j.kind_counts||{};
const bad=Object.keys(kc).filter(k=>/oom|watchdog/.test(k));
console.log(`VERIFY files=${(j.files||[]).length} queries=${g.queries} rate=${j.pass_rate} mismatch=${g.queries_mismatch} exec_err=${g.queries_exec_err} corpus_err=${g.queries_corpus_error} 熔断条目=${bad.length}`);
' >> "$LOG" 2>&1
log "=== chunk05 repair watcher done ==="
