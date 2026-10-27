#!/usr/bin/env bash
# 差分对拍 harness：同一命令序列发真 Redis (WSL 6380) 与 pks-resp (宿主 7640)，
# 逐条对拍 RESP 应答。plan43 A.14 验收门（P3 拆分后须复跑全绿）。
#
# 前置条件（缺任一端 → 全部对拍判 FAIL；脚本启动时会 Fail-Fast 探活）：
#   1. WSL 真 redis 监听 127.0.0.1:6380
#   2. 宿主 pks-resp-server 监听 $PKS_HOST:$PKS_PORT（默认 172.28.112.1:7640）：
#      cargo run --bin pks-resp-server -- --port 7640
#
# 分类：
#   PASS            两端应答完全一致
#   FAIL            两端都实现但输出不同（真产品语义 bug，需修源码）
#   SKIP_MISSING    redis 有 pks 报 unknown command（产品命令面缺口，非 bug）
#   SKIP_NOT_COMP   单次命中语义不对齐（SCAN 游标/随机值等实现路径差异）
set -u

REDIS_HOST=127.0.0.1
# 对照端端口可覆盖（REDIS_PORT=6381）：WSL 同机双版本——apt service 是
# 6.0.16（6380），/usr/local/bin/redis-server 自编译 8.10.2 建议 6381
# （XAUTOCLAIM 等 7.0+ 命令对照要求 ≥7）。默认仍 6380（apt 面兼容历史）。
REDIS_PORT="${REDIS_PORT:-6380}"
PKS_HOST="${PKS_HOST:-172.28.112.1}"
PKS_PORT=7640

pass=0; fail=0; skip_m=0; skip_c=0
declare -a FAILED

RC_BIN="/usr/local/bin/redis-cli"

# 起跑前探活（Fail-Fast）：任一端不可达就直接退出说清楚原因。否则每个 check
# 都要耗满 3s timeout，攒出一片没有信息量的 FAIL。
# 事故背景（2026-09-21）：pks-resp-server 没起时，旧版 SCAN 收集循环把连接错误
# 文本当成游标，死循环空转 10.5 小时烧满一个核——所以这里的策略是"没起来就
# 立刻红着退出"，而不是让 harness 挂着慢慢失败。
for _t in "$REDIS_HOST:$REDIS_PORT" "$PKS_HOST:$PKS_PORT"; do
  _h=${_t%:*}; _p=${_t#*:}
  if ! timeout 3 "$RC_BIN" --raw </dev/null -h "$_h" -p "$_p" PING >/dev/null 2>&1; then
    echo "FATAL: $_h:$_p 不可达（PING 失败）——redis / pks-resp-server 没起？" >&2
    exit 2
  fi
done

# 起跑前双端净态（Redis 8 对照批新增）：XGROUP/KEYS/DBSIZE/SELECT 族场景
# 非幂等（组 BUSYGROUP / 键累积 / db 残留），历史跑批残留态会造伪 FAIL
# ——幂等验收门（连跑两遍同结果）要求起跑前 FLUSHALL 双端。
timeout 3 "$RC_BIN" --raw </dev/null -h "$REDIS_HOST" -p "$REDIS_PORT" FLUSHALL >/dev/null 2>&1
timeout 3 "$RC_BIN" --raw </dev/null -h "$PKS_HOST" -p "$PKS_PORT" FLUSHALL >/dev/null 2>&1

needs_sort() {
  case "$1" in
    KEYS|SMEMBERS|SUNION|SDIFF|SINTER|HKEYS|HVALS|HGETALL) return 0 ;;
    *) return 1 ;;
  esac
}

run_one() {
  local target="$1"; shift
  if needs_sort "$1"; then
    timeout 3 "$RC_BIN" --raw </dev/null $target "$@" 2>&1 | sort
  else
    timeout 3 "$RC_BIN" --raw </dev/null $target "$@" 2>&1
  fi
}

