#!/usr/bin/env bash
# ============================================================================
# Redis 广度差分扫描器（BATCH-146）——场景族×参数模板生成，双端执行+归一化比对
#
# 与 diff_redis_harness.sh（185 手挑深度探针）互补：本脚本自动展开参数空间
# 拿广度水位。设计：
#   - 每场景族 = 一串命令序列（含建态/操作/读回），参数由模板注入
#   - 双端（真 Redis 8.10.2 :6381 / pks-resp :7640）逐序列执行，输出归一化比对
#   - 归一化容差沿用 harness 已定案口径（TTL/IDLETIME/游标/随机值），其余严格
#   - 产物：PASS/FAIL 计数 + FAIL 明细（家族+参数+双端输出）供归因
# 用法：bash corpus/resp/breadth_diff_scan.sh [每族展开数 N，默认 12]
# 出口：exit 0 总能跑完（FAIL 是产物不是事故）；明细落 /tmp/breadth_fail.log
# ============================================================================
set -u
N="${1:-12}"
RC="redis-cli --raw"
A=(-h 127.0.0.1 -p 6381)                 # 真 Redis 8.10.2
PKS_HOST="${PKS_HOST:-172.28.112.1}"
B=(-h "$PKS_HOST" -p 7640)               # pks-resp

pass=0; fail=0; skip=0
: > /tmp/breadth_fail.log

# 双端净态（幂等门）：跨轮残留造伪差
timeout 3 $RC "${A[@]}" FLUSHALL >/dev/null 2>&1
timeout 3 $RC "${B[@]}" FLUSHALL >/dev/null 2>&1

# ---- 归一化（沿用 harness 定案口径）---------------------------------------
# 逐命令执行+逐命令比对：集合命令（多行无序块）对块内行排序；TTL 类数值
# 在 [90,110] 窗内抹平（±秒级跨进程抖动）。这样顺序面（LINDEX/LRANGE 等）
# 不受集合排序影响。
SORTABLE_RE='^(SMEMBERS|SUNION|SINTER|SDIFF|HKEYS|HVALS|SHUFFLE)'
run_one_cmd() {
  local target_args=("$@")
  timeout 3 $RC "${target_args[@]}" </dev/null 2>&1
}
norm_cmd_output() {
  local cmd0="$1" out="$2"
  if [[ "$cmd0" =~ $SORTABLE_RE ]]; then
    echo "$out" | sort
  elif [[ "$cmd0" == "TTL" || "$cmd0" == "PTTL" ]]; then
    echo "$out" | awk '{ if ($0 ~ /^[0-9]+$/ && $0+0 >= 90 && $0+0 <= 110) print 100; else print }'
  else
    echo "$out"
  fi
}

# ---- 核心：一个序列 = 若干行命令，逐命令双端执行+归一化比对 -----------------
run_seq() {
  local family="$1"; shift
  local seq_file="$1"; shift
  local bad=""
  while IFS= read -r line; do
    [[ -z "$line" ]] && continue
    eval "set -- $line"
    local cmd0="$1"
    local a_out b_out
    a_out=$(timeout 3 $RC "${A[@]}" "$@" </dev/null 2>&1)
    b_out=$(timeout 3 $RC "${B[@]}" "$@" </dev/null 2>&1
           )
    a_out=$(norm_cmd_output "$cmd0" "$a_out")
    b_out=$(norm_cmd_output "$cmd0" "$b_out")
    if [[ "$a_out" != "$b_out" ]]; then
      bad+="$line → r8:[$(echo "$a_out"|tr '\n' ',')] pks:[$(echo "$b_out"|tr '\n' ',')]; "
    fi
  done < "$seq_file"
  if [[ -z "$bad" ]]; then
    pass=$((pass+1))
  else
    fail=$((fail+1))
    { echo "── [$family]"; echo "$bad"; echo ""; } >> /tmp/breadth_fail.log
  fi
}

# ---- 场景族展开 -------------------------------------------------------------
IDX=$(seq 1 "$N")

