#!/usr/bin/env bash
# night_corpus_shift.sh —— 通宵语料守夜（2026-09-25，BATCH-43 前置跑批）
#
# 任务：五线外部语料全量跑批（pks-native / mysql-10pct / tidb-10pct / pg-regress /
#       duckdb-slt / sqlite-slt），等同事 BATCH-42 WIP 编译门开后自动接力。
#
# 纪律（AGENTS.md）：
#   - 起跑门：无人 cargo（两次核验 ≥10s）+ 空闲 ≥10GB（编译门 12GB）
#   - 测试批次独占：同进程串行，--test-threads=1，无 fork 风暴
#   - 内存自保：跑批中 free < 4GB → 杀自己 cargo，等门重开重试一次
#   - 07:00 后不起跑新任务（同事工作日开始；在跑任务跑完为止）
#   - CARGO_BUILD_JOBS=4
set -u
cd "$(dirname "$0")/.."

LOG_FILE="target/night-corpus-$(date +%Y%m%d-%H%M%S).log"
SUMMARY_FILE="target/night-corpus-summary.log"
CUTOFF_EPOCH=$(date -d "07:00" +%s)
mkdir -p target

log() { echo "$(date '+%F %T') | $*" | tee -a "$LOG_FILE"; }

free_mb() {
    powershell -NoProfile -Command "[math]::Floor((Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1KB)" 2>/dev/null \
        | tr -d '\r'
}

cargo_running() {
    tasklist //FI "IMAGENAME eq cargo.exe" 2>/dev/null | grep -q cargo.exe \
        || tasklist //FI "IMAGENAME eq rustc.exe" 2>/dev/null | grep -q rustc.exe
}

# 无人门：进程查空需连续两次（间隔 ≥10s）
wait_no_cargo() {
    while true; do
        if cargo_running; then
            log "有同事 cargo/rustc 在跑，等 60s"
            sleep 60
            continue
        fi
        sleep 11
        if cargo_running; then
            log "假窗口（第二次核验仍有 cargo），等 60s"
            sleep 60
            continue
        fi
        return 0
    done
}

wait_mem() {  # $1=门槛 MB
    local need=$1
    while true; do
        local f=$(free_mb)
        if [ "$f" -ge "$need" ] 2>/dev/null; then
            return 0
        fi
        log "内存不足：free=${f}MB < ${need}MB，等 120s"
        sleep 120
    done
}

past_cutoff() { [ "$(date +%s)" -ge "$CUTOFF_EPOCH" ]; }

# ----------------------------------------------------------------------------
log "===== 通宵语料守夜启动 ====="
log "cutoff: 07:00 local | 日志: $LOG_FILE"

# 阶段 0+1：编译门循环（同事 WIP 可能半夜仍红——门失败不弃夜，等 5 分钟重试）
LIB_OK=0
while ! past_cutoff; do
    wait_no_cargo
    wait_mem 12000
    log "lib 预检 cargo check --lib ..."
    if CARGO_BUILD_JOBS=4 cargo check --lib > target/night-corpus-check.log 2>&1; then
        log "lib 预检通过"
        LIB_OK=1
        break
    fi
    log "lib 仍编译失败（同事 WIP 未收口），300s 后重试（详见 target/night-corpus-check.log）"
    sleep 300
done
if [ "$LIB_OK" -ne 1 ]; then
    log "中止：到 07:00 截止线 lib 编译门始终未开"
    exit 1
fi

# 阶段 2：编译 runner 测试二进制（--no-run）
while true; do
    wait_no_cargo
    wait_mem 12000
    log "编译 slt_corpus_runner（--no-run）..."
    if CARGO_BUILD_JOBS=4 cargo test --test slt_corpus_runner --features sql-full --no-run >> target/night-corpus-check.log 2>&1; then
        log "runner 编译完成"
        break
    fi
    if past_cutoff; then
        log "中止：runner 编译失败且已过截止线"
        exit 1
    fi
    log "runner 编译失败，300s 后重试"
    sleep 300
done

