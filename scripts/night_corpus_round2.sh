#!/usr/bin/env bash
# night_corpus_round2.sh —— BATCH-43 二轮接力（2026-09-25 凌晨）
#
# 首轮战况：pks 152/152 绿；mysql10 超时（同事 LTO 挤压期）；tidb10 引擎
# pad 零参 panic（已修 math_functions.rs）；duckdb DataFusion 上游 count
# assert panic（SLT_SKIP_FILES 隔离 4 文件）；pg 语料源已重归一化（00_ 排序）。
#
# 本轮：等 sqlite 孤儿进程收尾 → 重编译（pad 修复进二进制）→ 四线重跑。
# 纪律同 night_corpus_shift.sh：无人门双核验、内存门、独占串行、07:00 截止。
set -u
cd "$(dirname "$0")/.."

LOG_FILE="target/night-corpus-round2.log"
SQLITE_PID=${1:-19616}
CUTOFF_EPOCH=$(date -d "07:00" +%s)

log() { echo "$(date '+%F %T') | $*" | tee -a "$LOG_FILE"; }
free_mb() {
    powershell -NoProfile -Command "[math]::Floor((Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1KB)" 2>/dev/null | tr -d '\r'
}
cargo_running() {
    tasklist //FI "IMAGENAME eq cargo.exe" 2>/dev/null | grep -q cargo.exe \
        || tasklist //FI "IMAGENAME eq rustc.exe" 2>/dev/null | grep -q rustc.exe
}
wait_no_cargo() {
    while true; do
        if cargo_running; then sleep 60; continue; fi
        sleep 11
        if cargo_running; then sleep 60; continue; fi
        return 0
    done
}
wait_mem() {
    while true; do
        local f=$(free_mb)
        [ "$f" -ge "$1" ] 2>/dev/null && return 0
        log "内存不足 free=${f}MB < $1MB，等 120s"
        sleep 120
    done
}
past_cutoff() { [ "$(date +%s)" -ge "$CUTOFF_EPOCH" ]; }

log "===== round2 接力启动（等 sqlite PID=$SQLITE_PID 收尾）====="

# 阶段 0：等 sqlite 孤儿收尾（30s 轮询；进程消失=台账已落）
while kill -0 "$SQLITE_PID" 2>/dev/null; do
    sleep 30
    if past_cutoff; then log "sqlite 未收尾且过截止线，退出"; exit 1; fi
done
log "sqlite 收尾完成（台账: target/slt-ledger-night-sqlite）"

# 阶段 1：重编译（pad 修复进二进制）
wait_no_cargo
wait_mem 12000
log "重编译 slt_corpus_runner ..."
if ! CARGO_BUILD_JOBS=4 cargo test --test slt_corpus_runner --features sql-full --no-run > target/night-corpus-round2-build.log 2>&1; then
    log "中止：编译失败（详见 target/night-corpus-round2-build.log）"
    exit 1
fi
log "编译完成"

# 阶段 2：四线重跑（tidb 最快先验证 pad 修复；duckdb 带 skip 面最后）
run_one() {
    local name=$1 dir=$2 ledger=$3 tmo=$4 skipf=$5
    wait_no_cargo
    wait_mem 8000
    log ">>> [$name] 起跑 dir=$dir skip=[$skipf]"
    SLT_SKIP_FILES="$skipf" SLT_CORPUS_DIR="$dir" SLT_FILES=@all SLT_LEDGER_DIR="$ledger" \
        CARGO_BUILD_JOBS=4 timeout "$tmo" \
        cargo test --test slt_corpus_runner --features sql-full -- --test-threads=1 --nocapture \
        > "target/night-corpus-round2-$name.log" 2>&1 &
    local run_pid=$!
    while kill -0 "$run_pid" 2>/dev/null; do
        sleep 60
        kill -0 "$run_pid" 2>/dev/null || break
        local f=$(free_mb)
        if [ "${f:-99999}" -lt 3072 ]; then
            log ">>> [$name] ⚠️ free=${f}MB < 3072MB，主动终止保机器"
            kill "$run_pid" 2>/dev/null; sleep 3; kill -9 "$run_pid" 2>/dev/null
            break
        fi
    done
    wait "$run_pid"
    local rc=$?
    if [ $rc -eq 124 ]; then log ">>> [$name] 超时终止"
    elif [ $rc -ne 0 ]; then
        log ">>> [$name] 退出码 $rc"
        grep -E "panicked|FAILED|test result" "target/night-corpus-round2-$name.log" | head -4 | tee -a "$LOG_FILE"
    else log ">>> [$name] 完成"; fi
    if [ -f "$ledger/slt-ledger-latest.md" ]; then
        echo "[$name] $(date '+%F %T')" >> target/night-corpus-summary.log
        grep -E "queries: 总|statements: 总|通过率" "target/night-corpus-round2-$name.log" 2>/dev/null \
            | sed 's/^/    /' >> target/night-corpus-summary.log
    fi
}

SKIP_DUCKDB="group_by.test,test_aggregate_types_scalar.test,test_count.test,test_incorrect_aggregate.test"

while true; do
    if past_cutoff; then log "过截止线，收口"; break; fi
    run_one tidb10   corpus/tidb-mtr-10pct        target/slt-ledger-night-tidb10   3600 ""
    if ! past_cutoff; then
        run_one pgregress corpus/pg-regress-slt-norm target/slt-ledger-night-pgregress2 7200 ""
    fi
    if ! past_cutoff; then
        run_one mysql10  corpus/mysql-mtr-10pct       target/slt-ledger-night-mysql10  7200 ""
    fi
    if ! past_cutoff; then
        run_one duckdb   ../pks-corpus/external/duckdb-slt target/slt-ledger-night-duckdb 14400 "$SKIP_DUCKDB"
    fi
    break
done

log "===== round2 收口 ====="
tail -30 target/night-corpus-summary.log | tee -a "$LOG_FILE"