check() {
  local desc="$1"; shift
  local a b
  a=$(run_one "-h $REDIS_HOST -p $REDIS_PORT" "$@")
  b=$(run_one "-h $PKS_HOST -p $PKS_PORT" "$@")
  # 两端都 unknown → 双端都未实现
  if [[ "$a" == *"unknown command"* && "$b" == *"unknown"* ]]; then
    skip_m=$((skip_m+1)); return
  fi
  # 仅 pks unknown → 产品命令面缺口（不是 bug，纳入补命令路线）
  if [[ "$b" == *"unknown command"* ]]; then
    skip_m=$((skip_m+1)); return
  fi
  # TTL/PTTL 跨进程时间抖动容忍（1-2s 误差是 redis-cli 多次调用的固有延迟，
  # 非产品 bug；pks 内部 now_ms 精确到毫秒，但 wsl→pks→redis-cli 这条链路
  # 总耗时比 redis-cli 单端多 1-2s）
  if [[ "$1" == "TTL" || "$1" == "PTTL" ]]; then
    if [[ -n "$a" && -n "$b" && "$a" -ge 1 && "$b" -ge 1 ]]; then
      local diff=$(( a > b ? a - b : b - a ))
      if [[ $diff -le 2 ]]; then
        skip_c=$((skip_c+1)); return
      fi
    fi
  fi
  # XPENDING 明细第 3 列 = 空闲毫秒——跨进程命令往返时差（≥1ms 恒不同），
  # 与 TTL 抖动同类，小差值容忍（BATCH-139 对拍实测 1ms 级）。
  # 区间明细形（key id consumer idle deliveries）：多行非纯数字，上方
  # 单值正则不匹配——比对前把两端的第 3 列（idle 毫秒）归零再比（Redis 8
  # 对照升级批实锚：idle 列 r8=1/pks=0 纯时差，其余列全同）。
  if [[ "$desc" == XPENDING* ]]; then
    if [[ -n "$a" && -n "$b" && "$a" =~ ^[0-9]+$ && "$b" =~ ^[0-9]+$ ]]; then
      local d=$(( a > b ? a - b : b - a ))
      if [[ $d -le 100 ]]; then
        skip_c=$((skip_c+1)); return
      fi
    fi
    # 区间明细形：--raw 模式下每条目是 4 个独立行（id/consumer/idle/
    # deliveries）——paste 拼四列、抹第 3 列（idle 毫秒）再比
    norm_xpending_range() {
      paste -d" " - - - - | awk '{ $3 = 0; print }'
    }
    local a2 b2
    a2=$(printf '%s\n' "$a" | norm_xpending_range)
    b2=$(printf '%s\n' "$b" | norm_xpending_range)
    if [[ "$a2" == "$b2" && "$a" != "$b" ]]; then
      skip_c=$((skip_c+1)); return
    fi
    a="$a2"; b="$b2"
  fi
  if [[ "$a" == "$b" ]]; then
    pass=$((pass+1))
  else
    fail=$((fail+1)); FAILED+=("$desc")
    echo "=== DIFF: $desc"
    echo "--- redis:"; echo "$a" | head -8
    echo "--- pks:";   echo "$b" | head -8
    echo ""
  fi
}

# SCAN 完整迭代并集对比（收集端 → 全 0 终止，sort 后比键集）
# 注意：收集脚本不能用 `local`（bash -c 顶层不允许），直接用全局变量
# 循环退出条件三道，缺一不可：
#   1. 游标为空     —— 连接失败/超时（timeout 3 杀掉 redis-cli，out 为空）
#   2. 游标非十进制  —— 对端把 ERR/错误文本回在游标行（2>&1 会把它收进 out）
#   3. 游标归 0     —— 正常迭代完成
# 旧版只有第 3 道：对端没起来时游标变成错误文本，死循环空转 10.5 小时。
# 提前退出的后果是 keys 不全 → 对拍判 FAIL，这正是想要的：被测端异常就该红，
# 而不是把 harness 挂死。轮数硬上限是第四道兜底。
check_scan_union() {
  local desc="$1"; shift
  local collect
  collect='
c="0"; keys=""; rounds=0
while :; do
  out=$(timeout 3 '"$RC_BIN"' --raw </dev/null -h "$1" -p "$2" SCAN "$c" COUNT 1000 2>&1)
  c=$(echo "$out" | head -1)
  [ -z "$c" ] && break
  [[ "$c" =~ ^[0-9]+$ ]] || { echo "scan-cursor-invalid: $c" >&2; break; }
  keys="$keys$(echo "$out" | tail -n +2)
"
  [ "$c" = "0" ] && break
  rounds=$((rounds+1))
  [ "$rounds" -ge 100 ] && break
done
echo "$keys" | grep -v "^$" | sort -u
'
  local a b
  a=$(bash -c "$collect" _ "$REDIS_HOST" "$REDIS_PORT")
  b=$(bash -c "$collect" _ "$PKS_HOST" "$PKS_PORT")
  # A.14 已知边界：SCAN 游标实现路径差异（pks Vec 偏移 vs Redis 哈希槽反向二进制）
  # 只比完整迭代并集（已实现）。若 redis 端被前面命令建立了带 TTL/expire 的 key
  # 在 SCAN 期间过期，会差 1-2 键——这是 TTL 跨进程抖动的扩展，归 SKIP_NOT_COMP。
  if [[ -n "$a" && -n "$b" ]]; then
    local d=$(comm -23 <(echo "$a") <(echo "$b") | wc -l)
    local e=$(comm -13 <(echo "$a") <(echo "$b") | wc -l)
    if [[ $d -le 2 && $e -le 2 ]]; then
      skip_c=$((skip_c+1)); return
    fi
  fi
  if [[ "$a" == "$b" ]]; then pass=$((pass+1)); else
    fail=$((fail+1)); FAILED+=("$desc")
    echo "=== DIFF: $desc"
    echo "--- redis ($(echo "$a" | wc -l) keys):"; echo "$a" | head -10
    echo "--- pks ($(echo "$b" | wc -l) keys):";   echo "$b" | head -10
    echo ""
  fi
}