for i in $IDX; do
  # string：SET/GET/APPEND/STRLEN/INCRBY/GETRANGE/SETRANGE 变体
  f=/tmp/bseq.txt; : > "$f"
  k="s$i"
  echo "SET $k val$i" >> "$f"
  echo "GET $k" >> "$f"
  echo "APPEND $k tail" >> "$f"
  echo "STRLEN $k" >> "$f"
  echo "GETRANGE $k 2 5" >> "$f"
  echo "SETRANGE $k 0 XY" >> "$f"
  echo "GET $k" >> "$f"
  echo "GETDEL $k" >> "$f"
  echo "GET $k" >> "$f"
  run_seq "string-basic#$i" "$f"

  # string 数值族：INCR/DECR/INCRBYFLOAT 溢出与精度形态
  f=/tmp/bseq.txt; : > "$f"
  k="n$i"
  echo "SET $k $((i*10))" >> "$f"
  echo "INCR $k" >> "$f"
  echo "INCRBY $k $i" >> "$f"
  echo "DECRBY $k 1000000" >> "$f"
  echo "GET $k" >> "$f"
  echo "SET f$i 1.5" >> "$f"
  echo "INCRBYFLOAT f$i 0.$i" >> "$f"
  echo "GET f$i" >> "$f"
  run_seq "string-numeric#$i" "$f"

  # list：LPUSH/RPUSH/LPOP/RPOP/LRANGE/LINDEX/LSET/LTRIM/LREM/LLEN
  f=/tmp/bseq.txt; : > "$f"
  k="l$i"
  echo "RPUSH $k a b c" >> "$f"
  echo "LPUSH $k z" >> "$f"
  echo "LRANGE $k 0 -1" >> "$f"
  echo "LINDEX $k 1" >> "$f"
  echo "LSET $k 1 Q" >> "$f"
  echo "LRANGE $k 0 -1" >> "$f"
  echo "LPOP $k" >> "$f"
  echo "RPOP $k" >> "$f"
  echo "LLEN $k" >> "$f"
  echo "LTRIM $k 0 0" >> "$f"
  echo "LRANGE $k 0 -1" >> "$f"
  run_seq "list-basic#$i" "$f"

  # hash：HSET/HGET/HMGET/HDEL/HLEN/HEXISTS/HKEYS/HVALS/HGETALL/HINCRBY
  f=/tmp/bseq.txt; : > "$f"
  k="h$i"
  echo "HSET $k f1 v1 f2 v2 f3 v3" >> "$f"
  echo "HGET $k f2" >> "$f"
  echo "HMGET $k f1 f3 nof" >> "$f"
  echo "HINCRBY $k cnt $i" >> "$f"
  echo "HDEL $k f2" >> "$f"
  echo "HEXISTS $k f2" >> "$f"
  echo "HLEN $k" >> "$f"
  echo "HKEYS $k" >> "$f"
  echo "HVALS $k" >> "$f"
  echo "HGETALL $k" >> "$f"
  run_seq "hash-basic#$i" "$f"

  # set：SADD/SMEMBERS/SISMEMBER/SCARD/SPOP(count)/SMOVE/SUNION/SDIFF/SINTER
  f=/tmp/bseq.txt; : > "$f"
  k="t$i"; k2="u$i"
  echo "SADD $k m$i x y z" >> "$f"
  echo "SADD $k2 y z w" >> "$f"
  echo "SMEMBERS $k" >> "$f"
  echo "SISMEMBER $k x" >> "$f"
  echo "SCARD $k" >> "$f"
  echo "SUNION $k $k2" >> "$f"
  echo "SINTER $k $k2" >> "$f"
  echo "SDIFF $k $k2" >> "$f"
  echo "SMOVE $k $k2 x" >> "$f"
  echo "SISMEMBER $k2 x" >> "$f"
  echo "SCARD $k2" >> "$f"
  run_seq "set-basic#$i" "$f"

  # zset：ZADD/ZSCORE/ZRANGE/ZREVRANGE/ZRANK/ZCOUNT/ZREM/ZCARD/正负分
  f=/tmp/bseq.txt; : > "$f"
  k="z$i"
  echo "ZADD $k $i.5 a 2 b -3 c 0 d" >> "$f"
  echo "ZSCORE $k a" >> "$f"
  echo "ZRANGE $k 0 -1 WITHSCORES" >> "$f"
  echo "ZREVRANGE $k 0 0" >> "$f"
  echo "ZRANK $k b" >> "$f"
  echo "ZRANK $k c" >> "$f"
  echo "ZCOUNT $k -inf +inf" >> "$f"
  echo "ZREM $k d" >> "$f"
  echo "ZCARD $k" >> "$f"
  echo "ZRANGE $k (0 +inf" >> "$f"
  run_seq "zset-basic#$i" "$f"

  # key 生命周期：EXPIRE/PEXPIRE/TTL/PTTL/PERSIST/TYPE/DEL/EXISTS
  f=/tmp/bseq.txt; : > "$f"
  k="e$i"
  echo "SET $k v" >> "$f"
  echo "EXPIRE $k 100" >> "$f"
  echo "TTL $k" >> "$f"
  echo "PERSIST $k" >> "$f"
  echo "TTL $k" >> "$f"
  echo "TYPE $k" >> "$f"
  echo "EXISTS $k" >> "$f"
  echo "DEL $k" >> "$f"
  echo "EXISTS $k" >> "$f"
  echo "TYPE nokey_$i" >> "$f"
  run_seq "key-lifecycle#$i" "$f"

  # stream：XADD/XLEN/XRANGE/XREAD(偏移)/XGROUP/XREADGROUP/XACK/XPENDING 汇总
  f=/tmp/bseq.txt; : > "$f"
  k="st$i"
  echo "XADD $k $i-1 f a" >> "$f"
  echo "XADD $k $i-2 f b" >> "$f"
  echo "XLEN $k" >> "$f"
  echo "XRANGE $k - +" >> "$f"
  echo "XGROUP CREATE $k g$i 0" >> "$f"
  echo "XREADGROUP GROUP g$i c1 COUNT 1 STREAMS $k >" >> "$f"
  echo "XPENDING $k g$i" >> "$f"
  echo "XACK $k g$i $i-1" >> "$f"
  echo "XPENDING $k g$i" >> "$f"
  echo "XDEL $k $i-2" >> "$f"
  echo "XLEN $k" >> "$f"
  run_seq "stream-basic#$i" "$f"

  # 边界与错误面：类型误用/越界/空键/NaN 分
  f=/tmp/bseq.txt; : > "$f"
  k="b$i"
  echo "SET $k str" >> "$f"
  echo "LPUSH $k x" >> "$f"
  echo "INCR $k" >> "$f"
  echo "HGET $k f" >> "$f"
  echo "ZADD $k nan s" >> "$f"
  echo "SET k_long_$i $(printf 'x%.0s' $(seq 1 200))" >> "$f"
  echo "STRLEN k_long_$i" >> "$f"
  echo "GETRANGE $k -5 99999" >> "$f"
  echo "LRANGE nokey_$i 0 -1" >> "$f"
  run_seq "boundary-errors#$i" "$f"
done

echo "=========================================="
echo "BREADTH SCAN: family×$N  pass=$pass fail=$fail tol-skip=$skip"
echo "明细: /tmp/breadth_fail.log ($(wc -l < /tmp/breadth_fail.log) 行)"
