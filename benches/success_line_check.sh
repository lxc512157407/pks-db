#!/usr/bin/env bash
# plan42 §十一 成功线验收脚本（2026-09-04）
# 判定「连续 7 夜数据完整入库」：
#   1) test_runs 里 task_name in (tpch/census/mutants) 存在 finished_ts 落在
#      最近 7 个"自然夜窗口"（每天 18:00 ~ 次日 10:00）的记录；
#   2) 每夜窗口内三任务都有记录（数据完整入库的最低标准）；
#   3) 基线回写触发 ≥1 次（baselines 表非空且 source_run_ids 非空）。
# 用法: ./success_line_check.sh [7]      # 参数=回看夜数，默认 7
# 退出码: 0=达标; 1=未达标（打印缺口明细）; 2=环境错(实例不可达/鉴权失败)
set -u

NIGHTS="${1:-7}"
HOST="http://192.168.4.102:3947"
KEY_FILE="F:/datachain/testhub-data/api_key.txt"
[ -f "$KEY_FILE" ] || { echo "ENV-ERR: api key file not found: $KEY_FILE"; exit 2; }
KEY=$(cat "$KEY_FILE")

# ---------- DSQP select 助手（page/page_size 分页，DSQP v1.6） ----------
dsqp_select_all() {
    local table="$1" filter="$2"
    local page=1 total_rows="" tmp
    tmp=$(mktemp)
    while :; do
        local body=$(printf '{"operation":"select","table":"%s","pagination":{"page":%d,"page_size":1000}%s}' \
            "$table" "$page" "${filter:+,\"filters\":$filter}")
        local resp
        resp=$(curl -s --noproxy '*' --max-time 30 -X POST "$HOST/dsqp" \
            -H "Authorization: Bearer $KEY" -H 'Content-Type: application/json' -d "$body")
        if ! echo "$resp" | python -c 'import sys,json;d=json.load(sys.stdin);sys.exit(0 if d.get("status")=="success" else 1)' 2>/dev/null; then
            echo "ENV-ERR: dsqp select $table page $page failed: $(echo "$resp" | head -c 200)" >&2
            rm -f "$tmp"; exit 2
        fi
        echo "$resp" | python -c '
import sys, json
d = json.load(sys.stdin)
data = d.get("data") or []
for row in data:
    print(json.dumps(row, ensure_ascii=False))
' >> "$tmp"
        # 解析总行数（信封 total 或 data 长度兜底）
        local env_total
        env_total=$(echo "$resp" | python -c '
import sys, json
d = json.load(sys.stdin)
print(d.get("total") or d.get("pagination", {}).get("total") or len(d.get("data") or []))
' 2>/dev/null)
        local got
        got=$(wc -l < "$tmp")
        if [ -n "$env_total" ] && [ "$got" -ge "$env_total" ] 2>/dev/null; then break; fi
        if [ "${#resp}" -lt 50 ]; then break; fi   # 响应异常小则终止防死循环
        page=$((page+1))
        if [ "$page" -gt 50 ]; then echo "WARN: page>50 stop" >&2; break; fi
    done
    cat "$tmp"; rm -f "$tmp"
}

# ---------- 时间窗口计算（bash 纯整数毫秒） ----------
now_ms=$(date +%s%3N)
# 夜窗口 [当日18:00, 次日10:00)。最近第 i 夜（i=0 最近）起点 = 今天18:00 - i 天。
# 若当前时刻 < 今日18:00，则"最近一夜"实为昨日 18:00 起。
today_18ms() {
    # 今日 18:00 的 epoch 毫秒
    python - <<'PYEOF'
import time, datetime
t = datetime.datetime.now()
t = t.replace(hour=18, minute=0, second=0, microsecond=0)
print(int(t.timestamp() * 1000))
PYEOF
}
T18=$(today_18ms)
MS_DAY=86400000

declare -a miss_windows=() miss_tasks=()
ok=0
# ---------- 逐夜窗口检查 ----------
report_lines=()
for i in $(seq 0 $((NIGHTS-1))); do
    w_start=$(( T18 - i*MS_DAY ))
    w_end=$((   T18 - i*MS_DAY + MS_DAY ))          # 窗口终点=次日同刻（18:00→次日18:00? 不对）
    # 修正：夜窗口是 18:00→次日10:00，宽 16h = 16*3600*1000 ms
    w_end=$(( w_start + 57600000 ))
    w_label=$(python -c "import datetime;print(datetime.datetime.fromtimestamp($w_start/1000).strftime('%m-%d'))")

    # 取窗口内 test_runs（finished_ts 过滤）
    rows=$(dsqp_select_all "test_runs" "{\"finished_ts\":{\"gte\":$w_start,\"lte\":$w_end}}")
    if [ -z "$rows" ]; then
        miss_windows+=("$w_label")
        report_lines+=("NIGHT $w_label: NO DATA")
        continue
    fi
    # 三任务齐备判定
    present=$(echo "$rows" | python -c '
import sys, json
tasks = set()
for line in sys.stdin:
    try: tasks.add(json.loads(line).get("task_name",""))
    except Exception: pass
need = {"tpch","census","mutants"}
print(" ".join(sorted(need & tasks)))
')
    if [ "$present" = "census mutants tpch" ]; then
        ok=$((ok+1))
        report_lines+=("NIGHT $w_label: OK (tpch/census/mutants)")
    else
        miss_tasks+=("$w_label:$present")
        report_lines+=("NIGHT $w_label: PARTIAL ($present)")
    fi
done

# ---------- 基线回写触发判定 ----------
baseline_rows=$(dsqp_select_all "baselines" "")
bcount=$(echo "$baseline_rows" | grep -c . || true)
b_with_src=$(echo "$baseline_rows" | python -c '
import sys, json
n = 0
for line in sys.stdin:
    try:
        if json.loads(line).get("source_run_ids"): n += 1
    except Exception: pass
print(n)
' 2>/dev/null)

# ---------- 汇总输出 ----------
echo "=== plan42 success-line check ($NIGHTS nights) @ $(date '+%F %T') ==="
for l in "${report_lines[@]}"; do echo "$l"; done
echo "baseline rows: $bcount, with source_run_ids: $b_with_src"

if [ "$ok" -ge "$NIGHTS" ] && [ "$b_with_src" -ge 1 ]; then
    echo "VERDICT: PASS (7 夜连续三任务入库 + 基线回写已触发)"
    exit 0
else
    echo "VERDICT: FAIL (ok_nights=$ok/$NIGHTS, baseline_with_src=$b_with_src)"
    exit 1
fi