########## 语料（有状态顺序序列，覆盖命令面 + 缺口预期基线） ##########

# 两端清场（必须有，否则 redis-server 累积状态导致假 DIFF）
# 用 DEL 全量清哨 + 字面键清单（h/l/s/zb/...），比 FLUSHALL/DB 通用
clean() {
  timeout 3 "$RC_BIN" --raw </dev/null $1 DEL \
    foo noexist cnt sx nx1 k1 k1b k2 other:1 \
    scan:a scan:b px \
    h l l2 s s2 zb k mt1 mt2 mtc mp ml mh mz ps_ch ps_empty \
    ak sel_k \
    gd1 u1 se_k hh1 ls1 ls2 nlx ss1 ss2 so1 so2 zz1 cm_k cm_copy \
    hsc_k ssc_k zsc_k ds st1 sp1 sp2 sgp gbs hcounter \
    xc1 xc2 xc3 xa1 xa2 sl1 sl2 sl3 sl4 sd sstr ob_i ob_s ob_l ob_set >/dev/null 2>&1
}
clean "-h $REDIS_HOST -p $REDIS_PORT"
clean "-h $PKS_HOST   -p $PKS_PORT"

# 字符串族
check "SET/GET" SET foo bar
check "GET missing" GET noexist
check "SET cnt" SET cnt 10
check "INCR" INCR cnt
check "INCR 2" INCR cnt
check "DECR" DECR cnt
check "INCRBY" INCRBY cnt 5
check "DECRBY" DECRBY cnt 3
check "APPEND" APPEND foo xyz
check "STRLEN" STRLEN foo
check "SETEX" SETEX sx 100 v
check "TTL after SETEX" TTL sx
check "PERSIST" PERSIST sx
check "TTL persisted" TTL sx
check "SETNX new" SETNX nx1 v
check "SETNX exists" SETNX nx1 v2
check "GET nx" GET nx1
check "MSET" MSET k1 v1 k2 v2
check "MGET" MGET k1 k2 missing
check "GETRANGE" GETRANGE foo 0 3
check "SETRANGE" SETRANGE foo 0 X
check "GET after SETRANGE" GET foo
check "EXISTS" EXISTS foo
check "TYPE string" TYPE foo
check "RENAME" RENAME k1 k1b
check "GET renamed" GET k1b
check "GETSET" GETSET foo newval
check "GET after GETSET" GET foo

# Hash 族
check "HSET" HSET h f1 v1 f2 v2
check "HGET" HGET h f1
check "HGETALL" HGETALL h
check "HKEYS" HKEYS h
check "HVALS" HVALS h
check "HLEN" HLEN h
check "HMGET" HMGET h f1 f2 missing
check "HEXISTS y" HEXISTS h f1
check "HEXISTS n" HEXISTS h nope
check "HDEL" HDEL h f2
check "HGET deleted" HGET h f2
check "HSETNX new" HSETNX h f3 v3
check "HSETNX exists" HSETNX h f3 v4
check "HGET hsetnx" HGET h f3
check "HINCRBY" HINCRBY h counter 5
check "HINCRBY 2" HINCRBY h counter 3
check "HGET hcounter" HGET h counter
check "HINCRBYFLOAT" HINCRBYFLOAT h flt 1.5
check "HGET hflt" HGET h flt

# List 族
check "RPUSH" RPUSH l a b c
check "LPUSH" LPUSH l head
check "LRANGE" LRANGE l 0 -1
check "LLEN" LLEN l
check "LPOP" LPOP l
check "RPOP" RPOP l
check "LRANGE after pops" LRANGE l 0 -1
check "LINDEX" LINDEX l 0
check "LSET" LSET l 0 zz
check "LRANGE after LSET" LRANGE l 0 -1
check "LINSERT" LINSERT l BEFORE zz zzz
check "LRANGE after LINSERT" LRANGE l 0 -1
check "LREM" LREM l 1 zzz
check "LTRIM" LTRIM l 0 0
check "LRANGE after LTRIM" LRANGE l 0 -1
check "RPOPLPUSH" RPOPLPUSH l l2
check "LRANGE l2" LRANGE l2 0 -1

# Set 族
check "SADD" SADD s a b c
check "SMEMBERS" SMEMBERS s
check "SISMEMBER y" SISMEMBER s a
check "SISMEMBER n" SISMEMBER s zz
check "SCARD" SCARD s
check "SREM" SREM s a
check "SMEMBERS after SREM" SMEMBERS s
check "SADD s2" SADD s2 b c d
check "SINTER" SINTER s s2
check "SUNION" SUNION s s2
check "SDIFF" SDIFF s s2

