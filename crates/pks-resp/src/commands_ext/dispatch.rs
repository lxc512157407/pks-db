use super::*;
/// dispatch 转发入口。返回 Some(reply) 表示命令已处理，None 表示未知命令。
pub fn dispatch(h: &crate::handlers::RespHandler, name: &str, rest: &[Vec<u8>]) -> Option<Reply> {
    match name {
        // 事务桥接（A.16）
        "multi" => Some(cmd_multi(h)),
        "exec" => Some(cmd_exec(h)),
        "discard" => Some(cmd_discard(h)),
        // BATCH-132：WATCH/UNWATCH（乐观 CAS；MULTI 内 WATCH 由 cmd_watch 拒绝）
        "watch" => Some(cmd_watch(h, rest)),
        "unwatch" => Some(cmd_unwatch(h)),
        // Pub/Sub 桥接（A.17）：订阅类命令由 pubsub_intercept 做事务态守卫后
        // 落到这里执行；PUBLISH 可入 MULTI 队列（Redis 语义）
        "subscribe" => Some(cmd_subscribe(h, rest)),
        "unsubscribe" => Some(cmd_unsubscribe(h, rest)),
        "psubscribe" => Some(cmd_psubscribe(h, rest)),
        "punsubscribe" => Some(cmd_punsubscribe(h, rest)),
        "publish" => Some(cmd_publish(h, rest)),
        "pubsub" => Some(cmd_pubsub(h, rest)),
        // 认证桥接（A.18）：NOAUTH 拦截在 handlers dispatch 顶部放行 auth 后到此
        "auth" => Some(cmd_auth(h, rest)),
        // 字符串扩展
        "incr" => Some(cmd_incr(h, rest, 1)),
        "decr" => Some(cmd_incr(h, rest, -1)),
        "incrby" => Some(cmd_incrby(h, rest)),
        "decrby" => Some(cmd_decrby(h, rest)),
        "append" => Some(cmd_append(h, rest)),
        "strlen" => Some(cmd_strlen(h, rest)),
        "mset" => Some(cmd_mset(h, rest)),
        "mget" => Some(cmd_mget(h, rest)),
        "getset" => Some(cmd_getset(h, rest)),
        "setnx" => Some(cmd_setnx(h, rest)),
        "getrange" => Some(cmd_getrange(h, rest)),
        "setrange" => Some(cmd_setrange(h, rest)),
        // BATCH-129：BITMAP 族（string 的位视图）
        "setbit" => Some(cmd_setbit(h, rest)),
        "getbit" => Some(cmd_getbit(h, rest)),
        "bitcount" => Some(cmd_bitcount(h, rest)),
        "bitpos" => Some(cmd_bitpos(h, rest)),
        "bitop" => Some(cmd_bitop(h, rest)),
        // BATCH-130：HyperLogLog 族（稠密 16384×6bit，MurmurHash64A 同 Redis）
        "pfadd" => Some(cmd_pfadd(h, rest)),
        "pfcount" => Some(cmd_pfcount(h, rest)),
        "pfmerge" => Some(cmd_pfmerge(h, rest)),
        // BATCH-131：阻塞弹出（dispatch 侧非阻塞 fallback——MULTI/EXEC 内与
        // 未经 serve 异步拦截的路径；空列表回 NullArray）
        "blpop" => Some(cmd_blpop_nb(h, "blpop", rest)),
        "brpop" => Some(cmd_blpop_nb(h, "brpop", rest)),
        "rename" => Some(cmd_rename(h, rest)),
        "renamenx" => Some(cmd_renamenx(h, rest)),
        "type" => Some(cmd_type(h, rest)),
        "flushdb" => Some(cmd_flushdb(h)),
        // Hash
        "hset" => Some(cmd_hset(h, rest)),
        "hget" => Some(cmd_hget(h, rest)),
        "hdel" => Some(cmd_hdel(h, rest)),
        "hgetall" => Some(cmd_hgetall(h, rest)),
        "hlen" => Some(cmd_hlen(h, rest)),
        "hmget" => Some(cmd_hmget(h, rest)),
        "hsetnx" => Some(cmd_hsetnx(h, rest)),
        "hincrbyfloat" => Some(cmd_hincrbyfloat(h, rest)),
        "hkeys" => Some(cmd_hkeys(h, rest)),
        "hvals" => Some(cmd_hvals(h, rest)),
        "hexists" => Some(cmd_hexists(h, rest)),
        "hincrby" => Some(cmd_hincrby(h, rest)),
        // List
        "lpush" => Some(cmd_lpush(h, rest)),
        "rpush" => Some(cmd_rpush(h, rest)),
        "lpop" => Some(cmd_lpop(h, rest, true)),
        "rpop" => Some(cmd_lpop(h, rest, false)),
        "lrange" => Some(cmd_lrange(h, rest)),
        "llen" => Some(cmd_llen(h, rest)),
        "lindex" => Some(cmd_lindex(h, rest)),
        "ltrim" => Some(cmd_ltrim(h, rest)),
        "lset" => Some(cmd_lset(h, rest)),
        // Stream（BATCH-138 / plan70 Phase A；XREAD 的 BLOCK 形态由 serve 层拦截）
        "xadd" => Some(cmd_xadd(h, rest)),
        "xlen" => Some(cmd_xlen(h, rest)),
        "xrange" => Some(cmd_xrange(h, rest, false)),
        "xrevrange" => Some(cmd_xrange(h, rest, true)),
        "xread" => Some(cmd_xread(h, rest)),
        "xdel" => Some(cmd_xdel(h, rest)),
        "xtrim" => Some(cmd_xtrim(h, rest)),
        // 消费者组（BATCH-139 / plan70 Phase A+；XREADGROUP BLOCK 由 serve 层拦截）
        "xgroup" => Some(cmd_xgroup(h, rest)),
        "xreadgroup" => Some(cmd_xreadgroup(h, rest)),
        "xack" => Some(cmd_xack(h, rest)),
        "xpending" => Some(cmd_xpending(h, rest)),
        // 收敛补齐：XCLAIM/XAUTOCLAIM（PEL 划权）+ SORT/OBJECT（key 面）
        "xclaim" => Some(cmd_xclaim(h, rest)),
        "xautoclaim" => Some(cmd_xautoclaim(h, rest)),
        "sort" => Some(cmd_sort(h, rest)),
        "object" => Some(cmd_object(h, rest)),
        "linsert" => Some(cmd_linsert(h, rest)),
        "lrem" => Some(cmd_lrem(h, rest)),
        // LPOS：元素位置查询（BATCH-146 广度差分补命令面）
        "lpos" => Some(cmd_lpos(h, rest)),
        "rpoplpush" => Some(cmd_rpoplpush(h, rest)),
        // Set
        "sadd" => Some(cmd_sadd(h, rest)),
        "srem" => Some(cmd_srem(h, rest)),
        "smembers" => Some(cmd_smembers(h, rest)),
        "sismember" => Some(cmd_sismember(h, rest)),
        "scard" => Some(cmd_scard(h, rest)),
        "sinter" => Some(cmd_sinter(h, rest)),
        "sunion" => Some(cmd_sunion(h, rest)),
        "sdiff" => Some(cmd_sdiff(h, rest)),
        // ZSet
        "zadd" => Some(cmd_zadd(h, rest)),
        "zrange" => Some(cmd_zrange(h, rest)),
        "zrevrange" => Some(cmd_zrevrange(h, rest)),
        "zscore" => Some(cmd_zscore(h, rest)),
        "zcard" => Some(cmd_zcard(h, rest)),
        "zrem" => Some(cmd_zrem(h, rest)),
        "zincrby" => Some(cmd_zincrby(h, rest)),
        "zrank" => Some(cmd_zrank(h, rest, false)),
        "zrevrank" => Some(cmd_zrank(h, rest, true)),
        "zrangebyscore" => Some(cmd_zrangebyscore(h, rest, false)),
        // ZRANGEBYLEX/ZREVRANGEBYLEX：字典序区间（BATCH-146 广度差分补命令面）
        "zrangebylex" => Some(cmd_zrangebylex(h, rest, false)),
        "zrevrangebylex" => Some(cmd_zrangebylex(h, rest, true)),
        "zrevrangebyscore" => Some(cmd_zrangebyscore(h, rest, true)),
        "zcount" => Some(cmd_zcount(h, rest)),
        // TTL
        "expire" => Some(cmd_expire(h, rest, false)),
        "pexpire" => Some(cmd_expire(h, rest, true)),
        // EXPIREAT/PEXPIREAT：unix 秒/毫秒时间戳形（BATCH-146 广度差分
        // 补命令面——r8 有 pks 无）
        "expireat" => Some(cmd_expireat(h, rest, false)),
        "pexpireat" => Some(cmd_expireat(h, rest, true)),
        "ttl" => Some(cmd_ttl(h, rest, false)),
        "pttl" => Some(cmd_ttl(h, rest, true)),
        "persist" => Some(cmd_persist(h, rest)),
        "setex" => Some(cmd_setex(h, rest, false)),
        "psetex" => Some(cmd_setex(h, rest, true)),
        // SHUTDOWN（A.11）：回 +OK 后置关闭信号——serve 层 ticker 轮询到即
        // flush 引擎退出（优雅关闭防硬杀丢尾部写）。SAVE/NOSAVE 子参数接受
        // 但统一走 flush（P2 简化）。
        "shutdown" => {
            h.shutdown.store(true, std::sync::atomic::Ordering::Release);
            Some(Reply::ok())
        }
        // TTL 感知版的核心命令（覆盖 handlers.rs 原有逻辑）
        "get" => Some(cmd_get_ttl_aware(h, rest)),
        "del" => Some(cmd_del_ttl_aware(h, rest)),
        "keys" => Some(cmd_keys_filtered(h, rest)),
        "scan" => Some(cmd_scan_filtered(h, rest)),
        "dbsize" => Some(cmd_dbsize_filtered(h)),
        // A.20 纯命令面补齐
        "unlink" => Some(cmd_unlink(h, rest)),
        "touch" => Some(cmd_touch(h, rest)),
        "getdel" => Some(cmd_getdel(h, rest)),
        "randomkey" => Some(cmd_randomkey(h)),
        "flushall" => Some(cmd_flushall(h)),
        "expiretime" => Some(cmd_expiretime(h, rest, false)),
        "pexpiretime" => Some(cmd_expiretime(h, rest, true)),
        "copy" => Some(cmd_copy(h, rest)),
        "move" => Some(cmd_move(h, rest)),
        "incrbyfloat" => Some(cmd_incrbyfloat(h, rest)),
        "msetnx" => Some(cmd_msetnx(h, rest)),
        "substr" => Some(cmd_getrange(h, rest)),
        "lpushx" => Some(cmd_lpushx(h, rest, true)),
        "rpushx" => Some(cmd_lpushx(h, rest, false)),
        "lmove" => Some(cmd_lmove(h, rest)),
        "hstrlen" => Some(cmd_hstrlen(h, rest)),
        "hmset" => Some(cmd_hmset(h, rest)),
        "hscan" => Some(cmd_hscan(h, rest)),
        "smove" => Some(cmd_smove(h, rest)),
        "smismember" => Some(cmd_smismember(h, rest)),
        "srandmember" => Some(cmd_srandmember(h, rest)),
        "spop" => Some(cmd_spop(h, rest)),
        "sscan" => Some(cmd_sscan(h, rest)),
        "sinterstore" => Some(cmd_set_op_store(h, rest, 0)),
        "sunionstore" => Some(cmd_set_op_store(h, rest, 1)),
        "sdiffstore" => Some(cmd_set_op_store(h, rest, 2)),
        "zpopmin" => Some(cmd_zpopminmax(h, rest, true)),
        "zpopmax" => Some(cmd_zpopminmax(h, rest, false)),
        "zmscore" => Some(cmd_zmscore(h, rest)),
        "zremrangebyrank" => Some(cmd_zremrangebyrank(h, rest)),
        "zremrangebyscore" => Some(cmd_zremrangebyscore(h, rest)),
        "zscan" => Some(cmd_zscan(h, rest)),
        "info" => Some(cmd_info(h, rest)),
        "config" => Some(cmd_config(h, rest)),
        "time" => Some(cmd_time(h)),
        "client" => Some(cmd_client(h, rest)),
        // 未知命令
        _ => None,
    }
}

