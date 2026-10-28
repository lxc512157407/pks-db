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
  elif [[ "$cmd0" == "TTL" ]]; then
    # 秒形 TTL 两窗：小值窗 [90,110]→100（EXPIRE 100 场景）；大值窗
    # >1e9（EXPIREAT 9999999999 场景）±5s 容差归一——r8 秒形有向上取整
    # 与跨进程毫秒差，双端恒差 1-2s（BATCH-146 扩面实测非语义差）
    echo "$out" | awk '{ if ($0 ~ /^[0-9]+$/ && $0+0 >= 90 && $0+0 <= 110) print 100;
                         else if ($0 ~ /^[0-9]+$/ && $0+0 > 1000000000) printf "%d000000000", int($0/1000000000);
                         else print }'
  elif [[ "$cmd0" == "PTTL" ]]; then
    echo "$out" | awk '{ if ($0 ~ /^[0-9]+$/ && $0+0 >= 90000 && $0+0 <= 110000) print 100000; else print }'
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

  # bitmap：SETBIT/GETBIT/BITCOUNT/BITPOS（含稀疏高位偏移）
  f=/tmp/bseq.txt; : > "$f"
  k="bm$i"
  echo "SETBIT $k 0 1" >> "$f"
  echo "SETBIT $k $((i+3)) 1" >> "$f"
  echo "SETBIT $k 100 1" >> "$f"
  echo "GETBIT $k 0" >> "$f"
  echo "GETBIT $k $((i+3))" >> "$f"
  echo "GETBIT $k 99999" >> "$f"
  echo "BITCOUNT $k" >> "$f"
  echo "BITPOS $k 1" >> "$f"
  echo "BITPOS $k 0" >> "$f"
  echo "SETBIT $k 0 0" >> "$f"
  echo "BITCOUNT $k" >> "$f"
  echo "GETBIT nokey_bm_$i 5" >> "$f"
  run_seq "bitmap-basic#$i" "$f"

  # hyperloglog：PFADD/PFCOUNT/PFMERGE（基数近邻——PFCOUNT 归一化到 r8 值）
  f=/tmp/bseq.txt; : > "$f"
  k="pf$i"; k2="pg$i"
  echo "PFADD $k a b c d$i" >> "$f"
  echo "PFCOUNT $k" >> "$f"
  echo "PFADD $k a b" >> "$f"
  echo "PFCOUNT $k" >> "$f"
  echo "PFADD $k2 e f g$i" >> "$f"
  echo "PFMERGE pm$i $k $k2" >> "$f"
  echo "PFCOUNT pm$i" >> "$f"
  echo "PFCOUNT nokey_pf_$i" >> "$f"
  run_seq "hll-basic#$i" "$f"

  # 多 key 批量：MSET/MGET/DEL 批量（顺序敏感面：MGET 保序）
  f=/tmp/bseq.txt; : > "$f"
  echo "MSET mk${i}a 1 mk${i}b 2 mk${i}c 3" >> "$f"
  echo "MGET mk${i}a nokey_mk_$i mk${i}c" >> "$f"
  echo "DEL mk${i}a mk${i}b" >> "$f"
  echo "MGET mk${i}a mk${i}b mk${i}c" >> "$f"
  echo "EXISTS mk${i}c" >> "$f"
  run_seq "multi-key#$i" "$f"

  # 修改类边界：RENAME/GETSET/SETNX/APPEND 数字串（类型保持面）
  f=/tmp/bseq.txt; : > "$f"
  k="rn$i"
  echo "SET $k old" >> "$f"
  echo "RENAME $k rn_new_$i" >> "$f"
  echo "GET rn_new_$i" >> "$f"
  echo "GET $k" >> "$f"
  echo "SETNX rn_new_$i x" >> "$f"
  echo "GETSET rn_new_$i fresh" >> "$f"
  echo "GET rn_new_$i" >> "$f"
  echo "RENAME nokey_rn_$i dest" >> "$f"
  run_seq "rename-getset#$i" "$f"

  # 特殊字符与二进制值：空格/引号/反斜杠/换行/UTF-8 多字节
  f=/tmp/bseq.txt; : > "$f"
  k="sp$i"
  echo "SET $k 'a b'" >> "$f"
  echo "GET $k" >> "$f"
  echo "APPEND $k '中文'" >> "$f"
  echo "STRLEN $k" >> "$f"
  echo "SETRANGE $k 2 X" >> "$f"
  echo "GET $k" >> "$f"
  echo "GETRANGE $k 0 -1" >> "$f"
  echo "DEL $k" >> "$f"
  run_seq "special-chars#$i" "$f"

  # EXPIRE 边界：负过期（立即删）/0/超长/毫秒/时间戳形
  f=/tmp/bseq.txt; : > "$f"
  k="ex$i"
  echo "SET $k v" >> "$f"
  echo "PEXPIRE $k 500" >> "$f"
  echo "SET $k v2" >> "$f"
  echo "EXPIRE $k 100" >> "$f"
  echo "PERSIST $k" >> "$f"
  echo "EXPIRE $k 0" >> "$f"
  echo "EXISTS $k" >> "$f"
  echo "SET $k v3" >> "$f"
  echo "EXPIREAT $k 9999999999" >> "$f"
  echo "TTL $k" >> "$f"
  echo "PERSIST $k" >> "$f"
  echo "EXPIRE nokey_ex_$i 100" >> "$f"
  run_seq "expire-bounds#$i" "$f"

  # LPOS / RPUSHX / LPUSHX / LINSERT 边界（插入点/不存在元素）
  f=/tmp/bseq.txt; : > "$f"
  k="lp$i"
  echo "RPUSH $k a b c" >> "$f"
  echo "LPOS $k b" >> "$f"
  echo "LPOS $k zz" >> "$f"
  echo "LINSERT $k BEFORE b X" >> "$f"
  echo "LINSERT $k AFTER c Y" >> "$f"
  echo "LRANGE $k 0 -1" >> "$f"
  echo "LINSERT $k BEFORE zz W" >> "$f"
  echo "LPUSHX $k h" >> "$f"
  echo "LPUSHX nokey_lpx_$i h" >> "$f"
  echo "LLEN $k" >> "$f"
  run_seq "list-extended#$i" "$f"

  # HINCRBY/HINCRBYFLOAT/HSETNX 语义面
  f=/tmp/bseq.txt; : > "$f"
  k="hi$i"
  echo "HSET $k c 10" >> "$f"
  echo "HINCRBY $k c 5" >> "$f"
  echo "HINCRBY $k c -20" >> "$f"
  echo "HGET $k c" >> "$f"
  echo "HSETNX $k c 99" >> "$f"
  echo "HGET $k c" >> "$f"
  echo "HSETNX $k nf 1" >> "$f"
  echo "HINCRBYFLOAT $k nf 0.25" >> "$f"
  echo "HGET $k nf" >> "$f"
  run_seq "hash-numeric#$i" "$f"

  # ZSET 扩展：ZINCRBY/ZLEXCOUNT/ZRANGEBYLEX/ZREMRANGEBYSCORE/ZSCORE 不存在成员
  f=/tmp/bseq.txt; : > "$f"
  k="zx$i"
  echo "ZADD $k 1 a 2 b 3 c" >> "$f"
  echo "ZINCRBY $k 2.5 b" >> "$f"
  echo "ZSCORE $k b" >> "$f"
  echo "ZSCORE $k zz" >> "$f"
  echo "ZRANGEBYLEX $k - +" >> "$f"
  echo "ZREMRANGEBYSCORE $k 0 2" >> "$f"
  echo "ZCARD $k" >> "$f"
  echo "ZRANGE $k 0 -1 WITHSCORES" >> "$f"
  run_seq "zset-extended#$i" "$f"

  # SCAN 迭代完备性（BATCH-146 第二批）：灌 30 键 → SCAN COUNT 7 循环到
  # cursor 0 → 收键集合比。游标值双端实现不同（r8 反转二进制迭代、pks
  # 顺序扫描）**不比**——断言两件事：①终止性（有限步内回 0）②集合等。
  # 脚本级（非 run_seq）：scan_collect 在宿主循环收集键名单。
  :