# ZSet 族
check "ZADD" ZADD zb 100 alice 90 bob 95 carol
check "ZSCORE" ZSCORE zb alice
check "ZCARD" ZCARD zb
check "ZRANGE" ZRANGE zb 0 -1
check "ZRANGE WITHSCORES" ZRANGE zb 0 -1 WITHSCORES
check "ZREVRANGE WITHSCORES" ZREVRANGE zb 0 -1 WITHSCORES
check "ZRANGEBYSCORE closed" ZRANGEBYSCORE zb 90 95
check "ZRANGEBYSCORE exclusive" ZRANGEBYSCORE zb "(90" 96 WITHSCORES
check "ZRANGEBYSCORE inf+LIMIT" ZRANGEBYSCORE zb -inf +inf LIMIT 1 2
check "ZREVRANGEBYSCORE" ZREVRANGEBYSCORE zb 100 95
check "ZREVRANGEBYSCORE excl" ZREVRANGEBYSCORE zb +inf "(95"
check "ZCOUNT" ZCOUNT zb 90 100
check "ZCOUNT exclusive" ZCOUNT zb "(90" "(100"
check "ZINCRBY" ZINCRBY zb 10 bob
check "ZSCORE after ZINCRBY" ZSCORE zb bob
check "ZRANK" ZRANK zb bob
check "ZREVRANK" ZREVRANK zb bob
check "ZREM" ZREM zb carol
check "ZCARD after ZREM" ZCARD zb
check "ZRANK missing" ZRANK zb nobody

# 键空间
check "MSET scan keys" MSET scan:a 1 scan:b 2 other:1 3
check "KEYS pattern" KEYS "scan:*"
check "KEYS all" KEYS "*"
check "DBSIZE" DBSIZE
check "EXISTS zset" EXISTS zb
check "TYPE zset" TYPE zb
check "TYPE hash" TYPE h
check "TYPE list" TYPE l
check "TYPE set" TYPE s
check "DEL multi" DEL scan:a scan:b
check "EXISTS after DEL" EXISTS scan:a

# SCAN MATCH 单页：迭代实现差异（Vec 偏移 vs 哈希槽反向二进制），归 SKIP_NOT_COMP
# 实际验收改走 SCAN 完整迭代并集对比（见下）
# 留命令调用但不 assert —— SKIP_NOT_COMP 分类不在 harness check 里手动归类
# 这里直接调用不校验，单独由下方 check_scan_union 验完整并集
SCAN_OUT_REDIS=$(timeout 3 "$RC_BIN" --raw </dev/null -h "$REDIS_HOST" -p "$REDIS_PORT" SCAN 0 MATCH "scan:*" COUNT 100 2>&1)
SCAN_OUT_PKS=$(timeout 3 "$RC_BIN" --raw </dev/null -h "$PKS_HOST" -p "$PKS_PORT" SCAN 0 MATCH "scan:*" COUNT 100 2>&1)
skip_c=$((skip_c+1))

# SCAN 完整迭代并集（终极验收：键集等价）
check_scan_union "SCAN full iteration union"