pub(crate) fn io(h: &crate::handlers::RespHandler) -> stru::StructureIo<'_> {
    stru::StructureIo::new(&h.engine, h.db_ns())
}

/// TTL 索引版过期检查：索引 miss → 未过期（无 TTL）；命中且过 deadline →
/// 执行删除（主键+结构键+TTL 键+索引项）。
/// A.9 空表免锁快判：ttl_any=false 时连 RwLock 读锁都不拿（无 TTL 工作负载
/// 的 GET 热路径零锁）。
pub(crate) fn expire_if_due_indexed(h: &crate::handlers::RespHandler, key: &[u8]) -> bool {
    if !h.ttl_any.load(std::sync::atomic::Ordering::Acquire) {
        return false; // 索引空：无任何 TTL key，免锁免引擎点查
    }
    {
        let idx = h.ttl_index.read();
        match idx.get(&h.db.load(std::sync::atomic::Ordering::Acquire))
            .and_then(|m| m.get(key))
        {
            None => return false, // 无 TTL：免引擎点查
            Some(&deadline) => {
                if stru::now_ms() < deadline {
                    return false;
                }
            }
        }
    }
    expire_delete(h, h.db.load(std::sync::atomic::Ordering::Acquire), key);
    true
}

/// 过期删除体（惰性路径与主动扫描共用）：删主键 + 4 类结构键 + TTL 键 +
/// 索引项；索引清空时回写 ttl_any。
/// `db` 显式传参（A.19）：惰性路径传连接当前库；后台扫描传索引桶的库
///（sweeper handler 自己的 db 游标恒 0，不能用作删除目标）。
/// plan56 P0 级联修复：改走 delete_user_key 全量清除（主键 + TAG 头 +
/// chunk 尾片 + member key + 计数器 + 树）——原实现只删 TAG 头键，
/// 过期 zset/hash 的 member key 残留会让同名重建复活旧分 + 计数器
/// 陈旧（与 DEL 级联面同构，29-🔴-9 同族）。
pub(crate) fn expire_delete(h: &crate::handlers::RespHandler, db: u8, key: &[u8]) {
    let ns = crate::handlers::DB_NS[db as usize];
    let io = stru::StructureIo::new(&h.engine, ns);
    io.delete_user_key(key);
    let _ = io.ttl_clear(key);
    let mut idx = h.ttl_index.write();
    let now_empty = match idx.get_mut(&db) {
        Some(m) => {
            m.remove(key);
            if m.is_empty() {
                idx.remove(&db);
                true
            } else {
                false
            }
        }
        None => true,
    };
    if now_empty && idx.is_empty() {
        // 写锁内确认真空再回 false（保守：并发 ttl_set 置 true 在锁前）
        h.ttl_any.store(false, std::sync::atomic::Ordering::Release);
    }
}

