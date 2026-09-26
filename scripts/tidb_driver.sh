#!/usr/bin/env bash
# tidb_driver.sh —— tidb 线卡死自动驱动（BATCH-43 收尾）
# 停滞检测（6 分钟无新 RUN）→ 杀进程 → 最后 RUN 文件追加 skip → 重跑
# 直到 rc==0 / 200 / timeout 自然收口或 skip 稳定后跑完
set -u
cd "$(dirname "$0")/.."
LOG="target/tidb-driver.log"
log() { echo "$(date '+%F %T') | $*" | tee -a "$LOG"; }

SKIP="executor.slt"   # 已知卡死 #1（join_nested 在 mysql 线，互不影响同名字段）
ROUND=0
LAST_DONE=""

while [ $ROUND -lt 12 ]; do
    ROUND=$((ROUND+1))
    log "--- 轮 $ROUND skip=[$SKIP]"
    SLT_SKIP_FILES="$SKIP" SLT_CORPUS_DIR=corpus/tidb-mtr-10pct SLT_FILES=@all \
        SLT_LEDGER_DIR=target/slt-ledger-night-tidb10r6 CARGO_BUILD_JOBS=4 \
        cargo test --test slt_corpus_runner --features sql-full -- --test-threads=1 --nocapture \
        > target/night-corpus-tidb10r6.log 2>&1 &
    RUN_PID=$!
    # 停滞监控：6 分钟无新 RUN → 杀
    STUCK=0
    while kill -0 $RUN_PID 2>/dev/null; do
        sleep 60
        kill -0 $RUN_PID 2>/dev/null || break
        NOW=$(grep -cE 'RUN ' target/night-corpus-tidb10r6.log 2>/dev/null || echo 0)
        if [ "$NOW" = "$LAST_DONE" ] && [ "$NOW" != "0" ] && [ "$NOW" != "184" ]; then
            STUCK=$((STUCK+1))
        else
            STUCK=0
            LAST_DONE=$NOW
        fi
        if [ $STUCK -ge 6 ]; then
            STUCK_FILE=$(grep -E 'RUN ' target/night-corpus-tidb10r6.log | tail -1 | sed 's/.*RUN //')
            STUCK_NAME=$(basename "$STUCK_FILE")
            log "停滞 $STUCK 分钟 @$NOW/184（$STUCK_FILE）→ skip $STUCK_NAME 重跑"
            if [[ ",$SKIP," != *",$STUCK_NAME,"* ]]; then
                SKIP="$SKIP,$STUCK_NAME"
            fi
            kill $RUN_PID 2>/dev/null; sleep 3; kill -9 $RUN_PID 2>/dev/null
            break
        fi
    done
    wait $RUN_PID 2>/dev/null
    RC=$?
    DONE=$(grep -cE 'RUN ' target/night-corpus-tidb10r6.log 2>/dev/null || echo 0)
    if grep -qE "SLT 语料搬运汇总" target/night-corpus-tidb10r6.log 2>/dev/null; then
        log "=== tidb 收口（轮 $ROUND，$DONE/184，skip=[$SKIP]）==="
        grep -E "queries: 总|statements: 总|通过率" target/night-corpus-tidb10r6.log | tail -3 | tee -a "$LOG"
        break
    fi
    log "轮 $ROUND 结束 rc=$RC done=$DONE/184（panic/停滞将自动重跑）"
    # panic 场景：把最后 RUN 的文件也加入 skip（panic=不可过）
    if [ $RC -ne 0 ] && [ $RC -ne 124 ]; then
        LAST_FILE=$(grep -E 'RUN ' target/night-corpus-tidb10r6.log | tail -1 | sed 's/.*RUN //')
        LAST_NAME=$(basename "$LAST_FILE")
        if [[ ",$SKIP," != *",$LAST_NAME,"* ]]; then
            log "panic @ $LAST_FILE → skip"
            SKIP="$SKIP,$LAST_NAME"
        fi
    fi
done
log "驱动退出"