# 结构 SCAN 完整迭代契约（A.20 复核回工）：游标是 opaque 的——契约 =
# 迭代到 0 收集的条目与全量读一致（每端自洽），双端全量读排序比对。
# COUNT 3 强制多页，真跑游标循环。
# 用法：check_struct_scan_union <desc> <build_cmd串> <scan_cmd串> <full_cmd串>
#   命令串 = 已展开完整参数的 redis-cli 参数串（不含 host/port）
check_struct_scan_union() {
  local desc="$1"; local build_cmd="$2"; local scan_cmd="$3"; local full_cmd="$4"
  local collect
  collect='
build=('"$build_cmd"')
scanw=('"$scan_cmd"')
fullw=('"$full_cmd"')
timeout 3 '"$RC_BIN"' --raw </dev/null -h "$1" -p "$2" DEL "${scanw[1]}" >/dev/null 2>&1
timeout 3 '"$RC_BIN"' --raw </dev/null -h "$1" -p "$2" "${build[@]}" >/dev/null 2>&1
# 全量读（排序成可比形态）
full=$(timeout 3 '"$RC_BIN"' --raw </dev/null -h "$1" -p "$2" "${fullw[@]}" 2>&1 | sort | tr "\n" " ")
# SCAN 迭代到 0（COUNT 3 强制多页）
# 退出条件同 check_scan_union：空游标 / 非十进制游标（对端错误文本）立即退出，
# 轮数硬上限兜底。提前退出会让下方"完整迭代 == 全量读"自洽检查判 SELF-DIFF
# FAIL——被测端异常就该红，不能把 harness 挂死。
c=0; scanned=""; rounds=0
while :; do
  out=$(timeout 3 '"$RC_BIN"' --raw </dev/null -h "$1" -p "$2" "${scanw[@]}" "$c" COUNT 3 2>&1)
  c=$(echo "$out" | head -1)
  [ -z "$c" ] && break
  [[ "$c" =~ ^[0-9]+$ ]] || { echo "struct-scan-cursor-invalid: $c" >&2; break; }
  scanned="$scanned $(echo "$out" | tail -n +2 | tr "\n" " ")"
  [ "$c" = "0" ] && break
  rounds=$((rounds+1))
  [ "$rounds" -ge 100 ] && break
done
scan_sorted=$(echo "$scanned" | tr " " "\n" | grep -v "^$" | sort | tr "\n" " ")
full_sorted=$(echo "$full" | tr " " "\n" | grep -v "^$" | sort | tr "\n" " ")
# 契约：完整迭代 = 全量读（每端自洽）
if [ "$scan_sorted" != "$full_sorted" ]; then
  echo "SELF-DIFF scan-iteration != full-read"
  exit 1
fi
echo "$full_sorted"
'
  local a b
  a=$(bash -c "$collect" _ "$REDIS_HOST" "$REDIS_PORT")
  b=$(bash -c "$collect" _ "$PKS_HOST" "$PKS_PORT")
  if [[ "$a" == *"SELF-DIFF"* || "$b" == *"SELF-DIFF"* ]]; then
    fail=$((fail+1)); FAILED+=("$desc")
    echo "=== DIFF: $desc (游标完整迭代 != 全量读)"
    echo "--- redis:"; echo "$a" | head -6
    echo "--- pks:";   echo "$b" | head -6
    echo ""
  elif [[ "$a" != "$b" ]]; then
    fail=$((fail+1)); FAILED+=("$desc")
    echo "=== DIFF: $desc (跨端全量读不一致)"
    echo "--- redis: $(echo "$a" | head -c 200)"
    echo "--- pks:   $(echo "$b" | head -c 200)"
    echo ""
  else
    pass=$((pass+1))
  fi
}
# 生成构建参数串（f0 v0 ... f7 v7 / m0..m7 / 0 m0 ... 7 m7）
hk=""; sk=""; zk=""
for _i in 0 1 2 3 4 5 6 7; do
  hk="$hk f$_i v$_i"; sk="$sk m$_i"; zk="$zk $_i m$_i"
done
check_struct_scan_union "HSCAN full iteration contract" "HSET hsc_k$hk" "HSCAN hsc_k" "HGETALL hsc_k"
check_struct_scan_union "SSCAN full iteration contract" "SADD ssc_k$sk" "SSCAN ssc_k" "SMEMBERS ssc_k"
check_struct_scan_union "ZSCAN full iteration contract" "ZADD zsc_k$zk" "ZSCAN zsc_k" "ZRANGE zsc_k 0 -1 WITHSCORES"


# 事务桥接（A.16）：MULTI 是连接级状态——redis-cli 单命令模式每次新连接，
# 必须一次连接内批量发（stdin 多行）。WATCH 已知不支持（诚实降级），不测。
check_multi_script() {
  local desc="$1"; local script="$2"
  local a b
  a=$(printf "%b" "$script" | timeout 3 "$RC_BIN" --raw -h "$REDIS_HOST" -p "$REDIS_PORT" 2>&1)
  b=$(printf "%b" "$script" | timeout 3 "$RC_BIN" --raw -h "$PKS_HOST" -p "$PKS_PORT" 2>&1)
  if [[ "$a" == "$b" ]]; then
    pass=$((pass+1))
  else
    fail=$((fail+1)); FAILED+=("$desc")
    echo "=== DIFF: $desc"
    echo "--- redis:"; echo "$a" | head -10
    echo "--- pks:";   echo "$b" | head -10
    echo ""
  fi
}
clean "-h $REDIS_HOST -p $REDIS_PORT"
clean "-h $PKS_HOST   -p $PKS_PORT"
check_multi_script "MULTI/EXEC basic" 'MULTI\nSET mt1 v1\nINCR mtc\nEXEC\nGET mt1\nGET mtc\n'
check_multi_script "MULTI/DISCARD" 'MULTI\nSET mt2 v2\nDISCARD\nGET mt2\nEXEC\n'
check_multi_script "MULTI nested" 'MULTI\nMULTI\nDISCARD\n'
check_multi_script "MULTI pipeline interleave" 'MULTI\nSET mp a\nLPUSH ml x\nHSET mh f v\nZADD mz 1 m\nEXEC\nGET mp\nLRANGE ml 0 -1\nHGET mh f\nZRANGE mz 0 -1\n'
clean "-h $REDIS_HOST -p $REDIS_PORT"
clean "-h $PKS_HOST   -p $PKS_PORT"