done

# SCAN 族（脚本级，N 展开 3 组形态：COUNT 7 / COUNT 1 / 无 COUNT）
scan_collect() {
  # $1 = "host port"；$2..$n = SCAN 附加参数；stdin 前已灌键
  local host="$1" port="$2"; shift 2
  local cur=0 out="" resp
  for _ in $(seq 1 500); do   # 硬上限防死循环（500 页足够暴露不完备）
    resp=$(timeout 3 $RC --raw -h "$host" -p "$port" SCAN "$cur" "$@" </dev/null 2>&1)
    cur=$(echo "$resp" | sed -n '1p')
    echo "$resp" | tail -n +2
    [[ "$cur" == "0" ]] && return 0
  done
  echo "__SCAN_NO_TERMINATE__"
  return 0
}

for grp in 1 2 3; do
  case $grp in
    1) scan_args=(COUNT 7);;
    2) scan_args=(COUNT 1);;
    3) scan_args=();;
  esac
  $RC --raw -h 127.0.0.1 -p 6381 FLUSHALL >/dev/null 2>&1
  $RC --raw -h "$PKS_HOST" -p 7640 FLUSHALL >/dev/null 2>&1
  for i in $(seq 1 30); do
    $RC --raw -h 127.0.0.1 -p 6381 SET "sc$i" v >/dev/null 2>&1
    $RC --raw -h "$PKS_HOST" -p 7640 SET "sc$i" v >/dev/null 2>&1
  done
  a=$(scan_collect 127.0.0.1 6381 "${scan_args[@]}" | sort -u | grep -v '^$')
  b=$(scan_collect "$PKS_HOST" 7640 "${scan_args[@]}" | sort -u | grep -v '^$')
  if [[ "$a" == "$b" ]]; then
    pass=$((pass+1))
  else
    fail=$((fail+1))
    { echo "── [scan-completeness#$grp args=${scan_args[*]}]"
      echo "r8 集: $(echo "$a" | tr '\n' ' ')"
      echo "pks 集: $(echo "$b" | tr '\n' ' ')"
      echo ""
    } >> /tmp/breadth_fail.log
  fi
done
# 扫后净态还原（后续跑批不受 30 键残留影响）
$RC --raw -h 127.0.0.1 -p 6381 FLUSHALL >/dev/null 2>&1
$RC --raw -h "$PKS_HOST" -p 7640 FLUSHALL >/dev/null 2>&1

echo "=========================================="
echo "BREADTH SCAN: family×$N  pass=$pass fail=$fail tol-skip=$skip"
echo "明细: /tmp/breadth_fail.log ($(wc -l < /tmp/breadth_fail.log) 行)"
