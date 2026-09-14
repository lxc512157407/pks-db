#!/usr/bin/env bash
# Night shift 值守脚本：sweep 完成后跑 fuzz/chaos 测试循环，直到 11:00
#
# 规则（AGENTS.md 纪律）：
#   - 测试批次独占不并行（只跑一个 cargo test）
#   - 内存门：空闲 ≥ 8GB，否则 sleep 等
#   - CARGO_BUILD_JOBS=4
#   - PROPTEST_CASES=2048（加重每次 fuzz 轮）
#   - 每任务超时 1800s
#
# 任务链：fuzz_no_libfuzzer → dsqp_meta_fuzz → mutation_fuzz_attack →
#        sql_random_generation → protocol_fuzz → chaos → 循环
set -u
cd "$(dirname "$0")/.."

LOG_DIR="target"
DEADLINE="2026-09-12 11:00:00"
LOG_FILE="$LOG_DIR/night-shift-$(date +%Y%m%d-%H%M%S).log"

mkdir -p "$LOG_DIR"

log() { echo "$(date '+%F %T') | $*" | tee -a "$LOG_FILE"; }

free_mb() {
    powershell -NoProfile -Command "[math]::Floor((Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1KB)" 2>/dev/null \
        | tr -d '\r'
}

wait_for_sweep() {
    log "等待 sweep (PID=$SWEEP_PID) 完成..."
    while kill -0 "$SWEEP_PID" 2>/dev/null; do
        sleep 30
        log "sweep 仍在运行 (最新: $(tail -1 target/slt-ledger-chunked/_status.log 2>/dev/null | cut -d' ' -f1,3))"
    done
    log "sweep 已完成"
}

# 任务队列（test binary 名称）
declare -a TASKS=(
    "fuzz_no_libfuzzer_tests"
    "dsqp_meta_fuzz"
    "mutation_fuzz_attack_tests"
    "sql_random_generation_tests"
    "protocol_fuzz_corpus_tests"
    "protocol_fuzz_corpus_supplement_tests"
    "chaos_tests"
    "chaos_injection_extended"
)

run_task() {
    local task=$1
    local start_time=$(date +%s)
    
    log "开始任务: $task"
    
    # 内存门
    local FM
    FM=$(free_mb)
    while [ "${FM:-0}" -lt 8192 ]; do
        log "内存不足: ${FM}MB < 8192MB，sleep 60s 等..."
        sleep 60
        FM=$(free_mb)
    done
    
    # 运行任务
    export CARGO_BUILD_JOBS=4
    export PROPTEST_CASES=2048
    export RUST_LOG=warn
    
    local rc=0
    timeout 1800 cargo test --test "$task" -- --test-threads=1 2>&1 | tee -a "$LOG_FILE" || rc=$?
    
    local elapsed=$(($(date +%s) - start_time))
    log "任务完成: $task rc=$rc 用时 ${elapsed}s"
    
    return $rc
}

# ---- 主循环 ----
log "========== Night Shift 启动 =========="
log "截止时间: $DEADLINE"
log "任务队列: ${TASKS[*]}"

# 等待 sweep
SWEEP_PID=1943
if kill -0 "$SWEEP_PID" 2>/dev/null; then
    wait_for_sweep
else
    log "sweep 未运行，直接开始测试循环"
fi

# 主循环：遍历任务直到截止时间
while true; do
    # 检查截止时间
    now_unix=$(date +%s)
    deadline_unix=$(date -d "$DEADLINE" +%s 2>/dev/null || echo 9999999999)
    if [ "$now_unix" -ge "$deadline_unix" ]; then
        log "到达截止时间 $DEADLINE，退出"
        break
    fi
    
    remaining=$((deadline_unix - now_unix))
    log "剩余时间: $((remaining/3600))h $(((remaining%3600)/60))m"
    
    for task in "${TASKS[@]}"; do
        # 循环内再次检查截止时间（长任务间隙）
        now_unix=$(date +%s)
        if [ "$now_unix" -ge "$deadline_unix" ]; then
            log "到达截止时间，退出循环"
            break 2
        fi
        
        run_task "$task"
    done
    
    log "========== 一轮完成，重新循环 =========="
done

log "========== Night Shift 结束 =========="