# 阶段 3：六线语料串行跑批（小→大）——BATCH-43 整理后验证轮
#   tidb/mysql 已重生成（转换器八面修复）；pg 已 00_ 排序修复；sqlite/duckdb 原生直跑
#   name|corpus_dir|ledger_dir|timeout_s
TASKS=(
    "pks|corpus/pks-native|target/slt-ledger-night-pks|1800"
    "mysql10|corpus/mysql-mtr-10pct|target/slt-ledger-night-mysql10|3600"
    "tidb10|corpus/tidb-mtr-10pct|target/slt-ledger-night-tidb10|3600"
    "pgregress|corpus/pg-regress-slt-norm|target/slt-ledger-night-pgregress|7200"
    "duckdb|../pks-corpus/external/duckdb-slt|target/slt-ledger-night-duckdb|14400"
    "sqlite|../pks-corpus/external/sqlite-slt|target/slt-ledger-night-sqlite|21600"
)

run_one() {  # $1=name $2=dir $3=ledger $4=timeout
    local name=$1 dir=$2 ledger=$3 tmo=$4
    log ">>> [$name] 起跑 dir=$dir"
    SLT_CORPUS_DIR="$dir" SLT_FILES=@all SLT_LEDGER_DIR="$ledger" \
        CARGO_BUILD_JOBS=4 timeout "$tmo" \
        cargo test --test slt_corpus_runner --features sql-full -- --test-threads=1 --nocapture \
        > "target/night-corpus-$name.log" 2>&1 &
    local run_pid=$!
    # 中途内存 watchdog（AGENTS.md：free 跌破余量线→杀自己后起的 cargo 保机器）。
    # 只杀自己启动的 timeout/cargo 子进程，60s 轮询；进程退出即停 watchdog。
    while kill -0 "$run_pid" 2>/dev/null; do
        sleep 60
        kill -0 "$run_pid" 2>/dev/null || break
        local f=$(free_mb)
        if [ "${f:-99999}" -lt 3072 ]; then
            log ">>> [$name] ⚠️ free=${f}MB < 3072MB 余量线，主动终止本任务保机器"
            kill "$run_pid" 2>/dev/null
            sleep 3
            kill -9 "$run_pid" 2>/dev/null
            break
        fi
    done
    wait "$run_pid"
    local rc=$?
    if [ $rc -eq 124 ]; then
        log ">>> [$name] 超时（${tmo}s）终止"
    elif [ $rc -ne 0 ]; then
        log ">>> [$name] 退出码 $rc（尾 20 行：）"
        tail -20 "target/night-corpus-$name.log" | tee -a "$LOG_FILE"
    else
        log ">>> [$name] 完成"
    fi
    # 摘要行入总账
    if [ -f "$ledger/slt-ledger-latest.md" ]; then
        echo "[$name] $(date '+%F %T') dir=$dir" >> "$SUMMARY_FILE"
        grep -E "queries 总数|pass |statements 总数|stmt ok|通过率" "$ledger/slt-ledger-latest.md" \
            | head -8 | sed 's/^/    /' >> "$SUMMARY_FILE"
        echo "" >> "$SUMMARY_FILE"
    fi
    return $rc
}

FAILED=()
for spec in "${TASKS[@]}"; do
    IFS='|' read -r name dir ledger tmo <<< "$spec"
    if past_cutoff; then
        log ">>> [$name] 跳过：已过 07:00 截止线"
        FAILED+=("$spec")
        continue
    fi
    wait_no_cargo
    wait_mem 8000
    run_one "$name" "$dir" "$ledger" "$tmo" || FAILED+=("$spec")
done

# 阶段 4：失败/跳过任务重试一轮
if [ ${#FAILED[@]} -gt 0 ]; then
    log "===== 重试轮（${#FAILED[@]} 个任务）====="
    RETRY=()
    for spec in "${FAILED[@]}"; do
        if past_cutoff; then
            log ">>> 重试轮跳过 $spec：已过 07:00 截止线"
            continue
        fi
        IFS='|' read -r name dir ledger tmo <<< "$spec"
        wait_no_cargo
        wait_mem 8000
        run_one "$name" "$dir" "$ledger" "$tmo" || RETRY+=("$spec")
    done
    if [ ${#RETRY[@]} -gt 0 ]; then
        log "重试后仍失败：${RETRY[*]}"
    fi
fi

log "===== 通宵语料守夜收口 ====="
log "总账摘要："
cat "$SUMMARY_FILE" | tee -a "$LOG_FILE"