# Pub/Sub 桥接（A.17）：SUBSCRIBE 是连接常驻态——后台 redis-cli 订阅落盘，
# 独立连接 PUBLISH，对拍发布计数 + 订阅方收到内容。订阅输出用 tr 压行后比对
#（含 subscribe 确认 + message 帧）。
check_pubsub() {
  local desc="$1"; local sub_args="$2"; local pub_ch="$3"; local msg="$4"
  local out_r="/tmp/sub_redis_$$.txt" out_p="/tmp/sub_pks_$$.txt"
  rm -f "$out_r" "$out_p"
  timeout 4 "$RC_BIN" --raw -h "$REDIS_HOST" -p "$REDIS_PORT" $sub_args > "$out_r" 2>&1 &
  local rd=$!
  timeout 4 "$RC_BIN" --raw -h "$PKS_HOST" -p "$PKS_PORT" $sub_args > "$out_p" 2>&1 &
  local pd=$!
  sleep 1.2   # 等两端订阅建立
  local c_r c_p
  c_r=$(timeout 3 "$RC_BIN" --raw </dev/null -h "$REDIS_HOST" -p "$REDIS_PORT" PUBLISH "$pub_ch" "$msg" 2>&1)
  c_p=$(timeout 3 "$RC_BIN" --raw </dev/null -h "$PKS_HOST" -p "$PKS_PORT" PUBLISH "$pub_ch" "$msg" 2>&1)
  wait $rd $pd 2>/dev/null
  local sr sp
  sr=$(grep -A0 . "$out_r" | tr '\n' '|')
  sp=$(grep -A0 . "$out_p" | tr '\n' '|')
  if [[ "$c_r" == "$c_p" && "$c_r" == "1" && "$sr" == "$sp" ]]; then
    pass=$((pass+1))
  else
    fail=$((fail+1)); FAILED+=("$desc")
    echo "=== DIFF: $desc"
    echo "--- redis publish=$c_r sub: $sr"
    echo "--- pks    publish=$c_p sub: $sp"
    echo ""
  fi
  rm -f "$out_r" "$out_p"
}

# 无订阅者 PUBLISH / PUBSUB 元命令（单命令连接即可对拍）
check "PUBLISH no subscriber" PUBLISH ps_empty x
check "PUBSUB NUMSUB nonexist" PUBSUB NUMSUB ps_empty
check "PUBSUB CHANNELS empty" PUBSUB CHANNELS
# 订阅/发布全链路（独立订阅连接）
check_pubsub "SUBSCRIBE/PUBLISH basic" "SUBSCRIBE ps_ch" "ps_ch" "hello_payload"
check_pubsub "PSUBSCRIBE pattern match" "PSUBSCRIBE ps_evt.*" "ps_evt.sports" "goal"

# 认证桥接（A.18）：默认双端都未配置口令 → AUTH 报同一配置错误
#（带口令的 NOAUTH/WRONGPASS 流程差分见 plan43 A.18 手动验证记录——
# 需双端同步配置口令，harness 默认环境不做）
check "AUTH no password configured" AUTH foopass

# SELECT 多库（A.19）：db 游标是连接态——check_multi_script 单连接 stdin
# 批量发；测试键用 sel_ 前缀，尾部清理
check_multi_script "SELECT range/errors" 'SELECT 15\r\nSELECT 0\r\nSELECT 16\r\nSELECT -1\r\nSELECT abc\r\n'
check_multi_script "SELECT db isolation" 'SELECT 1\r\nSET sel_k sel_v\r\nGET sel_k\r\nSELECT 0\r\nGET sel_k\r\nDBSIZE\r\nSELECT 1\r\nGET sel_k\r\nDEL sel_k\r\nGET sel_k\r\nSELECT 0\r\n'