/// TTL 主动过期扫描（A.11）：周期遍历 ttl_index 清理已过 deadline 的冷 key。
/// 惰性删除只清"被访问的 key"——冷 key 不访问就永远滞留内存；本扫描每
/// TICK_MS 一轮，单轮上限 MAX_PER_SWEEP 条（防大索引长持写锁）。
/// 返回本轮清理数（serve 的后台 ticker 调用；测试直接调用）。
/// A.19：跨全部 db 桶扫描，删除按桶的 db 定位 ns。
pub fn sweep_expired(h: &crate::handlers::RespHandler) -> usize {
    if !h.ttl_any.load(std::sync::atomic::Ordering::Acquire) {
        return 0;
    }
    let now = stru::now_ms();
    // 读锁内收集到期 (db, key)（短持），删除在锁外逐条（expire_delete 自管锁）
    let due: Vec<(u8, Vec<u8>)> = {
        let idx = h.ttl_index.read();
        idx.iter()
            .flat_map(|(&db, m)| m.iter().map(move |(k, d)| (db, k.clone(), *d)))
            .filter(|(_, _, deadline)| now >= *deadline)
            .map(|(db, k, _)| (db, k))
            .take(MAX_PER_SWEEP)
            .collect()
    };
    for (db, key) in &due {
        expire_delete(h, *db, key);
    }
    due.len()
}