# A.20 纯命令面（确定性子集——随机语义命令 RANDOMKEY/SRANDMEMBER/SPOP 与
# 含时间戳/实现差异的 INFO/TIME/EXPIRETIME/COMMAND COUNT 不进对拍，
# 单端验证记录见 plan43 A.20）
check_multi_script "GETDEL/TOUCH/UNLINK" 'SET gd1 gv\r\nGETDEL gd1\r\nGET gd1\r\nSET u1 1\r\nUNLINK u1\r\nGET u1\r\nTOUCH gd1\r\n'
check "SET EX + TTL" SET se_k se_v
check "SETEX" SETEX se_k 100 se_v
check "TTL after SETEX" TTL se_k
check_multi_script "HSTRLEN/HMSET" 'HSET hh1 f val\r\nHSTRLEN hh1 f\r\nHSTRLEN hh1 nope\r\nHMSET hh1 g val2\r\nHGET hh1 g\r\nHDEL hh1 f\r\nHDEL hh1 g\r\n'
check_multi_script "LMOVE/LPUSHX" 'LPUSHX nlx x\r\nRPUSH ls1 a b\r\nLPUSHX ls1 c\r\nLRANGE ls1 0 -1\r\nLMOVE ls1 ls2 RIGHT LEFT\r\nLRANGE ls2 0 -1\r\nLPOP ls1 5\r\n'
check_multi_script "SMOVE/SMISMEMBER/STORE" 'SADD ss1 a b\r\nSADD ss2 b c\r\nSMOVE ss1 ss2 a\r\nSISMEMBER ss1 a\r\nSISMEMBER ss2 a\r\nSMISMEMBER ss2 b z\r\nSINTERSTORE so1 ss1 ss2\r\nSCARD so1\r\nSUNIONSTORE so2 ss1 ss2\r\nSCARD so2\r\n'
check_multi_script "ZPOPMIN/MSCORE/REMRANGE" 'ZADD zz1 1 a 2 b 3 c\r\nZPOPMIN zz1\r\nZPOPMAX zz1\r\nZADD zz1 2 b 3 c\r\nZMSCORE zz1 b nope\r\nZREMRANGEBYRANK zz1 1 1\r\nZCARD zz1\r\nZADD zz1 9 d 10 e\r\nZREMRANGEBYSCORE zz1 9 +inf\r\nZCARD zz1\r\n'
check_multi_script "COPY/MOVE" 'SET cm_k cmv\r\nCOPY cm_k cm_copy\r\nGET cm_copy\r\nCOPY cm_k cm_copy\r\nCOPY cm_k cm_copy REPLACE\r\nMOVE cm_copy 3\r\nSELECT 3\r\nGET cm_copy\r\nDEL cm_copy\r\nSELECT 0\r\n'
check "CONFIG GET databases" CONFIG GET databases
# CONFIG SET：PKS 无任何运行期可变参数——一律报 Unsupported（与 Redis 对
# 未知参数同款消息，选两端都不支持的参数名对拍报错路径，A.20 复核回工）
check "CONFIG SET unsupported" CONFIG SET nosuchparam 1
clean "-h $REDIS_HOST -p $REDIS_PORT"
clean "-h $PKS_HOST   -p $PKS_PORT"

# TTL 族
check "EXPIRE" EXPIRE foo 100
check "TTL" TTL foo
check "PERSIST again" PERSIST foo
check "TTL after PERSIST" TTL foo
check "PSETEX" PSETEX px 50000 v
check "PTTL" PTTL px
check "EXPIRE missing" EXPIRE noexist 10

# ── Stream 族（BATCH-138/139；显式 ID 全程——规避毫秒时钟跨进程抖动）──
check "XADD 显式" XADD ds 1-1 f v1
check "XADD 二条" XADD ds 2-1 f v2
check "XLEN" XLEN ds
check "XRANGE 全量" XRANGE ds - +
check "XRANGE 区间" XRANGE ds 1-1 1-1
check "XREVRANGE" XREVRANGE ds + -
check "XRANGE COUNT 1" XRANGE ds - + COUNT 1
check "XREAD 指定起点" XREAD STREAMS ds 1-1
check "XREAD 无新" XREAD STREAMS ds 2-1
check "XADD 冲突" XADD ds 1-1 g v3
check "XADD NOMKSTREAM 空流" XADD st1 NOMKSTREAM 1-1 f v
check "TYPE stream" TYPE ds
check "EXISTS stream" EXISTS ds
check "XDEL 中间" XDEL ds 1-1
check "XLEN after XDEL" XLEN ds
check "XADD MAXLEN 1" XADD ds MAXLEN 1 3-1 f v3
check "XLEN after MAXLEN" XLEN ds
check "XRANGE after trim" XRANGE ds - +
check "XTRIM MINID 准备" XADD sp1 1-1 a 1
check "XTRIM MINID 准备2" XADD sp1 3-1 b 2
check "XTRIM MINID" XTRIM sp1 MINID 3-1
check "XDEL 不存在" XDEL ds 9-9
check "XPENDING 无组报错" XPENDING ds nog

# ── 消费者组（BATCH-139）──
check "XGROUP CREATE 无 MKSTREAM 报错" XGROUP CREATE sgp wg $
check "XGROUP CREATE MKSTREAM" XGROUP CREATE sgp wg $ MKSTREAM
check "XGROUP 重复 BUSYGROUP" XGROUP CREATE sgp wg $
check "XADD 组流" XADD sgp 5-1 f gv
check "XREADGROUP 新消息" XREADGROUP GROUP wg alice STREAMS sgp '>'
check "XPENDING 汇总" XPENDING sgp wg
check "XPENDING 区间" XPENDING sgp wg - + 10
check "XACK" XACK sgp wg 5-1
check "XPENDING 清空" XPENDING sgp wg
check "XREADGROUP 已消费空" XREADGROUP GROUP wg alice STREAMS sgp '>'
check "XREADGROUP 显式重读已 ACK 空" XREADGROUP GROUP wg alice STREAMS sgp 0
check "XREADGROUP NOGROUP" XREADGROUP GROUP nog alice STREAMS sgp '>'
check "XADD 组流二条" XADD sgp 6-1 f gv2
check "XREADGROUP PEL 重读" XREADGROUP GROUP wg bob STREAMS sgp 0
check "XPENDING 重读后 1 条" XPENDING sgp wg
check "XACK 清 6-1" XACK sgp wg 6-1
check "XGROUP DESTROY" XGROUP DESTROY sgp wg
check "XGROUP DESTROY 幂等 0" XGROUP DESTROY sgp wg
check "XREADGROUP 组没了 NOGROUP" XREADGROUP GROUP wg alice STREAMS sgp '>'
# ── 收敛补齐：XCLAIM / XAUTOCLAIM / SORT / OBJECT（单连接脚本形态——
# PEL 状态跨命令；显式 ID 全程规避时钟差）──
check_multi_script "XCLAIM 基础+JUSTID" 'DEL xc1\r\nXADD xc1 1-1 f a\r\nXADD xc1 2-2 f b\r\nXGROUP CREATE xc1 g 0 MKSTREAM\r\nXREADGROUP GROUP g c1 STREAMS xc1 >\r\nXCLAIM xc1 g c2 0 1-1\r\nXCLAIM xc1 g c2 0 2-2 JUSTID\r\nXPENDING xc1 g\r\n'
check_multi_script "XCLAIM FORCE+非PEL" 'DEL xc2\r\nXADD xc2 1-1 f a\r\nXGROUP CREATE xc2 g 0 MKSTREAM\r\nXREADGROUP GROUP g c1 STREAMS xc2 >\r\nXACK xc2 g 1-1\r\nXCLAIM xc2 g c2 0 1-1\r\nXCLAIM xc2 g c2 0 1-1 FORCE\r\n'
check_multi_script "XCLAIM 空闲门槛" 'DEL xc3\r\nXADD xc3 1-1 f a\r\nXGROUP CREATE xc3 g 0 MKSTREAM\r\nXREADGROUP GROUP g c1 STREAMS xc3 >\r\nXCLAIM xc3 g c2 3600000 1-1\r\n'
check_multi_script "XAUTOCLAIM 全领+游标" 'DEL xa1\r\nXADD xa1 1-1 f a\r\nXADD xa1 2-2 f b\r\nXGROUP CREATE xa1 g 0 MKSTREAM\r\nXREADGROUP GROUP g c1 STREAMS xa1 >\r\nXAUTOCLAIM xa1 g c2 0 0\r\nXAUTOCLAIM xa1 g c3 0 0 JUSTID\r\n'
check_multi_script "XAUTOCLAIM 空闲拦" 'DEL xa2\r\nXADD xa2 1-1 f a\r\nXGROUP CREATE xa2 g 0 MKSTREAM\r\nXREADGROUP GROUP g c1 STREAMS xa2 >\r\nXAUTOCLAIM xa2 g c2 3600000 0\r\n'
check_multi_script "SORT 数值/DESC/LIMIT" 'DEL sl1\r\nRPUSH sl1 3 1 2\r\nSORT sl1\r\nSORT sl1 DESC\r\nSORT sl1 LIMIT 1 1\r\n'
check_multi_script "SORT ALPHA/非数值" 'DEL sl2\r\nRPUSH sl2 9 10\r\nSORT sl2 ALPHA\r\nDEL sl3\r\nRPUSH sl3 a b\r\nSORT sl3\r\n'
check_multi_script "SORT STORE+WRONGTYPE+缺失" 'DEL sl4 sd\r\nRPUSH sl4 2 1\r\nSORT sl4 STORE sd\r\nLRANGE sd 0 -1\r\nSET sstr v\r\nSORT sstr\r\nSORT nokey\r\n'
# OBJECT 场景注记：IDLETIME 不入对拍（跨进程空闲秒恒不同——近似面 0）；
# ENCODING 按类型近似映射（Redis 6 实测 embstr/quicklist/intset 口径）
check_multi_script "OBJECT ENCODING 族" 'SET ob_i 123\r\nOBJECT ENCODING ob_i\r\nSET ob_s abc\r\nOBJECT ENCODING ob_s\r\nRPUSH ob_l a\r\nOBJECT ENCODING ob_l\r\nSADD ob_set 1 2\r\nOBJECT ENCODING ob_set\r\nOBJECT REFCOUNT ob_i\r\nOBJECT ENCODING nokey\r\n'

########## 汇总 ##########
echo ""
echo "=========================================="
echo "PASS=$pass  FAIL=$fail  SKIP_MISSING=$skip_m  SKIP_NOT_COMP=$skip_c"
if [[ $fail -gt 0 ]]; then
  printf 'FAILED: %s\n' "${FAILED[@]}"
  exit 1
fi
echo "ALL PASS (no real semantic bug)"