/// 单轮扫描上限：写锁分段防大索引阻塞写命令
pub(crate) const MAX_PER_SWEEP: usize = 512;

/// 设 TTL（写引擎真身 + 索引同步）。置 any 在拿写锁**前**——宁可后续
/// 多拿一次读锁，不可让并发 GET 在空表判 false 时漏掉刚设的 TTL。
pub(crate) fn ttl_set(h: &crate::handlers::RespHandler, key: &[u8], deadline_ms: u64) -> Result<(), String> {
    io(h).ttl_store(key, deadline_ms)?;
    h.ttl_any.store(true, std::sync::atomic::Ordering::Release);
    h.ttl_index
        .write()
        .entry(h.db.load(std::sync::atomic::Ordering::Acquire))
        .or_default()
        .insert(key.to_vec(), deadline_ms);
    Ok(())
}

/// 清 TTL（PERSIST/DEL 级联）
pub(crate) fn ttl_drop(h: &crate::handlers::RespHandler, key: &[u8]) {
    let _ = io(h).ttl_clear(key);
    let db = h.db.load(std::sync::atomic::Ordering::Acquire);
    let mut idx = h.ttl_index.write();
    let now_empty = match idx.get_mut(&db) {
        Some(m) => {
            m.remove(key);
            if m.is_empty() {
                idx.remove(&db);
                true
            } else {
                false
            }
        }
        None => true,
    };
    if now_empty && idx.is_empty() {
        h.ttl_any.store(false, std::sync::atomic::Ordering::Release);
    }
}

/// 读剩余 TTL（索引优先；miss 时也查一次引擎——容忍索引与真身的短暂
/// 不一致窗口：EXPIRE 经 ttl_set 双写，正常路径不漂移）
pub(crate) fn ttl_remaining(h: &crate::handlers::RespHandler, key: &[u8]) -> Option<u64> {
    if let Some(&d) = h
        .ttl_index
        .read()
        .get(&h.db.load(std::sync::atomic::Ordering::Acquire))
        .and_then(|m| m.get(key))
    {
        return Some(d);
    }
    io(h).ttl_load(key)
}

pub(crate) fn ensure_ns(h: &crate::handlers::RespHandler) -> Result<(), Reply> {
    // 复用 handlers 的 ns_ready 缓存版（v7d：无缓存的 create_namespace 每次写
    // ns frame，SET 掉到 ~1.3K ops/s）
    h.ensure_ns().map_err(Reply::err)
}

/// 检查用户键是否以保留前缀开头（内部键冲突防护）
pub(crate) fn check_not_reserved(key: &[u8]) -> Result<(), Reply> {
    if stru::is_reserved_key(key) {
        return Err(Reply::err("key contains reserved prefix"));
    }
    Ok(())
}

/// BATCH-146 读侧类型闸门：结构**读**命令对"存在但形态不符"的键报
/// WRONGTYPE（Redis 同款；差分实测 HGET/LRANGE 对 string 键曾返空）。
/// 键不存在放行（nil 语义）；相符放行。写侧闸门在 StructureIo::store。
pub(crate) fn wrongtype_if_present(
    h: &crate::handlers::RespHandler,
    key: &[u8],
    want: u8,
) -> Result<(), Reply> {
    if let Err(msg) = io(h).wrongtype_guard(want, key) {
        // WRONGTYPE 是协议错误码词（raw_err 不加 ERR 前缀——客户端按
        // 错误码分派，BATCH-146 差分对拍：r8 报 `-WRONGTYPE …`）
        return Err(Reply::raw_err(msg));
    }
    Ok(())
}
