//! RESP 扩展命令：Hash / List / Set / ZSet / TTL / 字符串扩展。
//!
//! 与 handlers.rs 分离原因：
//! - handlers.rs 是同事活跃 WIP 域，冲突频繁
//! - 新命令全部放这里，handlers.rs 只做一处最小转发（dispatch）
//!
//! TTL 设计：
//! - 惰性过期：每次 GET/DEL 前查 TTL 键，过期则删除 string 键 + TTL 键 + 全部结构键
//! - 内部键过滤：KEYS/SCAN 返回前过滤掉 0x01-0x05 前缀的内部键

use pks_bitcask::bitcask::engine::PksEngine;

use crate::codec::{Command, Reply};
use crate::structures as stru;

// ============ 入口：从 handlers 转发 ============

/// MULTI/EXEC 连接级状态（plan43 A.16 桥接）。
/// Redis 事务本质 = "命令入队 + EXEC 原子顺序执行 + 无回滚"——与本引擎的
/// 顺序应用模型天然匹配，桥接而非模仿。
/// 非 Arc：每连接独立事务态，clone_shallow 时 fresh（见 serve.rs）。
/// Mutex 包装：tokio::spawn 要求 future Send（handler 随连接 task move），
/// parking_lot 无竞争锁 ~20ns，MULTI 外的命令仅 is_some() 判定一次。
#[derive(Default)]
pub(crate) struct MultiState {
    /// Some(queue) = MULTI 态（已开启事务）；None = 非事务态
    pub queue: parking_lot::Mutex<Option<Vec<crate::codec::Command>>>,
    /// EXEC 排水中标记（A.17）：EXEC 内逐条 dispatch 不做订阅态拦截——
    /// 真 Redis 实测（2026-09-21，8.10.2）：MULTI,SUBSCRIBE,PUBLISH,EXEC
    /// 中 PUBLISH 照常执行（EXEC 中途进入订阅态不影响同批排队命令）
    pub executing: std::sync::atomic::AtomicBool,
}

/// MULTI 态下仍直接执行的控制命令（Redis 协议规定）
const MULTI_CTRL: [&str; 6] = ["multi", "exec", "discard", "watch", "unwatch", "quit"];

/// 流水线 SET 攒批上限。必须低于引擎 insert_many 的字段索引 bulk 阈值
///（pks-bitcask engine/insert.rs FIDX_BULK_THRESHOLD = 2048）——保证攒批
/// 路径与单条路径的字段索引维护语义完全一致，不触发跳索引的 dirty 模式。
const SET_BATCH_MAX: usize = 256;

/// 合法 arity 的 SET（args = ["SET", key, value]）。arity 错误的 SET 不入批，
/// 走单发路径拿到与逐条语义一致的参数错误。
fn is_bare_set(cmd: &Command) -> bool {
    cmd.args.len() == 3 && cmd.args[0].as_slice().eq_ignore_ascii_case(b"set")
}

/// 批分发入口（流水线模式）：连续合法 SET 攒成一次 insert_many（region
/// append / 主键索引 / live_keys / 字段索引各一次批量化），其余命令单发。
/// 批失败整批回退逐条 insert——SET 覆盖语义下重放幂等，保住"每条独立成败"。
impl crate::handlers::RespHandler {
    /// TTL 索引重建（A.10，serve 启动时调用）：全量扫描引擎内 TAG_TTL 键
    /// 回填 ttl_index + ttl_any。持久化模式重启后内存索引丢失但引擎真身
    /// 仍在——不重建则 EXPIRE 过的 key 永不过期（语义静默丢失）。
    /// 已过期的 key 不入索引（首次访问走引擎真身删除——保持惰性语义，
    /// 启动不做全库删除风暴）。
    /// A.19：遍历全部 16 库（ns 不存在即空，免建），索引按 db 分桶。
    pub fn rebuild_ttl_index(&self) {
        let mut count = 0usize;
        for (db, ns) in crate::handlers::DB_NS.iter().enumerate() {
            let Ok(pairs) = self.engine.iter(ns) else {
                continue;
            };
            let mut idx = self.ttl_index.write();
            for (k, v) in pairs {
                // TAG_TTL 键 = 0x05 前缀 + user_key；值 = 8 字节 BE deadline。
                // 已过期的也入索引（实测教训 2026-09-21：丢弃过期键会让
                // ttl_any=false，重启后冷 key 永不过期）——实际删除由惰性
                // 路径/sweep 分担（MAX_PER_SWEEP=512/轮），启动不做删除风暴。
                if k.first() == Some(&stru::TAG_TTL) && v.len() == 8 {
                    let deadline = u64::from_be_bytes(v.try_into().unwrap());
                    idx.entry(db as u8).or_default().insert(k[1..].to_vec(), deadline);
                    count += 1;
                }
            }
        }
        if count > 0 {
            self.ttl_any.store(true, std::sync::atomic::Ordering::Release);
            tracing::info!(count, "TTL index rebuilt from persistent engine");
        }
    }

    pub fn dispatch_chunk(&self, mut cmds: Vec<Command>, out: &mut Vec<Reply>) {
        // 认证态禁攒批（A.18）：SET 攒批路径绕过 dispatch 顶部 NOAUTH 拦截
        if self.auth_token.is_some()
            && !self.authenticated.load(std::sync::atomic::Ordering::Acquire)
        {
            for c in cmds.drain(..) {
                out.push(self.dispatch(&c));
            }
            return;
        }
        // MULTI 态禁攒批（A.16）：SET 攒批路径绕过 dispatch 的入队拦截，
        // 会把事务内 SET 直接落库——正确性优先于吞吐，全走 dispatch。
        // 订阅态同（A.17）：SET 攒批绕过订阅态白名单拦截。
        if self.multi.queue.lock().is_some() || self.pubsub.is_subscribed() {
            for c in cmds.drain(..) {
                out.push(self.dispatch(&c));
            }
            self.drain_pubsub(out);
            return;
        }
        if cmds.len() == 1 {
            out.push(self.dispatch(&cmds[0]));
            self.drain_pubsub(out);
            return;
        }
        let mut i = 0;
        while i < cmds.len() {
            if is_bare_set(&cmds[i]) {
                let mut j = i + 1;
                while j < cmds.len() && j - i < SET_BATCH_MAX && is_bare_set(&cmds[j]) {
                    j += 1;
                }
                self.cmd_set_batch(&mut cmds[i..j], out);
                i = j;
            } else {
                out.push(self.dispatch(&cmds[i]));
                i += 1;
            }
        }
        self.drain_pubsub(out);
    }

    /// 把本连接收到的 Pub/Sub 消息追加到本批回复尾部（A.17）。
    /// PUBLISH 由其他连接投进本连接 receiver，这里随批写出（Redis 的推送
    /// 语义：消息与命令回复共用同一连接流）。
    fn drain_pubsub(&self, out: &mut Vec<Reply>) {
        if !self.pubsub.is_subscribed() {
            return;
        }
        let mut rx = self.pubsub.receiver.lock();
        while let Ok(msg) = rx.try_recv() {
            out.push(msg);
        }
    }

    /// 连续 SET 批执行；失败回退逐条（NeedGrow 契约 = "Retry with smaller batch"）
    fn cmd_set_batch(&self, cmds: &mut [Command], out: &mut Vec<Reply>) {
        if let Err(e) = self.ensure_ns() {
            for _ in cmds.iter() {
                out.push(Reply::err(e.clone()));
            }
            return;
        }
        let pairs: Vec<(Vec<u8>, Vec<u8>)> = cmds
            .iter_mut()
            .map(|c| {
                // is_bare_set 已保证 arity，直接拿所有权免拷贝
                let mut args = std::mem::take(&mut c.args);
                let value = args.pop().expect("bare set arity");
                let key = args.pop().expect("bare set arity");
                (key, value)
            })
            .collect();
        match self.engine.insert_many(self.db_ns(), &pairs) {
            Ok(_) => {
                for _ in &pairs {
                    out.push(Reply::ok());
                }
            }
            Err(_) => {
                for (k, v) in &pairs {
                    out.push(match self.engine.insert(self.db_ns(), k, v) {
                        Ok(_) => Reply::ok(),
                        Err(e) => Reply::err(format!("set failed: {e:?}")),
                    });
                }
            }
        }
    }
}

/// MULTI 态拦截（A.16）：非控制命令入队返 +QUEUED。由 handlers.rs dispatch
/// **最顶部**调用（原生分支命令 SET/GET/DEL 也必须拦——它们不经过本模块
/// 的 dispatch fallback）。EXEC 内递归调用 dispatch 时队列已 take()，不拦。
pub fn multi_intercept(
    h: &crate::handlers::RespHandler,
    name: &str,
    rest: &[Vec<u8>],
) -> Option<Reply> {
    if !h.multi.queue.lock().is_some() || MULTI_CTRL.contains(&name) {
        return None;
    }
    let mut args = Vec::with_capacity(1 + rest.len());
    args.push(name.as_bytes().to_vec());
    args.extend(rest.iter().cloned());
    if let Some(q) = h.multi.queue.lock().as_mut() {
        q.push(crate::codec::Command { args });
    }
    Some(Reply::Simple("QUEUED".into()))
}

/// dispatch 转发入口。返回 Some(reply) 表示命令已处理，None 表示未知命令。
pub fn dispatch(h: &crate::handlers::RespHandler, name: &str, rest: &[Vec<u8>]) -> Option<Reply> {
    match name {
        // 事务桥接（A.16）
        "multi" => Some(cmd_multi(h)),
        "exec" => Some(cmd_exec(h)),
        "discard" => Some(cmd_discard(h)),
        "watch" | "unwatch" => Some(Reply::err(
            "WATCH/UNWATCH is not supported by this server (CAS semantics unavailable)",
        )),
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
        "linsert" => Some(cmd_linsert(h, rest)),
        "lrem" => Some(cmd_lrem(h, rest)),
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
        "zrevrangebyscore" => Some(cmd_zrangebyscore(h, rest, true)),
        "zcount" => Some(cmd_zcount(h, rest)),
        // TTL
        "expire" => Some(cmd_expire(h, rest, false)),
        "pexpire" => Some(cmd_expire(h, rest, true)),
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

// ============ Helper ============

fn io(h: &crate::handlers::RespHandler) -> stru::StructureIo<'_> {
    stru::StructureIo::new(&h.engine, h.db_ns())
}

// ============ TTL 内存索引（A.8，A.19 per-db 分桶）============
//
// GET/结构读热路径的 expire_if_due 原先每次过引擎 TTL 键点查（含
// advise_all 双跳），无 TTL 的 key 也付这个税——实测 GET 3.9M→2.5M。
// ttl_index 只记带 TTL 的 key：miss（绝大多数）直接跳过引擎检查。
// 引擎内 TAG_TTL 键仍是持久真身，索引纯加速。
// A.19：外层按 db 分桶——db0/db1 同名 key 的 TTL 互不串扰（引擎真身
// 天然 per-db，内存索引必须同构，否则跨库误删）。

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
fn expire_delete(h: &crate::handlers::RespHandler, db: u8, key: &[u8]) {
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
const MAX_PER_SWEEP: usize = 512;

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
fn ttl_remaining(h: &crate::handlers::RespHandler, key: &[u8]) -> Option<u64> {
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

fn ensure_ns(h: &crate::handlers::RespHandler) -> Result<(), Reply> {
    // 复用 handlers 的 ns_ready 缓存版（v7d：无缓存的 create_namespace 每次写
    // ns frame，SET 掉到 ~1.3K ops/s）
    h.ensure_ns().map_err(Reply::err)
}

/// 检查用户键是否以保留前缀开头（内部键冲突防护）
fn check_not_reserved(key: &[u8]) -> Result<(), Reply> {
    if stru::is_reserved_key(key) {
        return Err(Reply::err("key contains reserved prefix"));
    }
    Ok(())
}

// ============ 字符串扩展 ============

fn cmd_incr(h: &crate::handlers::RespHandler, rest: &[Vec<u8>], delta: i64) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments");
    }
    // ensure_ns 提前：ns 不存在时 engine.get 返回 NamespaceNotFound 而非 Ok(None)
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    match h.engine.get(h.db_ns(), &rest[0]) {
        Ok(Some(v)) => {
            let cur: i64 = match String::from_utf8_lossy(&v).parse() {
                Ok(n) => n,
                Err(_) => return Reply::err("value is not an integer or out of range"),
            };
            let new = cur.wrapping_add(delta);
            match h.engine.insert(h.db_ns(), &rest[0], new.to_string().as_bytes()) {
                Ok(_) => Reply::Integer(new),
                Err(e) => Reply::err(format!("incr failed: {e:?}")),
            }
        }
        Ok(None) => {
            let new = delta;
            match h.engine.insert(h.db_ns(), &rest[0], new.to_string().as_bytes()) {
                Ok(_) => Reply::Integer(new),
                Err(e) => Reply::err(format!("incr failed: {e:?}")),
            }
        }
        Err(_) => Reply::err("get failed"),
    }
}

fn cmd_incrby(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'incrby'");
    }
    let Ok(delta) = String::from_utf8_lossy(&rest[1]).parse::<i64>() else {
        return Reply::err("value is not an integer or out of range");
    };
    cmd_incr(h, &rest[..1], delta)
}

fn cmd_decrby(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'decrby'");
    }
    let Ok(delta) = String::from_utf8_lossy(&rest[1]).parse::<i64>() else {
        return Reply::err("value is not an integer or out of range");
    };
    cmd_incr(h, &rest[..1], delta.wrapping_neg())
}

fn cmd_append(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'append'");
    }
    let (key, val) = (&rest[0], &rest[1]);
    let old = h.engine.get(h.db_ns(), key).ok().flatten().unwrap_or_default();
    let mut combined = old;
    combined.extend_from_slice(val);
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    match h.engine.insert(h.db_ns(), key, &combined) {
        Ok(_) => Reply::Integer(combined.len() as i64),
        Err(e) => Reply::err(format!("append failed: {e:?}")),
    }
}

fn cmd_strlen(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'strlen'");
    }
    match h.engine.get(h.db_ns(), &rest[0]) {
        Ok(Some(v)) => Reply::Integer(v.len() as i64),
        _ => Reply::Integer(0),
    }
}

fn cmd_mset(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.is_empty() || rest.len() % 2 != 0 {
        return Reply::err("wrong number of arguments for 'mset'");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let pairs: Vec<(Vec<u8>, Vec<u8>)> =
        rest.chunks(2).map(|c| (c[0].clone(), c[1].clone())).collect();
    match h.engine.insert_many(h.db_ns(), &pairs) {
        Ok(_) => Reply::ok(),
        Err(_) => {
            for (k, v) in &pairs {
                if h.engine.insert(h.db_ns(), k, v).is_err() {
                    return Reply::err("mset failed");
                }
            }
            Reply::ok()
        }
    }
}

fn cmd_mget(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.is_empty() {
        return Reply::err("wrong number of arguments for 'mget'");
    }
    // TTL 惰性检查（29-🟠-12：修复前 MGET 无过期检查——过期键经 MGET 复活
    // 可见；GET 同款 expire_if_due_indexed，索引 miss 免锁零成本）。
    for key in rest {
        expire_if_due_indexed(h, key);
    }
    let keys: Vec<&[u8]> = rest.iter().map(|k| k.as_slice()).collect();
    match h.engine.get_many_option(h.db_ns(), &keys) {
        // 保位返回（含 miss 的 None）——重复 key 与 Redis 同语义（各自返回），
        // 且免 pairs→HashMap 中转的逐 key 哈希 + 键克隆。
        Ok(vals) => Reply::Array(
            vals.into_iter()
                .map(|v| match v {
                    Some(b) => Reply::Bulk(Some(b)),
                    None => Reply::Bulk(None),
                })
                .collect(),
        ),
        Err(_) => Reply::Array(rest.iter().map(|_| Reply::Bulk(None)).collect()),
    }
}

fn cmd_getset(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'getset'");
    }
    let old = h.engine.get(h.db_ns(), &rest[0]).ok().flatten();
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    match h.engine.insert(h.db_ns(), &rest[0], &rest[1]) {
        Ok(_) => Reply::Bulk(old),
        Err(e) => Reply::err(format!("getset failed: {e:?}")),
    }
}

/// SETNX key value：键不存在时设值（返 1），已存在返 0 不覆盖。
/// 检查存在性包含 string 主键 + 4 类结构键（RENAME 后结构键也被视作"已存在"）。
fn cmd_setnx(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'setnx'");
    }
    let (k, v) = (&rest[0], &rest[1]);
    if check_not_reserved(k).is_err() {
        return Reply::err("key contains reserved prefix");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    if io(h).key_any_exists(k) {
        return Reply::Integer(0);
    }
    match h.engine.insert(h.db_ns(), k, v) {
        Ok(_) => Reply::Integer(1),
        Err(e) => Reply::err(format!("setnx failed: {e:?}")),
    }
}

/// GETRANGE key start stop：start/stop 可负（-1=末位）。越界裁剪。
/// Redis 6.0+ deprecated 为 SUBSTR；GETRANGE 仍接受。
fn cmd_getrange(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 {
        return Reply::err("wrong number of arguments for 'getrange'");
    }
    expire_if_due_indexed(h, &rest[0]);
    let Some(v) = h.engine.get(h.db_ns(), &rest[0]).ok().flatten() else {
        return Reply::Bulk(None);
    };
    let Ok(start) = parse_signed(&rest[1]) else {
        return Reply::err("value is not an integer or out of range");
    };
    let Ok(stop) = parse_signed(&rest[2]) else {
        return Reply::err("value is not an integer or out of range");
    };
    let n = v.len() as isize;
    let s = if start < 0 { (n + start).max(0) } else { start.min(n) } as usize;
    let e_inclusive = if stop < 0 { n + stop } else { stop };
    let e = e_inclusive.min(n - 1);
    if (s as isize) > e {
        return Reply::Bulk(Some(b"".to_vec()));
    }
    Reply::Bulk(Some(v[s..=e as usize].to_vec()))
}

/// SETRANGE key offset value：从 offset 起覆盖 value；空位填 0。
/// 键不存在时按 offset+value.len() 创建空串后再覆盖；offset<0 报错。
fn cmd_setrange(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 {
        return Reply::err("wrong number of arguments for 'setrange'");
    }
    if check_not_reserved(&rest[0]).is_err() {
        return Reply::err("key contains reserved prefix");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let Ok(offset) = parse_signed(&rest[1]) else {
        return Reply::err("value is not an integer or out of range");
    };
    if offset < 0 {
        return Reply::err("offset is out of range");
    }
    let off = offset as usize;
    let value = &rest[2];
    let mut buf = h.engine.get(h.db_ns(), &rest[0]).ok().flatten().unwrap_or_default();
    let needed = off + value.len();
    if buf.len() < needed {
        buf.resize(needed, 0);
    }
    buf[off..off + value.len()].copy_from_slice(value);
    match h.engine.insert(h.db_ns(), &rest[0], &buf) {
        Ok(_) => Reply::Integer(buf.len() as i64),
        Err(e) => Reply::err(format!("setrange failed: {e:?}")),
    }
}

/// RENAME key newkey：src 不存在返 ERR；dst 旧值覆盖；结构键迁移。
fn cmd_rename(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'rename'");
    }
    let (src, dst) = (&rest[0], &rest[1]);
    if check_not_reserved(dst).is_err() {
        return Reply::err("key contains reserved prefix");
    }
    let ioh = io(h);
    if !ioh.key_any_exists(src) {
        return Reply::err("no such key");
    }
    ioh.delete_user_key(dst);
    ioh.rename_user_key(src, dst);
    Reply::ok()
}

/// RENAMENX key newkey：newkey 已存在返 0；迁移返 1。
fn cmd_renamenx(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'renamenx'");
    }
    let (src, dst) = (&rest[0], &rest[1]);
    if check_not_reserved(dst).is_err() {
        return Reply::err("key contains reserved prefix");
    }
    let ioh = io(h);
    if !ioh.key_any_exists(src) {
        return Reply::err("no such key");
    }
    if ioh.key_any_exists(dst) {
        return Reply::Integer(0);
    }
    ioh.rename_user_key(src, dst);
    Reply::Integer(1)
}

/// 解析有符号整数（GETRANGE/SETRANGE 共用辅助）
fn parse_signed(b: &[u8]) -> Result<isize, std::num::ParseIntError> {
    std::str::from_utf8(b)
        .map_err(|_| "0".parse::<isize>().unwrap_err())?
        .parse::<isize>()
}

// ============ 事务桥接（A.16） ============

/// MULTI：开启连接级命令队列。已开启时再次 MULTI 报错（Redis 同款）。
fn cmd_multi(h: &crate::handlers::RespHandler) -> Reply {
    let mut g = h.multi.queue.lock();
    if g.is_some() {
        return Reply::err("MULTI calls can not be nested");
    }
    *g = Some(Vec::new());
    Reply::ok()
}

/// EXEC：原子顺序执行队列（Redis 事务无回滚——单命令失败不中断后续，
/// 每条独立返回）。队列已空/未开启报错；空事务返空数组（Redis 同款）。
///
/// 隔离性边界（诚实降级）：Redis 保证 EXEC 期间其他客户端命令不插队；
/// 本实现按顺序逐条应用引擎、跨连接不加锁——连接内顺序与入队序严格一致，
/// 跨连接并发写按引擎自身并发语义交错。WATCH 级 CAS 不支持（显式报错）。
fn cmd_exec(h: &crate::handlers::RespHandler) -> Reply {
    // 取队列后立即释放锁（递归 dispatch 不可持锁）
    let queue = h.multi.queue.lock().take();
    let Some(queue) = queue else {
        return Reply::err("EXEC without MULTI");
    };
    // 排水标记：订阅态拦截在 EXEC 内不生效（见 MultiState.executing 注释）
    h.multi
        .executing
        .store(true, std::sync::atomic::Ordering::Release);
    let mut out = Vec::with_capacity(queue.len());
    for cmd in queue {
        // 必须走 handlers 完整分发（SET/GET/DEL 等原生分支命令不经过
        // commands_ext 的 fallback dispatch，走错入口会把它们判成 unknown）
        out.push(h.dispatch(&cmd));
    }
    h.multi
        .executing
        .store(false, std::sync::atomic::Ordering::Release);
    Reply::Array(out)
}

/// DISCARD：放弃事务队列。
fn cmd_discard(h: &crate::handlers::RespHandler) -> Reply {
    match h.multi.queue.lock().take() {
        Some(_) => Reply::ok(),
        None => Reply::err("DISCARD without MULTI"),
    }
}

// ============ Pub/Sub 桥接（A.17，plan43） ============

/// 连接 ID 序列：SubToken 借此归属连接（UnboundedSender 无 PartialEq，
/// 不能直接当身份用）
static PUBSUB_CONN_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// 本连接 Pub/Sub 状态（连接私有，clone_shallow 时 fresh——serve.rs）。
/// sender 随 token 注册进 PubSubManager 订阅索引，连接断开时按 conn_id
/// 剪除死订阅；receiver 由 connection_loop 每轮批后 drain（try_recv 需
/// &mut，Mutex 包装以适配 &self 分发路径）。
pub(crate) struct PubSubState {
    /// 连接唯一 ID（订阅归属标识）
    pub id: u64,
    /// 订阅 token（channel + pattern 合一，unsubscribe 无参时全退订用）
    pub subs: parking_lot::Mutex<Vec<SubToken>>,
    /// 唯一发送端：PUBLISH 时把消息投进各订阅连接的 sender
    pub sender: tokio::sync::mpsc::UnboundedSender<Reply>,
    /// 本连接消息接收端（channel 消息 + pattern pmessage 统一入队）
    pub receiver:
        parking_lot::Mutex<tokio::sync::mpsc::UnboundedReceiver<Reply>>,
}

impl Default for PubSubState {
    fn default() -> Self {
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        Self {
            id: PUBSUB_CONN_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            subs: parking_lot::Mutex::new(Vec::new()),
            sender,
            receiver: parking_lot::Mutex::new(receiver),
        }
    }
}

impl PubSubState {
    pub fn new() -> Self {
        Self::default()
    }

    /// 有活跃订阅（channel 或 pattern 任一）即订阅态
    pub fn is_subscribed(&self) -> bool {
        !self.subs.lock().is_empty()
    }
}

/// 订阅态白名单（Redis 8.10.2 实测对齐）：仅订阅家族 + PING/QUIT 可执行；
/// PUBSUB 在订阅态**也被拒**（实测）。RESET 未实现（不在命令面，消息提及
/// 属措辞对齐）。
const PUBSUB_MODE_OK: [&str; 6] = [
    "subscribe",
    "unsubscribe",
    "psubscribe",
    "punsubscribe",
    "ping",
    "quit",
];

/// 订阅态拦截（A.17）。由 handlers.rs dispatch 在 multi_intercept **之前**
/// 调用——SET/GET 等原生分支命令在订阅态也必须拦。
/// 订阅类命令在 MULTI 内**不入此拦截**（真 Redis 实测：MULTI 内 SUBSCRIBE
/// 返 +QUEUED，EXEC 时执行）——放行交给 multi_intercept 入队。
/// 返回 Some(reply) = 直接回给客户端；None = 放行。
pub fn pubsub_intercept(
    h: &crate::handlers::RespHandler,
    name: &str,
    rest: &[Vec<u8>],
) -> Option<Reply> {
    // 订阅态白名单外拒绝（消息与 Redis 8.10.2 逐字对齐）；
    // EXEC 排水中不拦（真 Redis：同批排队命令在 EXEC 中照常执行）
    let exec_draining = h.multi.executing.load(std::sync::atomic::Ordering::Acquire);
    if h.pubsub.is_subscribed() && !exec_draining && !PUBSUB_MODE_OK.contains(&name) {
        // 容器命令名渲染对齐：真 Redis 报 'pubsub|channels'（父|子，小写）
        let display = if name == "pubsub" {
            match rest.first() {
                Some(sub) => format!(
                    "pubsub|{}",
                    String::from_utf8_lossy(sub).to_lowercase()
                ),
                None => name.to_string(),
            }
        } else {
            name.to_string()
        };
        return Some(Reply::Error(format!(
            "ERR Can't execute '{display}': only (P|S)SUBSCRIBE / (P|S)UNSUBSCRIBE / PING / QUIT / RESET are allowed in this context"
        )));
    }
    None
}

/// 单条订阅（token）：记录类型 + 名字 + 归属连接 + 发送端。
#[derive(Clone)]
pub(crate) struct SubToken {
    pub name: Vec<u8>,
    /// true = PSUBSCRIBE pattern 订阅；false = SUBSCRIBE channel 订阅
    pub pattern: bool,
    /// 归属连接 ID（退订/清理按它对账）
    pub conn_id: u64,
    pub sender: tokio::sync::mpsc::UnboundedSender<Reply>,
}

/// 全局 Pub/Sub 管理器（进程级，所有连接共享一个 Arc）。
/// 索引结构：channel 名 → 订阅 token 列表 / pattern → 订阅 token 列表。
/// parking_lot RwLock：订阅/发布频率低于读写数据路径，锁竞争可忽略。
pub struct PubSubManager {
    channels: parking_lot::RwLock<std::collections::HashMap<Vec<u8>, Vec<SubToken>>>,
    patterns: parking_lot::RwLock<std::collections::HashMap<Vec<u8>, Vec<SubToken>>>,
}

impl Default for PubSubManager {
    fn default() -> Self {
        Self {
            channels: parking_lot::RwLock::new(std::collections::HashMap::new()),
            patterns: parking_lot::RwLock::new(std::collections::HashMap::new()),
        }
    }
}

impl PubSubManager {
    pub fn new() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self::default())
    }

    /// 订阅 channel。返回订阅后该 channel 的订阅 token 数。
    pub(crate) fn subscribe(&self, name: Vec<u8>, token: SubToken) -> usize {
        let mut ch = self.channels.write();
        let list = ch.entry(name).or_default();
        list.push(token);
        list.len()
    }

    /// 订阅 pattern。同 subscribe。
    pub(crate) fn psubscribe(&self, pattern: Vec<u8>, token: SubToken) -> usize {
        let mut pat = self.patterns.write();
        let list = pat.entry(pattern).or_default();
        list.push(token);
        list.len()
    }

    /// 退订 channel（按连接 ID 对账）。返回该 channel 剩余订阅数（0 = 已无订阅者）。
    pub fn unsubscribe(&self, name: &[u8], conn_id: u64) -> usize {
        let mut ch = self.channels.write();
        let remaining = match ch.get_mut(name) {
            Some(tokens) => {
                tokens.retain(|t| t.conn_id != conn_id);
                tokens.len()
            }
            None => 0,
        };
        if remaining == 0 {
            ch.remove(name);
        }
        remaining
    }

    /// 退订 pattern（按连接 ID 对账）。
    pub fn punsubscribe(&self, pattern: &[u8], conn_id: u64) -> usize {
        let mut pat = self.patterns.write();
        let remaining = match pat.get_mut(pattern) {
            Some(tokens) => {
                tokens.retain(|t| t.conn_id != conn_id);
                tokens.len()
            }
            None => 0,
        };
        if remaining == 0 {
            pat.remove(pattern);
        }
        remaining
    }

    /// 发布消息到 channel：精确 channel 订阅 + pattern 匹配订阅统一投递。
    /// 返回值 = 收到消息的**连接数**（Redis PUBLISH 语义；同连接重复订阅
    /// 只投一份、计一）。帧型：channel 订阅 → `message` 3 元组；
    /// pattern 订阅 → `pmessage` 4 元组（pattern, channel, payload）。
    /// 同连接同时命中 channel + pattern 时两帧各收一份（Redis 同款）。
    /// `exclude_conn`：EXEC 排水期排除执行连接自身（真 Redis 8.10.2 实测
    /// 2026-09-21：MULTI,SUBSCRIBE,PUBLISH,EXEC 中 PUBLISH 返 :0——EXEC 中
    /// 的连接不同步接收推送，排队消息执行完再进推送缓冲）。
    pub fn publish(&self, channel: &[u8], message: &[u8], exclude_conn: Option<u64>) -> usize {
        let mut targets: Vec<SubToken> = Vec::new();
        {
            let ch = self.channels.read();
            if let Some(tokens) = ch.get(channel) {
                targets.extend(tokens.iter().cloned());
            }
        }
        {
            let pat = self.patterns.read();
            for (p, tokens) in pat.iter() {
                if glob_match(p, channel) {
                    targets.extend(tokens.iter().cloned());
                }
            }
        }
        let mut delivered: std::collections::HashSet<u64> = std::collections::HashSet::new();
        for token in &targets {
            if Some(token.conn_id) == exclude_conn {
                continue;
            }
            let msg = if token.pattern {
                Reply::Array(vec![
                    Reply::Bulk(Some(b"pmessage".to_vec())),
                    Reply::Bulk(Some(token.name.clone())),
                    Reply::Bulk(Some(channel.to_vec())),
                    Reply::Bulk(Some(message.to_vec())),
                ])
            } else {
                Reply::Array(vec![
                    Reply::Bulk(Some(b"message".to_vec())),
                    Reply::Bulk(Some(channel.to_vec())),
                    Reply::Bulk(Some(message.to_vec())),
                ])
            };
            if token.sender.send(msg).is_ok() {
                delivered.insert(token.conn_id);
            }
        }
        delivered.len()
    }

    /// PUBSUB NUMSUB [channel ...]
    pub fn numsub(&self, channels: &[Vec<u8>]) -> Vec<(Vec<u8>, usize)> {
        let ch = self.channels.read();
        channels
            .iter()
            .map(|c| (c.clone(), ch.get(c).map_or(0, Vec::len)))
            .collect()
    }

    /// PUBSUB CHANNELS [pattern]
    pub fn active_channels(&self, pattern: Option<&[u8]>) -> Vec<Vec<u8>> {
        let ch = self.channels.read();
        let mut names: Vec<Vec<u8>> = ch.keys().cloned().collect();
        if let Some(p) = pattern {
            names.retain(|k| glob_match(p, k));
        }
        names.sort();
        names
    }

    /// PUBSUB PATTERNS：活跃 pattern 名列表（按 Redis 8.x 语义返回 pattern 名）。
    pub fn active_patterns(&self) -> Vec<Vec<u8>> {
        let mut names: Vec<Vec<u8>> = self.patterns.read().keys().cloned().collect();
        names.sort();
        names
    }

    /// 连接断开清理：按连接 ID 剪除所有死订阅（channel + pattern）。
    pub fn cleanup_conn(&self, conn_id: u64) {
        {
            let mut ch = self.channels.write();
            for tokens in ch.values_mut() {
                tokens.retain(|t| t.conn_id != conn_id);
            }
            ch.retain(|_, v| !v.is_empty());
        }
        {
            let mut pat = self.patterns.write();
            for tokens in pat.values_mut() {
                tokens.retain(|t| t.conn_id != conn_id);
            }
            pat.retain(|_, v| !v.is_empty());
        }
    }
}

/// SUBSCRIBE channel [channel ...]：逐个注册 + 每个返一条 subscribe 确认数组。
/// 订阅态下仅允许订阅类命令（见 dispatch 的 SUBSCRIBE_MODE_OK 白名单）。
fn cmd_subscribe(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.is_empty() {
        return Reply::err("wrong number of arguments for 'subscribe'");
    }
    let mut out = Vec::with_capacity(rest.len());
    {
        let mut subs = h.pubsub.subs.lock();
        for channel in rest {
            // 重复订阅同 channel：manager 只注册一份（投递不重复），本地
            // subs 照记（nsubscriptions 计数随调用 +1，Redis 语义）
            let already = subs.iter().any(|t| !t.pattern && t.name == *channel);
            if !already {
                let token = SubToken {
                    name: channel.clone(),
                    pattern: false,
                    conn_id: h.pubsub.id,
                    sender: h.pubsub.sender.clone(),
                };
                let _n = h.pubsub_manager.subscribe(channel.clone(), token.clone());
                subs.push(token);
            }
            out.push(Reply::Array(vec![
                Reply::Bulk(Some(b"subscribe".to_vec())),
                Reply::Bulk(Some(channel.clone())),
                // nsubscriptions = 本连接订阅总数（Redis 语义）
                Reply::Integer(subs.len() as i64),
            ]));
        }
    }
    finish_sub_replies(out)
}

/// UNSUBSCRIBE [channel ...]：无参 = 退订全部 channel 订阅（pattern 不动）。
fn cmd_unsubscribe(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    let targets: Vec<Vec<u8>> = if rest.is_empty() {
        h.pubsub
            .subs
            .lock()
            .iter()
            .filter(|t| !t.pattern)
            .map(|t| t.name.clone())
            .collect()
    } else {
        rest.to_vec()
    };
    let mut out = Vec::with_capacity(targets.len());
    {
        let mut subs = h.pubsub.subs.lock();
        for channel in &targets {
            let remaining = h.pubsub_manager.unsubscribe(channel, h.pubsub.id);
            // 本连接所有该 channel 的非 pattern 订阅 token 一并移除
            subs.retain(|t| t.pattern || t.name != *channel);
            out.push(Reply::Array(vec![
                Reply::Bulk(Some(b"unsubscribe".to_vec())),
                Reply::Bulk(Some(channel.clone())),
                Reply::Integer(remaining as i64),
            ]));
        }
    }
    finish_sub_replies(out)
}

/// 订阅类命令收尾：单目标直接返回确认帧（Redis 帧型：确认是**顶层**回复，
/// dispatch 单 Reply 约束下单目标场景保持同形）；多目标包一层 Array
///（诚实降级：Redis 发 N 条顶层回复，桥接发 1 条嵌套数组，语义等价）。
fn finish_sub_replies(out: Vec<Reply>) -> Reply {
    if out.len() == 1 {
        return out.into_iter().next().unwrap_or_else(Reply::ok);
    }
    Reply::Array(out)
}

/// PSUBSCRIBE pattern [pattern ...]
fn cmd_psubscribe(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.is_empty() {
        return Reply::err("wrong number of arguments for 'psubscribe'");
    }
    let mut out = Vec::with_capacity(rest.len());
    {
        let mut subs = h.pubsub.subs.lock();
        for pattern in rest {
            // 重复 PSUBSCRIBE 同 pattern：manager 只注册一份，本地照记（同上）
            let already = subs.iter().any(|t| t.pattern && t.name == *pattern);
            if !already {
                let token = SubToken {
                    name: pattern.clone(),
                    pattern: true,
                    conn_id: h.pubsub.id,
                    sender: h.pubsub.sender.clone(),
                };
                let _n = h.pubsub_manager.psubscribe(pattern.clone(), token.clone());
                subs.push(token);
            }
            out.push(Reply::Array(vec![
                Reply::Bulk(Some(b"psubscribe".to_vec())),
                Reply::Bulk(Some(pattern.clone())),
                Reply::Integer(subs.len() as i64),
            ]));
        }
    }
    finish_sub_replies(out)
}

/// PUNSUBSCRIBE [pattern ...]：无参 = 退订全部 pattern 订阅。
fn cmd_punsubscribe(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    let targets: Vec<Vec<u8>> = if rest.is_empty() {
        h.pubsub
            .subs
            .lock()
            .iter()
            .filter(|t| t.pattern)
            .map(|t| t.name.clone())
            .collect()
    } else {
        rest.to_vec()
    };
    let mut out = Vec::with_capacity(targets.len());
    {
        let mut subs = h.pubsub.subs.lock();
        for pattern in &targets {
            let remaining = h.pubsub_manager.punsubscribe(pattern, h.pubsub.id);
            subs.retain(|t| !t.pattern || t.name != *pattern);
            out.push(Reply::Array(vec![
                Reply::Bulk(Some(b"punsubscribe".to_vec())),
                Reply::Bulk(Some(pattern.clone())),
                Reply::Integer(remaining as i64),
            ]));
        }
    }
    finish_sub_replies(out)
}

/// PUBLISH channel message：fire-and-forget 投递，返回接收连接数。
fn cmd_publish(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'publish'");
    }
    // EXEC 排水期排除执行连接自身（MultiState.executing 注释的实测语义）
    let exclude = if h.multi.executing.load(std::sync::atomic::Ordering::Acquire) {
        Some(h.pubsub.id)
    } else {
        None
    };
    let count = h.pubsub_manager.publish(&rest[0], &rest[1], exclude);
    Reply::Integer(count as i64)
}

/// AUTH [<username>] <password>——Redis 6+ 形态，用户名在前。1 参 = 仅口令；
/// 2 参 = [username, password]，仅 default 用户可过（真 Redis 8.10.2 实测：
/// 其他用户名 WRONGPASS）。
/// 认证态语义（实测）：错误密码**不清除**已认证态（只回 WRONGPASS）；
/// 服务器未配置口令时回 ERR（提示未配置）；arity 先于配置检查。
fn cmd_auth(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    use std::sync::atomic::Ordering;
    if rest.is_empty() || rest.len() > 2 {
        return Reply::err("wrong number of arguments for 'auth'");
    }
    let Some(token) = &h.auth_token else {
        // 真 Redis 8.10.2 实测原文（未配置口令时 AUTH 报此错）
        return Reply::err(
            "AUTH <password> called without any password configured for the default user. Are you sure your configuration is correct?",
        );
    };
    let pass = match rest.len() {
        1 => rest[0].as_slice() == token.as_bytes(),
        _ => rest[0].as_slice() == b"default" && rest[1].as_slice() == token.as_bytes(),
    };
    if pass {
        h.authenticated.store(true, Ordering::Release);
        Reply::ok()
    } else {
        // 已认证连接再次 AUTH 失败：不清除认证态（真 Redis 实测 [H]）
        Reply::Error("WRONGPASS invalid username-password pair or user is disabled.".into())
    }
}

/// PUBSUB subcommand：NUMSUB / CHANNELS / PATTERNS / NUMPAT
fn cmd_pubsub(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    let Some(sub) = rest.first() else {
        return Reply::err("wrong number of arguments for 'pubsub'");
    };
    // 子命令大小写不敏感（Command::name() 只小写命令名，参数保持原样）
    let sub = String::from_utf8_lossy(sub).to_lowercase();
    match sub.as_str() {
        "numsub" => {
            // Redis 形态：扁平数组 [ch1, n1, ch2, n2, ...]
            let pairs = h.pubsub_manager.numsub(&rest[1..]);
            let mut out = Vec::with_capacity(pairs.len() * 2);
            for (ch, n) in pairs {
                out.push(Reply::Bulk(Some(ch)));
                out.push(Reply::Integer(n as i64));
            }
            Reply::Array(out)
        }
        "channels" => {
            let pattern = rest.get(1).map(|v| v.as_slice());
            let names = h.pubsub_manager.active_channels(pattern);
            Reply::Array(names.into_iter().map(|n| Reply::Bulk(Some(n))).collect())
        }
        "patterns" | "numpat" => {
            let names = h.pubsub_manager.active_patterns();
            Reply::Array(names.into_iter().map(|n| Reply::Bulk(Some(n))).collect())
        }
        other => Reply::err(format!("unknown pubsub subcommand '{other}'")),
    }
}


fn cmd_type(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'type'");
    }
    let key = &rest[0];
    if h.engine.get(h.db_ns(), key).map(|v| v.is_some()).unwrap_or(false) {
        return Reply::Simple("string".into());
    }
    if io(h).exists(stru::TAG_HASH, key) {
        return Reply::Simple("hash".into());
    }
    if io(h).exists(stru::TAG_LIST, key) {
        return Reply::Simple("list".into());
    }
    if io(h).exists(stru::TAG_SET, key) {
        return Reply::Simple("set".into());
    }
    if io(h).exists(stru::TAG_ZSET, key) {
        return Reply::Simple("zset".into());
    }
    Reply::Simple("none".into())
}

/// EXISTS 由 handlers.rs 原生分支直接处理（plan43 A.14：函数体已内联
/// 4 类 TAG_* 检查，覆盖 P2 设计漏数结构键 bug）。本处不重复实现，避免
/// dispatch fallback 不可达的"看似覆盖实则死代码"陷阱。
///
/// KEYS/DBSIZE/SCAN/TYPE 由 commands_ext 实现（handlers.rs 原版仅数 RESP_NS
/// 主键，结构键以 TAG_* 前缀存在 RESP_NS，被 is_reserved_key 过滤后漏数）。

fn cmd_flushdb(h: &crate::handlers::RespHandler) -> Reply {
    // 遍历删除当前库全部 key（含内部结构键与 TTL 键）
    match h.engine.iter(h.db_ns()) {
        Ok(pairs) => {
            for (k, _) in pairs {
                let _ = h.engine.remove(h.db_ns(), &k);
            }
        }
        Err(_) => {}
    }
    // TTL 索引只清当前库桶（A.19 多库后其他库的条目必须保留——原版
    // 整表 clear 是单库时代遗留，会把别的库 TTL 项连带清掉）
    let db = h.db.load(std::sync::atomic::Ordering::Acquire);
    h.ttl_index.write().remove(&db);
    if h.ttl_index.read().is_empty() {
        h.ttl_any.store(false, std::sync::atomic::Ordering::Release);
    }
    Reply::ok()
}

// ============ TTL 感知版核心命令 ============

/// TTL 感知 GET：过期则删除
fn cmd_get_ttl_aware(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'get'");
    }
    let key = &rest[0];
    // 惰性过期检查
    if expire_if_due_indexed(h, key) {
        return Reply::Bulk(None);
    }
    match h.engine.get(h.db_ns(), key) {
        Ok(Some(v)) => Reply::Bulk(Some(v)),
        _ => Reply::Bulk(None),
    }
}

/// TTL 感知 DEL：过期则删除
fn cmd_del_ttl_aware(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.is_empty() {
        return Reply::err("wrong number of arguments for 'del'");
    }
    let mut deleted: i64 = 0;
    for key in rest {
        // 惰性过期：先检查是否过期（会触发删除）
        expire_if_due_indexed(h, key);
        match h.engine.remove(h.db_ns(), key) {
            Ok(true) => deleted += 1,
            _ => {}
        }
        // 级联：结构键 + TTL 键 + 索引项（DEL 语义 = key 整体消失）
        let io = io(h);
        for tag in [stru::TAG_HASH, stru::TAG_LIST, stru::TAG_SET, stru::TAG_ZSET, stru::TAG_TTL] {
            if io.exists(tag, key) {
                let _ = io.store(tag, key, None);
                deleted += 1;
            }
        }
        let db = h.db.load(std::sync::atomic::Ordering::Acquire);
        // 只删本 db 桶中该 key 的 TTL 项（不动其他 key 的条目）
        if let Some(m) = h.ttl_index.write().get_mut(&db) {
            m.remove(key);
        }
        // DEL 后可能清空索引——回写 ttl_any
        if h.ttl_index.read().is_empty() {
            h.ttl_any.store(false, std::sync::atomic::Ordering::Release);
        }
    }
    Reply::Integer(deleted)
}

/// Redis glob 风格模式匹配（KEYS/SCAN MATCH 共用）：
/// `*` 任意序列、`?` 单字符、`[abc]`/`[^abc]` 字符类、`\` 转义。
/// 手写而非引 regex crate——语法面就这四种，~40 行换零新依赖。
fn glob_match(pattern: &[u8], s: &[u8]) -> bool {
    fn match_at(p: &[u8], s: &[u8]) -> bool {
        match p.first() {
            None => s.is_empty(),
            Some(b'*') => {
                // 贪心回退：'*' 匹配 0..=len 任意长度
                (0..=s.len()).rev().any(|i| match_at(&p[1..], &s[i..]))
            }
            Some(b'?') => !s.is_empty() && match_at(&p[1..], &s[1..]),
            Some(b'[') => {
                let (neg, rest) = match p.get(1) {
                    Some(b'^') => (true, &p[2..]),
                    _ => (false, &p[1..]),
                };
                let mut i = 0usize;
                let mut hit = false;
                while i < rest.len() && rest[i] != b']' {
                    if i + 2 < rest.len() && rest[i + 1] == b'-' {
                        let lo = rest[i];
                        let hi = rest[i + 2];
                        if let Some(&c) = s.first() {
                            hit = hit || (lo..=hi).contains(&c);
                        }
                        i += 3;
                    } else {
                        if Some(&rest[i]) == s.first() {
                            hit = true;
                        }
                        i += 1;
                    }
                }
                if i >= rest.len() {
                    // 未闭合的 '[' 按字面量处理
                    return Some(&b'[') == s.first() && match_at(&p[1..], &s[1..]);
                }
                hit != neg && !s.is_empty() && match_at(&rest[i + 1..], &s[1..])
            }
            Some(b'\\') => {
                let next = p.get(1).unwrap_or(&b'\\');
                Some(next) == s.first() && match_at(&p[2..], &s[1..])
            }
            Some(&c) => Some(&c) == s.first() && match_at(&p[1..], &s[1..]),
        }
    }
    match_at(pattern, s)
}

/// 用户可见键集合（plan43 A.14 收口）：iter RESP_NS 取所有键，
/// - TAG_HASH(0x01)/TAG_LIST(0x02)/TAG_SET(0x03)/TAG_ZSET(0x04) 切首字节取 user_key
/// - TAG_TTL(0x05) 跳过（TTL 键非 user 可见键，user key 存在性看是否有非 TTL 结构键）
/// - 其他原样
/// P3 拆分后此函数需重写（结构键不再平铺 RESP_NS）。  
fn user_visible_keys(h: &crate::handlers::RespHandler) -> Vec<Vec<u8>> {
    use std::collections::BTreeSet;
    let mut set = BTreeSet::new();
    if let Ok(pairs) = h.engine.iter(h.db_ns()) {
        for (k, _) in pairs {
            match k.first() {
                Some(&b) if (0x01..=0x04).contains(&b) => {
                    // plan47 W3：混合存储的 member key（`<TAG><key><0x1e>…`）、
                    // 计数器键（`<TAG><key><0x1e>#`）与 chunk 尾片键
                    // （`<TAG><key><0x1f>00000001`）首字节同为 TAG，但尾部
                    // 带分隔字节——不是 user 可见键，折叠成 `<key>` 会把
                    // user key 重复 N 次污染集合（回归测试实锤：100 field
                    // 的 hash 让 bigh 出现 4 次）。0x1e/0x1f 都拦。
                    if k.iter().skip(1).any(|&b| b == stru::MEMBER_SEP || b == stru::CHUNK_SEP) {
                        continue;
                    }
                    set.insert(k[1..].to_vec());
                }
                Some(&0x05) => {} // TTL 内部键，不计入 user 可见键集合
                _ => {
                    // string 主键 / 普通 key
                    set.insert(k);
                }
            }
        }
    }
    set.into_iter().collect()
}

/// KEYS pattern（过滤内部键）。P1 遗留修复：原先分发表丢弃 pattern 参数，
/// `KEYS user:*` 返回全量——静默错误行为。
fn cmd_keys_filtered(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'keys'");
    }
    let pattern = &rest[0];
    let keys = user_visible_keys(h);
    let matched: Vec<_> = keys
        .into_iter()
        .filter(|k| glob_match(pattern, k))
        .map(|k| Reply::Bulk(Some(k)))
        .collect();
    Reply::Array(matched)
}

/// SCAN cursor [MATCH pattern] [COUNT count]（过滤内部键）。
/// P1 遗留修复（2026-09-21）：
/// - MATCH 原先显式忽略（`"match" => i += 2`）——带模式扫描拿到全量结果
/// - 游标恒返 0 + take(count)——超 COUNT 的键永远扫不到，迭代不完整。
///   现按 user 可见键排序后的有序键列表做偏移游标：cursor = 下一段起始下标，
///   末段返 0；底层有序，偏移可复现。游标语义 = 按匹配集的位置游标（与 Redis
///   哈希槽反向二进制迭代不同——A.14 已记录差异，归 SKIP_NOT_COMP）。
fn cmd_scan_filtered(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.is_empty() {
        return Reply::err("wrong number of arguments for 'scan'");
    }
    let cursor: usize = match String::from_utf8_lossy(&rest[0]).parse() {
        Ok(n) => n,
        Err(_) => return Reply::err("invalid cursor"),
    };
    let mut count = 10usize;
    let mut pattern: Option<Vec<u8>> = None;
    let mut i = 1;
    while i < rest.len() {
        let arg = String::from_utf8_lossy(&rest[i]).to_lowercase();
        match arg.as_str() {
            "count" => {
                let Some(v) = rest.get(i + 1) else {
                    return Reply::err("syntax error");
                };
                match String::from_utf8_lossy(v).parse::<usize>() {
                    Ok(0) => count = 10,
                    Ok(n) => count = n.min(1000),
                    Err(_) => return Reply::err("value is not an integer or out of range"),
                }
                i += 2;
            }
            "match" => {
                let Some(v) = rest.get(i + 1) else {
                    return Reply::err("syntax error");
                };
                pattern = Some(v.clone());
                i += 2;
            }
            _ => return Reply::err("syntax error"),
        }
    }
    let mut matched: Vec<Vec<u8>> = user_visible_keys(h)
        .into_iter()
        .filter(|k| pattern.as_ref().is_none_or(|p| glob_match(p, k)))
        .collect();
    matched.sort();
    let next = (cursor + count).min(matched.len());
    let page: Vec<_> = matched
        .iter()
        .skip(cursor)
        .take(count)
        .map(|k| Reply::Bulk(Some(k.clone())))
        .collect();
    let next_cursor = if next >= matched.len() { 0 } else { next };
    Reply::Array(vec![
        Reply::Bulk(Some(next_cursor.to_string().into_bytes())),
        Reply::Array(page),
    ])
}

/// DBSIZE 覆盖（plan43 A.14）：原实现只数 RESP_NS 主键，结构键漏。
fn cmd_dbsize_filtered(h: &crate::handlers::RespHandler) -> Reply {
    Reply::Integer(user_visible_keys(h).len() as i64)
}

// ============ Hash ============

fn cmd_hset(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 3 || rest.len() % 2 == 0 {
        return Reply::err("wrong number of arguments for 'hset'");
    }
    let key = &rest[0];
    if check_not_reserved(key).is_err() {
        return Reply::err("key contains reserved prefix");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    // plan47 W3：单 field 对走摊平点写 O(1)（member key 直写引擎）；
    // 多 field 对（HMSET 形态）保持整读写——批量摊薄后整写成本可接受，
    // 且多 field 可能跨 chunk，逐对增量反而多轮读。
    if rest.len() == 3 {
        return match io(h).hset_mixed(key, &rest[1], &rest[2]) {
            Some(added) => Reply::Integer(added),
            None => Reply::err("hset failed: internal error"),
        };
    }
    let mut map = io(h).hash_load(key);
    let mut added = 0i64;
    for pair in rest[1..].chunks(2) {
        let field = &pair[0];
        let value = &pair[1];
        match map.iter_mut().find(|(f, _)| f == field) {
            Some(slot) => slot.1 = value.clone(),
            None => {
                map.push((field.clone(), value.clone()));
                added += 1;
            }
        }
    }
    match io(h).hash_store(key, &map) {
        Ok(()) => Reply::Integer(added),
        Err(e) => Reply::err(format!("hset failed: {e}")),
    }
}

fn cmd_hget(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'hget'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    // plan47 W3：摊平点读 O(1)（member key 直查引擎哈希索引）
    match io(h).hget_mixed(key, &rest[1]) {
        Some(v) => Reply::Bulk(Some(v)),
        None => Reply::Bulk(None),
    }
}

fn cmd_hdel(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 2 {
        return Reply::err("wrong number of arguments for 'hdel'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    // plan47 W3：摊平点删 O(1)/项
    match io(h).hdel_mixed(key, &rest[1..].to_vec()) {
        Some(removed) => Reply::Integer(removed),
        None => Reply::err("hdel failed: internal error"),
    }
}

fn cmd_hgetall(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'hgetall'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    // plan47 W3：hash_load 已是合并读（注册表清单 + member key 值优先，
    // 见 structures.rs hash_load 注释）——直接用返回值，不再逐 field
    // hget_mixed 二次点查（曾双层合并：枚举引擎读翻倍，纯浪费）。
    // 29-🟠-10：纯读枚举切 hash_load_view——注册表干净时零点查快路径。
    let map = io(h).hash_load_view(key);
    let mut items = Vec::with_capacity(map.len() * 2);
    for (f, v) in map {
        items.push(Reply::Bulk(Some(f)));
        items.push(Reply::Bulk(Some(v)));
    }
    Reply::Array(items)
}

fn cmd_hlen(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'hlen'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    // plan47 W3：计数器 O(1)（旧数据 fallback 注册表 + 读时校准）
    Reply::Integer(io(h).hlen_mixed(key) as i64)
}

/// HMGET key field [field ...]：批量返 field 值（missing → nil bulk）。
fn cmd_hmget(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 2 {
        return Reply::err("wrong number of arguments for 'hmget'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let map = io(h).hash_load_view(key);
    let out: Vec<Reply> = rest[1..]
        .iter()
        .map(|f| match map.iter().find(|(k, _)| k == f) {
            Some((_, v)) => Reply::Bulk(Some(v.clone())),
            None => Reply::Bulk(None),
        })
        .collect();
    Reply::Array(out)
}

/// HSETNX key field value：field 不存在时设值（返 1），已存在返 0。
fn cmd_hsetnx(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 {
        return Reply::err("wrong number of arguments for 'hsetnx'");
    }
    let (k, f, v) = (&rest[0], &rest[1], &rest[2]);
    if check_not_reserved(k).is_err() {
        return Reply::err("key contains reserved prefix");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    // plan47 W3：摊平路径 O(1)（member key 存在性 + 直写）
    match io(h).hsetnx_mixed(k, f, v) {
        Some(written) => Reply::Integer(written),
        None => Reply::err("hsetnx failed: internal error"),
    }
}

/// HINCRBYFLOAT key field increment：浮点累加 + 返 bulk（Redis 格式）。
/// result NaN/Inf 报错（Redis 同款）。
fn cmd_hincrbyfloat(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 {
        return Reply::err("wrong number of arguments for 'hincrbyfloat'");
    }
    let (k, f, inc_raw) = (&rest[0], &rest[1], &rest[2]);
    if check_not_reserved(k).is_err() {
        return Reply::err("key contains reserved prefix");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let Ok(inc) = std::str::from_utf8(inc_raw).unwrap_or("").parse::<f64>() else {
        return Reply::err("value is not a float");
    };
    if inc.is_nan() {
        return Reply::err("value is not a float");
    }
    let mut map = io(h).hash_load(k);
    let new_val = match map.iter_mut().find(|(kf, _)| kf == f) {
        Some(slot) => {
            slot.1 = format!(
                "{}",
                std::str::from_utf8(&slot.1)
                    .unwrap_or("0")
                    .parse::<f64>()
                    .unwrap_or(0.0)
                    + inc
            )
            .into_bytes();
            slot.1.clone()
        }
        None => {
            let bytes = inc.to_string().into_bytes();
            map.push((f.clone(), bytes.clone()));
            bytes
        }
    };
    if std::str::from_utf8(&new_val)
        .unwrap_or("")
        .parse::<f64>()
        .unwrap_or(f64::NAN)
        .is_nan()
    {
        return Reply::err("increment would produce NaN");
    }
    match io(h).hash_store(k, &map) {
        Ok(()) => Reply::Bulk(Some(new_val)),
        Err(e) => Reply::err(format!("hincrbyfloat failed: {e}")),
    }
}

fn cmd_hkeys(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'hkeys'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    Reply::Array(io(h).hash_load_view(key).into_iter().map(|(f, _)| Reply::Bulk(Some(f))).collect())
}

fn cmd_hvals(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'hvals'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    Reply::Array(io(h).hash_load_view(key).into_iter().map(|(_, v)| Reply::Bulk(Some(v))).collect())
}

fn cmd_hexists(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'hexists'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    // plan47 W3：摊平点判 O(1)
    Reply::Integer(io(h).hexists_mixed(key, &rest[1]) as i64)
}

fn cmd_hincrby(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 {
        return Reply::err("wrong number of arguments for 'hincrby'");
    }
    let key = &rest[0];
    let field = &rest[1];
    let Ok(delta) = String::from_utf8_lossy(&rest[2]).parse::<i64>() else {
        return Reply::err("value is not an integer or out of range");
    };
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    // plan47 W3：摊平路径 O(1)（member key 读改写）
    match io(h).hincrby_mixed(key, field, delta) {
        Some(Ok(new)) => Reply::Integer(new),
        Some(Err(msg)) => Reply::err(&msg),
        None => Reply::err("hincrby failed: internal error"),
    }
}

// ============ List ============

fn cmd_lpush(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 2 {
        return Reply::err("wrong number of arguments for 'lpush'");
    }
    let key = &rest[0];
    if check_not_reserved(key).is_err() {
        return Reply::err("key contains reserved prefix");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let mut items: Vec<Vec<u8>> = rest[1..].iter().map(|v| v.clone()).collect();
    items.reverse(); // 顺序：lpush a b c = [c, b, a]
    let old = io(h).list_load(key);
    items.extend(old);
    match io(h).list_store(key, &items) {
        Ok(()) => Reply::Integer(items.len() as i64),
        Err(e) => Reply::err(format!("lpush failed: {e}")),
    }
}

fn cmd_rpush(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 2 {
        return Reply::err("wrong number of arguments for 'rpush'");
    }
    let key = &rest[0];
    if check_not_reserved(key).is_err() {
        return Reply::err("key contains reserved prefix");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let mut items = io(h).list_load(key);
    items.extend(rest[1..].iter().map(|v| v.clone()));
    match io(h).list_store(key, &items) {
        Ok(()) => Reply::Integer(items.len() as i64),
        Err(e) => Reply::err(format!("rpush failed: {e}")),
    }
}

/// LPOP/RPOP key [count]：count 形态（Redis 6.2）返回数组（key 缺失 → nil）
fn cmd_lpop(h: &crate::handlers::RespHandler, rest: &[Vec<u8>], left: bool) -> Reply {
    if rest.is_empty() || rest.len() > 2 {
        return Reply::err("wrong number of arguments for 'lpop/rpop'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let mut items = io(h).list_load(key);
    if items.is_empty() {
        return Reply::Bulk(None);
    }
    match rest.get(1) {
        None => {
            let popped = if left {
                items.remove(0)
            } else {
                items.pop().unwrap()
            };
            let _ = io(h).list_store(key, &items);
            Reply::Bulk(Some(popped))
        }
        Some(c) => {
            let Ok(n) = String::from_utf8_lossy(c).parse::<usize>() else {
                return Reply::err("value is not an integer or out of range");
            };
            let take = n.min(items.len());
            let popped: Vec<Vec<u8>> = if left {
                items.drain(..take).collect()
            } else {
                items.drain(items.len() - take..).collect()
            };
            let _ = io(h).list_store(key, &items);
            Reply::Array(popped.into_iter().map(|v| Reply::Bulk(Some(v))).collect())
        }
    }
}

fn cmd_lrange(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 {
        return Reply::err("wrong number of arguments for 'lrange'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let items = io(h).list_load(key);
    let Ok(start) = String::from_utf8_lossy(&rest[1]).parse::<isize>() else {
        return Reply::err("value is not an integer or out of range");
    };
    let Ok(stop) = String::from_utf8_lossy(&rest[2]).parse::<isize>() else {
        return Reply::err("value is not an integer or out of range");
    };
    let len = items.len() as isize;
    let start = if start < 0 { len + start } else { start };
    let stop = if stop < 0 { len + stop } else { stop };
    if start > stop || start >= len {
        return Reply::Array(vec![]);
    }
    let start = start.max(0) as usize;
    let stop = (stop + 1).min(len) as usize;
    Reply::Array(items[start..stop].iter().map(|v| Reply::Bulk(Some(v.clone()))).collect())
}

fn cmd_llen(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'llen'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    Reply::Integer(io(h).list_load(key).len() as i64)
}

fn cmd_lindex(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'lindex'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let items = io(h).list_load(key);
    let Ok(idx) = String::from_utf8_lossy(&rest[1]).parse::<isize>() else {
        return Reply::err("value is not an integer or out of range");
    };
    let len = items.len() as isize;
    let idx = if idx < 0 { len + idx } else { idx };
    if idx < 0 || idx >= len {
        return Reply::Bulk(None);
    }
    Reply::Bulk(Some(items[idx as usize].clone()))
}

fn cmd_ltrim(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 {
        return Reply::err("wrong number of arguments for 'ltrim'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let mut items = io(h).list_load(key);
    let Ok(start) = String::from_utf8_lossy(&rest[1]).parse::<isize>() else {
        return Reply::err("value is not an integer or out of range");
    };
    let Ok(stop) = String::from_utf8_lossy(&rest[2]).parse::<isize>() else {
        return Reply::err("value is not an integer or out of range");
    };
    let len = items.len() as isize;
    let start = if start < 0 { len + start } else { start };
    let stop = if stop < 0 { len + stop } else { stop };
    if start > stop || start >= len {
        items.clear();
    } else {
        let start = start.max(0) as usize;
        let stop = (stop + 1).min(len) as usize;
        items = items[start..stop].to_vec();
    }
    let _ = io(h).list_store(key, &items);
    Reply::ok()
}

/// LSET key index value：index 处元素设为 value（负 index 支持）。
/// index 越界返 ERR "index out of range"。
fn cmd_lset(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 {
        return Reply::err("wrong number of arguments for 'lset'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let mut items = io(h).list_load(key);
    let Ok(idx) = String::from_utf8_lossy(&rest[1]).parse::<isize>() else {
        return Reply::err("value is not an integer or out of range");
    };
    let len = items.len() as isize;
    let idx = if idx < 0 { len + idx } else { idx };
    if idx < 0 || idx >= len {
        return Reply::err("index out of range");
    }
    items[idx as usize] = rest[2].clone();
    match io(h).list_store(key, &items) {
        Ok(()) => Reply::ok(),
        Err(e) => Reply::err(format!("lset failed: {e}")),
    }
}

/// LINSERT key BEFORE|AFTER pivot value：在 pivot 之前/后插入 value。
/// pivot 不存在返 0；成功返新 list 长度。
fn cmd_linsert(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 4 {
        return Reply::err("wrong number of arguments for 'linsert'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let pos = match String::from_utf8_lossy(&rest[1]).to_lowercase().as_str() {
        "before" => -1isize, // 负标记 before
        "after" => 1isize,
        _ => return Reply::err("syntax error"),
    };
    let pivot = &rest[2];
    let value: Vec<u8> = rest[3].clone();
    let items = io(h).list_load(key);
    let idx = items.iter().position(|e| e == pivot);
    let Some(i) = idx else {
        return Reply::Integer(0);
    };
    let mut items = items;
    let insert_at = if pos < 0 { i } else { i + 1 };
    items.insert(insert_at, value);
    match io(h).list_store(key, &items) {
        Ok(()) => Reply::Integer(items.len() as i64),
        Err(e) => Reply::err(format!("linsert failed: {e}")),
    }
}

/// LREM key count value：count > 0 从头删 count 个；< 0 从尾删 |count| 个；= 0 全删。
/// 返实际删除数。
fn cmd_lrem(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 {
        return Reply::err("wrong number of arguments for 'lrem'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let Ok(count) = String::from_utf8_lossy(&rest[1]).parse::<i64>() else {
        return Reply::err("value is not an integer or out of range");
    };
    let target = &rest[2];
    let mut items = io(h).list_load(key);
    let before = items.len();
    if count == 0 {
        items.retain(|e| e != target);
    } else if count > 0 {
        let mut left = count as usize;
        items.retain(|e| {
            if left > 0 && e == target {
                left -= 1;
                false
            } else {
                true
            }
        });
    } else {
        let mut left = (-count) as usize;
        items.reverse();
        items.retain(|e| {
            if left > 0 && e == target {
                left -= 1;
                false
            } else {
                true
            }
        });
        items.reverse();
    }
    let removed = (before - items.len()) as i64;
    let _ = io(h).list_store(key, &items);
    Reply::Integer(removed)
}

/// RPOPLPUSH src dst（Redis 6.2 deprecated，替代 LMOVE；保留兼容）：
/// src 尾弹一个 push 到 dst 头。dst 不存在时自动创建。src 空返 nil。
fn cmd_rpoplpush(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'rpoplpush'");
    }
    let (src, dst) = (&rest[0], &rest[1]);
    expire_if_due_indexed(h, src);
    expire_if_due_indexed(h, dst);
    if check_not_reserved(dst).is_err() {
        return Reply::err("key contains reserved prefix");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let mut items = io(h).list_load(src);
    let Some(v) = items.pop() else {
        return Reply::Bulk(None);
    };
    let _ = io(h).list_store(src, &items);
    let mut dst_items = io(h).list_load(dst);
    dst_items.insert(0, v.clone());
    match io(h).list_store(dst, &dst_items) {
        Ok(()) => Reply::Bulk(Some(v)),
        Err(e) => Reply::err(format!("rpoplpush failed: {e}")),
    }
}

// ============ Set ============

fn cmd_sadd(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 2 {
        return Reply::err("wrong number of arguments for 'sadd'");
    }
    let key = &rest[0];
    if check_not_reserved(key).is_err() {
        return Reply::err("key contains reserved prefix");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let mut set = io(h).set_load(key);
    let mut added = 0i64;
    for member in &rest[1..] {
        if set.insert(member.clone()) {
            added += 1;
        }
    }
    match io(h).set_store(key, &set) {
        Ok(()) => Reply::Integer(added),
        Err(e) => Reply::err(format!("sadd failed: {e}")),
    }
}

fn cmd_srem(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 2 {
        return Reply::err("wrong number of arguments for 'srem'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let mut set = io(h).set_load(key);
    let before = set.len();
    for member in &rest[1..] {
        set.remove(member);
    }
    let removed = (before - set.len()) as i64;
    if let Err(e) = io(h).set_store(key, &set) {
        return Reply::err(format!("srem failed: {e}"));
    }
    Reply::Integer(removed)
}

fn cmd_smembers(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'smembers'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    Reply::Array(io(h).set_load(key).into_iter().map(|m| Reply::Bulk(Some(m))).collect())
}

fn cmd_sismember(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'sismember'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    Reply::Integer(io(h).set_load(key).contains(&rest[1]) as i64)
}

fn cmd_scard(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'scard'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    Reply::Integer(io(h).set_load(key).len() as i64)
}

/// SINTER/SUNION/SDIFF key [key ...]：集合运算。空集语义正确（空参与集 = 空）。
/// 不存在的 key 视作空集。计算走 set_op_compute（A.20 拆出，*STORE 复用）。
fn set_op(h: &crate::handlers::RespHandler, rest: &[Vec<u8>], op: u8) -> Reply {
    if rest.is_empty() {
        return Reply::err("wrong number of arguments for 'sinter|sunion|sdiff'");
    }
    let result = set_op_compute(h, rest, op);
    let mut out: Vec<Vec<u8>> = result.into_iter().collect();
    out.sort();
    Reply::Array(out.into_iter().map(|k| Reply::Bulk(Some(k))).collect())
}

fn cmd_sinter(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    set_op(h, rest, 0)
}
fn cmd_sunion(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    set_op(h, rest, 1)
}
fn cmd_sdiff(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    set_op(h, rest, 2)
}

// ============ ZSet ============

fn cmd_zadd(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 3 || rest.len() % 2 != 1 {
        return Reply::err("wrong number of arguments for 'zadd'");
    }
    let key = &rest[0];
    if check_not_reserved(key).is_err() {
        return Reply::err("key contains reserved prefix");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    // plan47 W3：单 score/member 对走摊平点写 O(1)（member key + 计数器）；
    // 多对保持整读写（排序语义由 zset_load/store 统一保证）。
    if rest.len() == 3 {
        let score_str = String::from_utf8_lossy(&rest[1]);
        let Ok(score) = score_str.parse::<f64>() else {
            return Reply::err("value is not a float");
        };
        return match io(h).zadd_mixed(key, score, &rest[2]) {
            Some(added) => Reply::Integer(added),
            None => Reply::err("zadd failed: internal error"),
        };
    }
    let mut items = io(h).zset_load(key);
    let mut added = 0i64;
    for pair in rest[1..].chunks(2) {
        let score_str = String::from_utf8_lossy(&pair[0]);
        let Ok(score) = score_str.parse::<f64>() else {
            return Reply::err("value is not a float");
        };
        let member = pair[1].clone();
        match items.iter_mut().find(|(_, m)| *m == member) {
            Some(slot) => {
                slot.0 = score;
            }
            None => {
                items.push((score, member));
                added += 1;
            }
        }
    }
    // zset_load 已排序
    match io(h).zset_store(key, &items) {
        Ok(()) => Reply::Integer(added),
        Err(e) => Reply::err(format!("zadd failed: {e}")),
    }
}

fn cmd_zrange(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 && rest.len() != 4 {
        return Reply::err("wrong number of arguments for 'zrange'");
    }
    let withscores = match rest.len() {
        3 => false,
        // WITHSCORES 是第 4 参数唯一合法值
        _ => {
            if String::from_utf8_lossy(&rest[3]).to_lowercase() == "withscores" {
                true
            } else {
                return Reply::err("syntax error");
            }
        }
    };
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let Ok(start) = String::from_utf8_lossy(&rest[1]).parse::<isize>() else {
        return Reply::err("value is not an integer or out of range");
    };
    let Ok(stop) = String::from_utf8_lossy(&rest[2]).parse::<isize>() else {
        return Reply::err("value is not an integer or out of range");
    };
    // plan56 P1 分块树 + 树分派补齐：rank_slice 只物化页本身（收口"留作
    // 后续"——原 flatten() 拷整树再切 10 个是 O(N) 税）；负下标归一走
    // normalize_rank_range（修复 len 越界负值 as usize 回绕 panic）。
    let page: Vec<(f64, Vec<u8>)> = match io(h).zset_sorted_view(key) {
        Some(tree) => {
            let (s, e) = stru::normalize_rank_range(start, stop, tree.total);
            if s >= e {
                return Reply::Array(vec![]);
            }
            tree.rank_slice(s, e)
        }
        None => {
            let items = io(h).zset_load_view(key);
            let (s, e) = stru::normalize_rank_range(start, stop, items.len());
            if s >= e {
                return Reply::Array(vec![]);
            }
            items[s..e].to_vec()
        }
    };
    // ZRANGE 默认不返回 score，用 WITHSCORES 参数才返回（member/score 平铺）
    let mut out = Vec::new();
    for (score, m) in &page {
        out.push(Reply::Bulk(Some(m.clone())));
        if withscores {
            out.push(Reply::Bulk(Some(score.to_string().into_bytes())));
        }
    }
    Reply::Array(out)
}

fn cmd_zrevrange(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 && rest.len() != 4 {
        return Reply::err("wrong number of arguments for 'zrevrange'");
    }
    let withscores = match rest.len() {
        3 => false,
        _ => {
            if String::from_utf8_lossy(&rest[3]).to_lowercase() == "withscores" {
                true
            } else {
                return Reply::err("syntax error");
            }
        }
    };
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let Ok(start) = String::from_utf8_lossy(&rest[1]).parse::<isize>() else {
        return Reply::err("value is not an integer or out of range");
    };
    let Ok(stop) = String::from_utf8_lossy(&rest[2]).parse::<isize>() else {
        return Reply::err("value is not an integer or out of range");
    };
    // plan56 树分派补齐：降序页 = 升序 rank_slice 窗口反转。降序下标 i
    // ↔ 升序位 len-1-i → 窗口 [len-e, len-s)；页反转得降序（O(page)，原
    // flatten() 整树拷贝+reverse 是 O(N) 税）；负下标归一同 zrange。
    let mut page: Vec<(f64, Vec<u8>)> = match io(h).zset_sorted_view(key) {
        Some(tree) => {
            let (s, e) = stru::normalize_rank_range(start, stop, tree.total);
            if s >= e {
                return Reply::Array(vec![]);
            }
            tree.rank_slice(tree.total - e, tree.total - s)
        }
        None => {
            let items = io(h).zset_load_view(key);
            let (s, e) = stru::normalize_rank_range(start, stop, items.len());
            if s >= e {
                return Reply::Array(vec![]);
            }
            items[items.len() - e..items.len() - s].to_vec()
        }
    };
    page.reverse();
    let mut out = Vec::new();
    for (score, m) in &page {
        out.push(Reply::Bulk(Some(m.clone())));
        if withscores {
            out.push(Reply::Bulk(Some(score.to_string().into_bytes())));
        }
    }
    Reply::Array(out)
}

fn cmd_zscore(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'zscore'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    // plan47 W3：摊平点读 O(1)（member key 存 f64 bits；miss fallback 注册表）
    if let Some(s) = io(h).zscore_mixed(key, &rest[1]) {
        return Reply::Bulk(Some(s.to_string().into_bytes()));
    }
    // fallback：旧数据/整写路径（无 member key）——注册表里找
    match io(h).zset_load(key).iter().find(|(_, m)| m == &rest[1]) {
        Some((score, _)) => Reply::Bulk(Some(score.to_string().into_bytes())),
        None => Reply::Bulk(None),
    }
}

fn cmd_zcard(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'zcard'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    // plan47 W3：计数器 O(1)（旧数据 fallback 注册表 + 读时校准）
    Reply::Integer(io(h).zcard_mixed(key) as i64)
}

fn cmd_zrem(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 2 {
        return Reply::err("wrong number of arguments for 'zrem'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    // plan47 W3：摊平点删 O(1)/项
    match io(h).zrem_mixed(key, &rest[1..].to_vec()) {
        Some(removed) => Reply::Integer(removed),
        None => Reply::err("zrem failed: internal error"),
    }
}

/// 分数边界解析（ZRANGEBYSCORE/ZCOUNT 共用）："5" 闭 / "(5" 开 /
/// "-inf"/"+inf"/"inf"（大小写不敏感）。返回 (值, 是否开区间)。
fn parse_score_bound(s: &[u8]) -> Option<(f64, bool)> {
    let text = String::from_utf8_lossy(s);
    let (exclusive, rest) = match text.strip_prefix('(') {
        Some(r) => (true, r),
        None => (false, text.as_ref()),
    };
    let v = match rest.to_ascii_lowercase().as_str() {
        "inf" | "+inf" => f64::INFINITY,
        "-inf" => f64::NEG_INFINITY,
        _ => rest.parse::<f64>().ok()?,
    };
    if v.is_nan() {
        None
    } else {
        Some((v, exclusive))
    }
}

/// score 是否落在 [min, max]（开区间按 exclusive 收紧）
fn score_in_range(score: f64, min: (f64, bool), max: (f64, bool)) -> bool {
    let lo = if min.1 { score > min.0 } else { score >= min.0 };
    let hi = if max.1 { score < max.0 } else { score <= max.0 };
    lo && hi
}

/// ZINCRBY key increment member：成员分数加增量（新成员从 0 起），
/// 返回新分数。inf + -inf = NaN 拒绝（Redis 同款报错，不落盘）。
fn cmd_zincrby(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 {
        return Reply::err("wrong number of arguments for 'zincrby'");
    }
    let key = &rest[0];
    if check_not_reserved(key).is_err() {
        return Reply::err("key contains reserved prefix");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let Ok(incr) = String::from_utf8_lossy(&rest[1]).parse::<f64>() else {
        return Reply::err("value is not a float");
    };
    if incr.is_nan() {
        return Reply::err("value is not a float");
    }
    // plan47 W3：混合路径 O(1)（member key 读改写；miss fallback chunk 扫描）
    let member = &rest[2];
    match io(h).zincrby_mixed(key, incr, member) {
        Some(Ok(new)) => Reply::Bulk(Some(new.to_string().into_bytes())),
        Some(Err(msg)) => Reply::err(&msg),
        None => Reply::err("zincrby failed: internal error"),
    }
}

/// ZRANK/ZREVRANK key member：排序后位置（0 起），并列分数按 member
/// 字典序决胜（zset_load 排序口径 = Redis）。不存在返 nil。
/// plan56 树分派补齐：member key O(1) 取分 → 树 rank_of（块前缀和 +
/// 块内二分 = O(log N)，W0 全量加载排序 ~2ms 级对 10 万元素键）；
/// 无 member key（旧数据）/树 peek miss → W0 全量路径不变。
fn cmd_zrank(h: &crate::handlers::RespHandler, rest: &[Vec<u8>], rev: bool) -> Reply {
    if rest.len() != 2 {
        let name = if rev { "zrevrank" } else { "zrank" };
        return Reply::err(format!("wrong number of arguments for '{name}'"));
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    // 树路径：member key 事实源取分（位精确——树建源同为 member key 合并读）。
    // 任一 miss（无 member key=旧数据 / 树未建 / rank_of 落空=并发窗口树
    // 瞬时陈旧）→ W0 全量裁决，不抢答 nil。
    if let Some(score) = io(h).zscore_mixed(key, &rest[1]) {
        if let Some(tree) = io(h).zset_tree_peek_view(key) {
            if let Some(i) = tree.rank_of(&(score, rest[1].clone())) {
                let rank = if rev { tree.total - 1 - i } else { i };
                return Reply::Integer(rank as i64);
            }
        }
    }
    // W0：无 member key（旧数据/整写早于 member key 时代）或树路径落空
    let items = io(h).zset_load_view(key);
    match items.iter().position(|(_, m)| m == &rest[1]) {
        None => Reply::Bulk(None),
        Some(i) => {
            let rank = if rev { items.len() - 1 - i } else { i };
            Reply::Integer(rank as i64)
        }
    }
}

/// ZRANGEBYSCORE key min max [WITHSCORES] [LIMIT offset count]
/// ZREVRANGEBYSCORE key max min [WITHSCORES] [LIMIT offset count]
/// rev 模式参数序反转（max 在前），结果降序。count < 0 = 从 offset 起全量。
fn cmd_zrangebyscore(h: &crate::handlers::RespHandler, rest: &[Vec<u8>], rev: bool) -> Reply {
    let name = if rev { "zrevrangebyscore" } else { "zrangebyscore" };
    if rest.len() < 3 {
        return Reply::err(format!("wrong number of arguments for '{name}'"));
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    // 正序参数序 min max；逆序版是 max min——解析后按 rev 换序
    let (Some(a), Some(b)) = (parse_score_bound(&rest[1]), parse_score_bound(&rest[2])) else {
        return Reply::err("min or max is not a float");
    };
    let (min, max) = if rev { (b, a) } else { (a, b) };
    let mut withscores = false;
    let mut offset = 0usize;
    let mut count: isize = -1;
    let mut i = 3;
    while i < rest.len() {
        let arg = String::from_utf8_lossy(&rest[i]).to_lowercase();
        match arg.as_str() {
            "withscores" => {
                withscores = true;
                i += 1;
            }
            "limit" => {
                if i + 2 >= rest.len() {
                    return Reply::err("syntax error");
                }
                let Ok(o) = String::from_utf8_lossy(&rest[i + 1]).parse::<isize>() else {
                    return Reply::err("value is not an integer or out of range");
                };
                let Ok(c) = String::from_utf8_lossy(&rest[i + 2]).parse::<isize>() else {
                    return Reply::err("value is not an integer or out of range");
                };
                if o < 0 {
                    return Reply::err("OFFSET is negative");
                }
                offset = o as usize;
                count = c;
                i += 3;
            }
            _ => return Reply::err("syntax error"),
        }
    }
    let mut matched: Vec<(f64, Vec<u8>)> = if let Some(hit) = io(h).zset_range_view(key, min, max) {
        // plan56 P0：树路径（二分区间 + LIMIT 在切片上 skip/take——树已
        // 有序，filter 消失；dirty 态也走树（增量维护，无合并读税））
        hit
    } else {
        io(h)
            .zset_load_view(key)
            .into_iter()
            .filter(|(s, _)| score_in_range(*s, min, max))
            .collect()
    };
    if rev {
        matched.reverse();
    }
    let page: Vec<(f64, Vec<u8>)> = if count < 0 {
        matched.into_iter().skip(offset).collect()
    } else {
        matched.into_iter().skip(offset).take(count as usize).collect()
    };
    let mut out = Vec::new();
    for (score, m) in page {
        out.push(Reply::Bulk(Some(m)));
        if withscores {
            out.push(Reply::Bulk(Some(score.to_string().into_bytes())));
        }
    }
    Reply::Array(out)
}

/// ZCOUNT key min max：分数区间内成员数（不开数组，只计数）
fn cmd_zcount(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 {
        return Reply::err("wrong number of arguments for 'zcount'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let Some(min) = parse_score_bound(&rest[1]) else {
        return Reply::err("min or max is not a float");
    };
    let Some(max) = parse_score_bound(&rest[2]) else {
        return Reply::err("min or max is not a float");
    };
    let n = if let Some(hit) = io(h).zset_range_view(key, min, max) {
        // plan56 P0：树路径——区间切片 len 即计数（二分，无全量 filter）
        hit.len()
    } else {
        io(h)
            .zset_load_view(key)
            .iter()
            .filter(|(s, _)| score_in_range(*s, min, max))
            .count()
    };
    Reply::Integer(n as i64)
}

// ============ TTL ============

fn cmd_expire(h: &crate::handlers::RespHandler, rest: &[Vec<u8>], ms: bool) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'expire'");
    }
    let key = &rest[0];
    let ttl = if ms {
        String::from_utf8_lossy(&rest[1]).parse::<u64>().ok()
    } else {
        String::from_utf8_lossy(&rest[1])
            .parse::<u64>()
            .ok()
            .map(|s| s.saturating_mul(1000))
    };
    let Some(ttl_ms) = ttl else {
        return Reply::err("value is not an integer or out of range");
    };
    if ttl_ms == 0 {
        return Reply::Integer(0);
    }
    let deadline = stru::now_ms().saturating_add(ttl_ms);
    // Redis 契约：EXPIRE 对不存在的 key 返回 0（key 存在 = string 或任一结构键）
    let key_exists = h.engine.get(h.db_ns(), key).map(|v| v.is_some()).unwrap_or(false)
        || io(h).exists(stru::TAG_HASH, key)
        || io(h).exists(stru::TAG_LIST, key)
        || io(h).exists(stru::TAG_SET, key)
        || io(h).exists(stru::TAG_ZSET, key);
    if !key_exists {
        return Reply::Integer(0);
    }
    match ttl_set(h, key, deadline) {
        Ok(()) => Reply::Integer(1),
        Err(e) => Reply::err(format!("expire failed: {e}")),
    }
}

fn cmd_ttl(h: &crate::handlers::RespHandler, rest: &[Vec<u8>], ms: bool) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'ttl'");
    }
    let key = &rest[0];
    // 先检查过期
    if expire_if_due_indexed(h, key) {
        return Reply::Integer(-2);
    }
    // Redis 契约：TTL 对不存在的 key 返回 -2（区别于无 TTL 的 -1）
    let key_exists = h.engine.get(h.db_ns(), key).map(|v| v.is_some()).unwrap_or(false)
        || io(h).exists(stru::TAG_HASH, key)
        || io(h).exists(stru::TAG_LIST, key)
        || io(h).exists(stru::TAG_SET, key)
        || io(h).exists(stru::TAG_ZSET, key);
    if !key_exists {
        return Reply::Integer(-2);
    }
    match ttl_remaining(h, key) {
        Some(deadline) => {
            let remaining = deadline.saturating_sub(stru::now_ms());
            if remaining == 0 {
                return Reply::Integer(if ms { -2 } else { -2 });
            }
            Reply::Integer(if ms {
                remaining as i64
            } else {
                (remaining / 1000) as i64
            })
        }
        None => Reply::Integer(-1),
    }
}

fn cmd_persist(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'persist'");
    }
    let key = &rest[0];
    match ttl_remaining(h, key) {
        Some(_) => {
            ttl_drop(h, key);
            Reply::Integer(1)
        }
        None => Reply::Integer(0),
    }
}

fn cmd_setex(h: &crate::handlers::RespHandler, rest: &[Vec<u8>], ms: bool) -> Reply {
    if rest.len() != 3 {
        return Reply::err("wrong number of arguments for 'setex'");
    }
    let key = &rest[0];
    let ttl = if ms {
        String::from_utf8_lossy(&rest[1]).parse::<u64>().ok()
    } else {
        String::from_utf8_lossy(&rest[1])
            .parse::<u64>()
            .ok()
            .map(|s| s.saturating_mul(1000))
    };
    let Some(ttl_ms) = ttl else {
        return Reply::err("value is not an integer or out of range");
    };
    let value = &rest[2];
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    if let Err(e) = h.engine.insert(h.db_ns(), key, value) {
        return Reply::err(format!("setex failed: {e:?}"));
    }
    let deadline = stru::now_ms().saturating_add(ttl_ms);
    match ttl_set(h, key, deadline) {
        Ok(()) => Reply::ok(),
        Err(e) => Reply::err(format!("setex failed: {e}")),
    }
}

// ============ A.20 纯命令面补齐（不影响差异化特性的简单命令最大化） ============
//
// 口径（plan43 A.20）：本节全部是"翻译 Redis 命令语义到既有引擎调用"的
// 纯命令面工作，不引入新内核能力、不碰差异化特性（PAX/Raft/国密/Hook）。
// 随机性命令（SRANDMEMBER/SPOP/RANDOMKEY）按确定性序取值——Redis 是随机
// 语义，差分对拍天然 SKIP（单端语义正确即可，诚实降级登记 plan43）。

/// key 是否存在（string 主键或任一结构键，不含 TTL 键）
pub(crate) fn key_exists(h: &crate::handlers::RespHandler, key: &[u8]) -> bool {
    h.engine.get(h.db_ns(), key).map(|v| v.is_some()).unwrap_or(false)
        || io(h).exists(stru::TAG_HASH, key)
        || io(h).exists(stru::TAG_LIST, key)
        || io(h).exists(stru::TAG_SET, key)
        || io(h).exists(stru::TAG_ZSET, key)
}

// ---------- Keyspace ----------

/// UNLINK key [key ...]：非阻塞删除语义别名（本引擎删除本就是同步廉价的，
/// 无异步卸载线程——诚实等价实现，复用 DEL 路径）
fn cmd_unlink(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    cmd_del_ttl_aware(h, rest)
}

/// TOUCH key [key ...]：触碰 key（做过期检查），返回存在的 key 数
fn cmd_touch(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.is_empty() {
        return Reply::err("wrong number of arguments for 'touch'");
    }
    let mut n = 0i64;
    for key in rest {
        expire_if_due_indexed(h, key);
        if key_exists(h, key) {
            n += 1;
        }
    }
    Reply::Integer(n)
}

/// GETDEL key（Redis 6.2）：取值并删除
fn cmd_getdel(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'getdel'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let v = h.engine.get(h.db_ns(), key).ok().flatten();
    let _ = cmd_del_ttl_aware(h, rest);
    Reply::Bulk(v)
}

/// RANDOMKEY：当前库任意 key（本引擎为确定性首键；Redis 是随机语义，
/// 差分对拍不适用，登记诚实降级）
fn cmd_randomkey(h: &crate::handlers::RespHandler) -> Reply {
    match user_visible_keys(h).into_iter().next() {
        Some(k) => Reply::Bulk(Some(k)),
        None => Reply::Bulk(None),
    }
}

/// FLUSHALL：清空全部 16 库（含内部键；TTL 索引整体清空——全库清空语义正确）
fn cmd_flushall(h: &crate::handlers::RespHandler) -> Reply {
    for ns in crate::handlers::DB_NS.iter() {
        if let Ok(pairs) = h.engine.iter(ns) {
            for (k, _) in pairs {
                let _ = h.engine.remove(ns, &k);
            }
        }
    }
    h.ttl_index.write().clear();
    h.ttl_any.store(false, std::sync::atomic::Ordering::Release);
    Reply::ok()
}

/// EXPIRETIME/PEXPIRETIME key：绝对过期时间戳（秒/毫秒）。
/// -2 不存在 / -1 无 TTL / 其余 Unix 时间戳（Redis 7.0）
fn cmd_expiretime(h: &crate::handlers::RespHandler, rest: &[Vec<u8>], ms: bool) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'expiretime'");
    }
    let key = &rest[0];
    if expire_if_due_indexed(h, key) {
        return Reply::Integer(-2);
    }
    if !key_exists(h, key) {
        return Reply::Integer(-2);
    }
    match ttl_remaining(h, key) {
        None => Reply::Integer(-1),
        Some(deadline) => Reply::Integer(if ms {
            deadline as i64
        } else {
            (deadline / 1000) as i64
        }),
    }
}

/// COPY source destination [DB n] [REPLACE]（Redis 6.2）：跨 key（可跨库）
/// 拷贝全部分量（string 主键 + 4 类结构 + TTL）。dst 存在且无 REPLACE → 0。
fn cmd_copy(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 2 {
        return Reply::err("wrong number of arguments for 'copy'");
    }
    let src = &rest[0];
    let dst = &rest[1];
    let mut dst_ns_idx = h.db.load(std::sync::atomic::Ordering::Acquire);
    let mut replace = false;
    let mut i = 2;
    while i < rest.len() {
        match String::from_utf8_lossy(&rest[i]).to_lowercase().as_str() {
            "db" => {
                let Some(v) = rest.get(i + 1) else {
                    return Reply::err("syntax error");
                };
                match String::from_utf8_lossy(v).parse::<usize>() {
                    Ok(n) if n < crate::handlers::DB_NS.len() => dst_ns_idx = n as u8,
                    _ => return Reply::err("DB index is out of range"),
                }
                i += 2;
            }
            "replace" => {
                replace = true;
                i += 1;
            }
            _ => return Reply::err("syntax error"),
        }
    }
    expire_if_due_indexed(h, src);
    if !key_exists(h, src) {
        return Reply::Integer(0);
    }
    let src_ns = h.db_ns();
    let dst_ns = crate::handlers::DB_NS[dst_ns_idx as usize];
    // 目标库 ns 可能从未创建——先建（重复创建返回 NamespaceExists，忽略）
    let _ = h.engine.create_namespace(dst_ns);
    let sio = stru::StructureIo::new(&h.engine, src_ns);
    let dio = stru::StructureIo::new(&h.engine, dst_ns);
    // dst 存在且不允许覆盖 → 0（Redis 语义：失败不算错误）
    if dio.key_any_exists(dst) && !replace {
        return Reply::Integer(0);
    }
    // 逐分量拷贝：string 主键 + 4 类结构 + TTL
    if let Ok(Some(v)) = h.engine.get(src_ns, src) {
        let _ = h.engine.insert(dst_ns, dst, &v);
    }
    for tag in [stru::TAG_HASH, stru::TAG_LIST, stru::TAG_SET, stru::TAG_ZSET] {
        if let Some(b) = sio.load(tag, src) {
            let _ = dio.store(tag, dst, Some(&b));
        }
    }
    if let Some(d) = sio.ttl_load(src) {
        let _ = dio.ttl_store(dst, d);
    }
    Reply::Integer(1)
}

/// MOVE key db：把当前库的 key 整体迁到目标库。dst 库已有同名 key → 0；
/// src 不存在 → 0；同库 MOVE → 0（dst 视作已存在）。
fn cmd_move(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'move'");
    }
    let key = &rest[0];
    let Ok(db) = String::from_utf8_lossy(&rest[1]).parse::<usize>() else {
        return Reply::err("value is not an integer or out of range");
    };
    if db >= crate::handlers::DB_NS.len() {
        return Reply::err("DB index is out of range");
    }
    expire_if_due_indexed(h, key);
    if !key_exists(h, key) {
        return Reply::Integer(0);
    }
    let src_ns = h.db_ns();
    let dst_ns = crate::handlers::DB_NS[db];
    if src_ns == dst_ns {
        return Reply::Integer(0);
    }
    // 目标库 ns 可能从未创建——先建（同上）
    let _ = h.engine.create_namespace(dst_ns);
    let sio = stru::StructureIo::new(&h.engine, src_ns);
    let dio = stru::StructureIo::new(&h.engine, dst_ns);
    if dio.key_any_exists(key) {
        return Reply::Integer(0);
    }
    // 整体迁移：rename 语义跨 ns（string 主键 + 4 类结构 + TTL）
    if let Ok(Some(v)) = h.engine.get(src_ns, key) {
        let _ = h.engine.insert(dst_ns, key, &v);
        let _ = h.engine.remove(src_ns, key);
    }
    for tag in [stru::TAG_HASH, stru::TAG_LIST, stru::TAG_SET, stru::TAG_ZSET, stru::TAG_TTL] {
        if let Some(b) = sio.load(tag, key) {
            let _ = dio.store(tag, key, Some(&b));
            let _ = sio.store(tag, key, None);
        }
    }
    Reply::Integer(1)
}

// ---------- String ----------

/// INCRBYFLOAT key increment：浮点自增。格式化走 Rust {}（整值无小数点、
/// 最短表示）——与 Redis 输出在常见值上一致，极端精度场景登记差异。
fn cmd_incrbyfloat(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'incrbyfloat'");
    }
    let key = &rest[0];
    let Ok(delta) = String::from_utf8_lossy(&rest[1]).parse::<f64>() else {
        return Reply::err("value is not a valid float");
    };
    expire_if_due_indexed(h, key);
    let cur = match h.engine.get(h.db_ns(), key) {
        Ok(Some(v)) => match String::from_utf8_lossy(&v).parse::<f64>() {
            Ok(f) => f,
            Err(_) => return Reply::err("value is not a valid float"),
        },
        _ => 0.0,
    };
    let new = cur + delta;
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    match h.engine.insert(h.db_ns(), key, format!("{new}").as_bytes()) {
        Ok(_) => Reply::Bulk(Some(format!("{new}").into_bytes())),
        Err(e) => Reply::err(format!("incrbyfloat failed: {e:?}")),
    }
}

/// MSETNX key value [key value ...]：全部 key 均不存在时才设置（原子语义：
/// 任一存在 → 整体不动）。返回 1/0。
fn cmd_msetnx(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.is_empty() || rest.len() % 2 != 0 {
        return Reply::err("wrong number of arguments for 'msetnx'");
    }
    if rest.chunks(2).any(|p| key_exists(h, &p[0])) {
        return Reply::Integer(0);
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    for pair in rest.chunks(2) {
        if let Err(e) = h.engine.insert(h.db_ns(), &pair[0], &pair[1]) {
            return Reply::err(format!("msetnx failed: {e:?}"));
        }
    }
    Reply::Integer(1)
}

// ---------- List ----------

/// LPUSHX/RPUSHX key value [value ...]：仅当 key 存在且为非空 list 时推入
fn cmd_lpushx(h: &crate::handlers::RespHandler, rest: &[Vec<u8>], left: bool) -> Reply {
    if rest.len() < 2 {
        return Reply::err("wrong number of arguments for 'lpushx/rpushx'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let mut items = io(h).list_load(key);
    if items.is_empty() && !key_exists(h, key) {
        return Reply::Integer(0);
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    if left {
        // LPUSHX 语义：依次前插（c、d 依次插 → d 在最前）
        for v in rest[1..].iter() {
            items.insert(0, v.clone());
        }
    } else {
        items.extend(rest[1..].iter().cloned());
    }
    match io(h).list_store(key, &items) {
        Ok(()) => Reply::Integer(items.len() as i64),
        Err(e) => Reply::err(format!("lpushx failed: {e}")),
    }
}

/// LMOVE src dst LEFT|RIGHT LEFT|RIGHT（Redis 6.2）：RPOPLPUSH 的泛化。
/// src 缺失 → nil。
fn cmd_lmove(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 4 {
        return Reply::err("wrong number of arguments for 'lmove'");
    }
    let dir = |b: &[u8]| -> Option<bool> {
        match b.to_ascii_lowercase().as_slice() {
            b"left" => Some(true),
            b"right" => Some(false),
            _ => None,
        }
    };
    let (Some(src_left), Some(dst_left)) = (dir(&rest[2]), dir(&rest[3])) else {
        return Reply::err("syntax error");
    };
    let src = &rest[0];
    let dst = &rest[1];
    expire_if_due_indexed(h, src);
    let mut sitems = io(h).list_load(src);
    if sitems.is_empty() {
        return Reply::Bulk(None);
    }
    let elem = if src_left { sitems.remove(0) } else { sitems.pop().unwrap() };
    if sitems.is_empty() {
        // 源空了 → key 消失（Redis 语义）
        let _ = h.engine.remove(h.db_ns(), src);
    } else {
        let _ = io(h).list_store(src, &sitems);
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let mut ditems = io(h).list_load(dst);
    if dst_left {
        ditems.insert(0, elem.clone());
    } else {
        ditems.push(elem.clone());
    }
    let _ = io(h).list_store(dst, &ditems);
    Reply::Bulk(Some(elem))
}

// ---------- Hash ----------

/// HSTRLEN key field：field 值的字节长度（field 不存在 → 0）
fn cmd_hstrlen(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'hstrlen'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let map = io(h).hash_load_view(key);
    Reply::Integer(
        map.iter()
            .find(|(f, _)| f == &rest[1])
            .map(|(_, v)| v.len())
            .unwrap_or(0) as i64,
    )
}

/// HMSET key field value [field value ...]：HSET 的旧版别名（返回 OK 而非计数）
fn cmd_hmset(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 3 || rest.len() % 2 == 0 {
        return Reply::err("wrong number of arguments for 'hmset'");
    }
    match cmd_hset(h, rest) {
        Reply::Integer(_) => Reply::ok(),
        other => other,
    }
}

/// HSCAN key cursor [MATCH pattern] [COUNT count]：field/v 平铺
fn cmd_hscan(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    struct_scan_cmd(h, rest, "hscan", StructScanKind::Hash)
}

// ---------- Set ----------

/// 集合运算内核（set_op 的计算拆出，*STORE 与 SINTERCARD 复用）
fn set_op_compute(
    h: &crate::handlers::RespHandler,
    keys: &[Vec<u8>],
    op: u8,
) -> std::collections::HashSet<Vec<u8>> {
    let mut sets: Vec<std::collections::HashSet<Vec<u8>>> = keys
        .iter()
        .map(|k| {
            expire_if_due_indexed(h, k);
            io(h).set_load(k)
        })
        .collect();
    match op {
        0 => {
            if sets.is_empty() {
                return Default::default();
            }
            let first = sets.remove(0);
            first
                .into_iter()
                .filter(|e| sets.iter().all(|s| s.contains(e)))
                .collect()
        }
        1 => {
            let mut acc = std::collections::HashSet::new();
            for s in sets {
                acc.extend(s);
            }
            acc
        }
        _ => {
            if sets.is_empty() {
                return Default::default();
            }
            let mut acc = sets.remove(0);
            for s in sets {
                for e in s {
                    acc.remove(&e);
                }
            }
            acc
        }
    }
}

fn sorted_set_items(s: std::collections::HashSet<Vec<u8>>) -> Vec<Vec<u8>> {
    let mut v: Vec<Vec<u8>> = s.into_iter().collect();
    v.sort();
    v
}

/// SINTERSTORE/SUNIONSTORE/SDIFFSTORE dst key [key ...]：运算结果存入 dst
///（空结果 → dst key 消失，Redis 语义）
fn cmd_set_op_store(h: &crate::handlers::RespHandler, rest: &[Vec<u8>], op: u8) -> Reply {
    if rest.len() < 2 {
        return Reply::err("wrong number of arguments for 'sinterstore'");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let result = set_op_compute(h, &rest[1..], op);
    let n = result.len() as i64;
    match io(h).set_store(&rest[0], &result) {
        Ok(()) => Reply::Integer(n),
        Err(e) => Reply::err(format!("store failed: {e}")),
    }
}

/// SMOVE source destination member：移动集合成员。src 无此成员 → 0（不动 dst）
fn cmd_smove(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 {
        return Reply::err("wrong number of arguments for 'smove'");
    }
    let (src, dst, member) = (&rest[0], &rest[1], &rest[2]);
    expire_if_due_indexed(h, src);
    let mut sset = io(h).set_load(src);
    if !sset.remove(member) {
        return Reply::Integer(0);
    }
    // 移除后空集 → src key 消失（Redis 语义）
    if let Err(e) = io(h).set_store(src, &sset) {
        return Reply::err(format!("smove failed: {e}"));
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let mut dset = io(h).set_load(dst);
    dset.insert(member.clone());
    if let Err(e) = io(h).set_store(dst, &dset) {
        return Reply::err(format!("smove failed: {e}"));
    }
    Reply::Integer(1)
}

/// SMISMEMBER key member [member ...]：批量存在性（0/1 数组）
fn cmd_smismember(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 2 {
        return Reply::err("wrong number of arguments for 'smismember'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let set = io(h).set_load(key);
    Reply::Array(
        rest[1..]
            .iter()
            .map(|m| Reply::Integer(if set.contains(m) { 1 } else { 0 }))
            .collect(),
    )
}

/// SRANDMEMBER key [count]：确定性取"随机"成员（本引擎按字典序取，Redis
/// 是真随机——诚实降级登记 plan43，单端语义正确）。
/// count 缺省 → 单成员；正 count → 去重前 N；负 count → 循环取 |count| 个
///（保留 Redis"可能重复"的形态语义）。
fn cmd_srandmember(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.is_empty() || rest.len() > 2 {
        return Reply::err("wrong number of arguments for 'srandmember'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let items = sorted_set_items(io(h).set_load(key));
    match rest.get(1) {
        None => match items.into_iter().next() {
            Some(k) => Reply::Bulk(Some(k)),
            None => Reply::Bulk(None),
        },
        Some(c) => {
            let Ok(n) = String::from_utf8_lossy(c).parse::<isize>() else {
                return Reply::err("value is not an integer or out of range");
            };
            let out: Vec<Vec<u8>> = if n >= 0 {
                items.into_iter().take(n as usize).collect()
            } else {
                let need = n.unsigned_abs();
                (0..need).map(|i| items[i as usize % items.len()].clone()).collect()
            };
            Reply::Array(out.into_iter().map(|k| Reply::Bulk(Some(k))).collect())
        }
    }
}

/// SPOP key [count]：移除并返回成员（确定性取字典序首部；诚实降级同上）
fn cmd_spop(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.is_empty() || rest.len() > 2 {
        return Reply::err("wrong number of arguments for 'spop'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let mut set = io(h).set_load(key);
    if set.is_empty() {
        return match rest.get(1) {
            Some(_) => Reply::Array(vec![]),
            None => Reply::Bulk(None),
        };
    }
    let items = sorted_set_items(set.clone());
    match rest.get(1) {
        None => {
            let pick = items[0].clone();
            set.remove(&pick);
            let _ = io(h).set_store(key, &set);
            Reply::Bulk(Some(pick))
        }
        Some(c) => {
            let Ok(n) = String::from_utf8_lossy(c).parse::<usize>() else {
                return Reply::err("value is not an integer or out of range");
            };
            let picks: Vec<Vec<u8>> = items.into_iter().take(n).collect();
            for p in &picks {
                set.remove(p);
            }
            let _ = io(h).set_store(key, &set);
            Reply::Array(picks.into_iter().map(|k| Reply::Bulk(Some(k))).collect())
        }
    }
}

/// SSCAN key cursor [MATCH pattern] [COUNT count]：成员平铺
fn cmd_sscan(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    struct_scan_cmd(h, rest, "sscan", StructScanKind::Set)
}

// ---------- ZSet ----------

/// ZPOPMIN/ZPOPMAX key [count]：弹出最小/最大分数成员（排序口径
/// (score, member)）。返回 [member, score, ...] 平铺；count≥1 时 ZPOPMAX
/// 按 Redis 语义**降序**返回（原实现对 count≥2 返回升序——修复）。
/// plan56 树分派补齐：树 peek → rank_slice 头/尾页圈受害集 → 批量点删
/// （member key 批删 + 注册表单趟 + 树一次批量维护），无树/前置不过 →
/// W0 整写路径（zset_store 收敛点自愈 member key/计数/树/pax）。
fn cmd_zpopminmax(h: &crate::handlers::RespHandler, rest: &[Vec<u8>], min: bool) -> Reply {
    if rest.is_empty() || rest.len() > 2 {
        return Reply::err("wrong number of arguments for 'zpopmin/zpopmax'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let parse_count = |len: usize| -> Result<usize, ()> {
        match rest.get(1) {
            None => Ok(1),
            Some(c) => match String::from_utf8_lossy(c).parse::<usize>() {
                Ok(n) if n > 0 => Ok(n.min(len)),
                _ => Err(()),
            },
        }
    };
    // 树路径
    if let Some(tree) = io(h).zset_tree_peek_view(key) {
        if tree.total > 0 {
            if let Ok(count) = parse_count(tree.total) {
                let victims = if min {
                    tree.rank_slice(0, count)
                } else {
                    let mut v = tree.rank_slice(tree.total - count, tree.total);
                    v.reverse(); // ZPOPMAX 多元素降序（Redis 语义）
                    v
                };
                let total = tree.total;
                // 归还快照独占（写侧树维护 get_mut 快路径；持有 Arc 调写
                // = 恒深拷贝 O(N)）
                drop(tree);
                if !victims.is_empty()
                    && io(h)
                        .zrem_victims_tree(key, &victims, total)
                        .is_some()
                {
                    let mut out = Vec::with_capacity(victims.len() * 2);
                    for (score, m) in victims {
                        out.push(Reply::Bulk(Some(m)));
                        out.push(Reply::Bulk(Some(score.to_string().into_bytes())));
                    }
                    return Reply::Array(out);
                }
            } else {
                return Reply::err("value is not an integer or out of range");
            }
        }
    }
    // W0：无树/树路径前置不过（旧数据键、计数漂移迁移态）
    let mut items = io(h).zset_load(key);
    if items.is_empty() {
        return Reply::Array(vec![]);
    }
    let Ok(count) = parse_count(items.len()) else {
        return Reply::err("value is not an integer or out of range");
    };
    let popped: Vec<(f64, Vec<u8>)> = if min {
        items.drain(..count).collect()
    } else {
        let mut v = items.drain(items.len() - count..).collect::<Vec<_>>();
        v.reverse(); // 降序（修复：原实现升序）
        v
    };
    let _ = io(h).zset_store(key, &items);
    let mut out = Vec::with_capacity(popped.len() * 2);
    for (score, m) in popped {
        out.push(Reply::Bulk(Some(m)));
        out.push(Reply::Bulk(Some(score.to_string().into_bytes())));
    }
    Reply::Array(out)
}

/// ZMSCORE key member [member ...]：批量取分数（缺失 → nil）。
/// plan56 树分派补齐：member key 批量点读 O(M)（全命中免 O(N log N) 枚举
/// ——W0 对 10 万元素键是全量加载排序）；任一 miss（旧数据/不存在）才拉
/// 一次枚举视图裁决，miss 判 nil。
fn cmd_zmscore(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 2 {
        return Reply::err("wrong number of arguments for 'zmscore'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let mut hits: Vec<Option<f64>> = rest[1..]
        .iter()
        .map(|m| io(h).zscore_mixed(key, m))
        .collect();
    if hits.iter().any(|h| h.is_none()) {
        // 旧数据兜底：member key miss ≠ 不存在（无 member key 时代数据
        // 只在注册表）——枚举一次，对 miss 槽位裁决
        let items = io(h).zset_load_view(key);
        for (i, m) in rest[1..].iter().enumerate() {
            if hits[i].is_none() {
                hits[i] = items.iter().find(|(_, mm)| mm == m).map(|(s, _)| *s);
            }
        }
    }
    Reply::Array(
        hits.into_iter()
            .map(|s| match s {
                Some(v) => Reply::Bulk(Some(v.to_string().into_bytes())),
                None => Reply::Bulk(None),
            })
            .collect(),
    )
}

/// ZREMRANGEBYRANK key start stop：按下标区间删（排序后下标，支持负数）。
/// plan56 树分派补齐：树 peek → rank_slice 圈受害集 → 批量点删（W0 全量
/// 加载+整写 ~O(N log N) → O(K log N)）；负下标归一走 normalize_rank_range
/// （修复 len 越界负值 as usize 回绕 panic）。
fn cmd_zremrangebyrank(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 {
        return Reply::err("wrong number of arguments for 'zremrangebyrank'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let Ok(start) = String::from_utf8_lossy(&rest[1]).parse::<isize>() else {
        return Reply::err("value is not an integer or out of range");
    };
    let Ok(stop) = String::from_utf8_lossy(&rest[2]).parse::<isize>() else {
        return Reply::err("value is not an integer or out of range");
    };
    // 树路径
    if let Some(tree) = io(h).zset_tree_peek_view(key) {
        let (s, e) = stru::normalize_rank_range(start, stop, tree.total);
        if s >= e {
            return Reply::Integer(0);
        }
        let victims = tree.rank_slice(s, e);
        let total = tree.total;
        // 归还快照独占（写侧 get_mut 快路径，同 zpopminmax）
        drop(tree);
        if let Some(removed) = io(h).zrem_victims_tree(key, &victims, total) {
            return Reply::Integer(removed);
        }
    }
    // W0：无树/树路径前置不过（旧数据键、计数漂移迁移态）
    let mut items = io(h).zset_load(key);
    let (s, e) = stru::normalize_rank_range(start, stop, items.len());
    if s >= e {
        return Reply::Integer(0);
    }
    let removed = e - s;
    items.drain(s..e);
    match io(h).zset_store(key, &items) {
        Ok(()) => Reply::Integer(removed as i64),
        Err(e) => Reply::err(format!("zremrangebyrank failed: {e}")),
    }
}

/// ZREMRANGEBYSCORE key min max：按分数区间删（支持 ( 开闭区间语法）。
/// plan56 树分派补齐：受害集 = zset_range_view 三态分派（树二分 / pax 剪
/// 枝扫 / 全量 filter）→ 命中即批量点删（免 W0 整写；pax 表由 zrem 批删
/// 触发的树维护与塌缩面处理——pax 非事实源，陈旧无害）。
fn cmd_zremrangebyscore(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 {
        return Reply::err("wrong number of arguments for 'zremrangebyscore'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let Some(min) = parse_score_bound(&rest[1]) else {
        return Reply::err("min or max is not a float");
    };
    let Some(max) = parse_score_bound(&rest[2]) else {
        return Reply::err("min or max is not a float");
    };
    // 树路径：受害集圈定后批量点删。zrem_victims_tree 前置校验失败
    // （计数漂移）→ 落 W0；pax 来源的命中集同理（非事实源，前置把关）。
    if let Some(victims) = io(h).zset_range_view(key, min, max) {
        if !victims.is_empty() {
            let total = io(h).zcard_mixed(key) as usize;
            if let Some(removed) = io(h).zrem_victims_tree(key, &victims, total) {
                return Reply::Integer(removed);
            }
        }
    }
    // W0：无树/区间空/树路径前置不过
    let mut items = io(h).zset_load(key);
    let before = items.len();
    items.retain(|(s, _)| !score_in_range(*s, min, max));
    let removed = before - items.len();
    if removed > 0 {
        match io(h).zset_store(key, &items) {
            Ok(()) => {}
            Err(e) => return Reply::err(format!("zremrangebyscore failed: {e}")),
        }
    }
    Reply::Integer(removed as i64)
}

/// ZSCAN key cursor [MATCH pattern] [COUNT count]：member/score 平铺
fn cmd_zscan(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    struct_scan_cmd(h, rest, "zscan", StructScanKind::ZSet)
}

// ---------- 结构 SCAN 公共内核（HSCAN/SSCAN/ZSCAN 共用） ----------

enum StructScanKind {
    Hash,
    Set,
    ZSet,
}

/// 结构 SCAN：cursor = 集合内元素位置偏移（与 SCAN 键游标同构——本引擎
/// 单键整存、遍历序稳定，偏移可复现；与 Redis 槽位游标不同，A.14 已登记
/// 同类差异）。MATCH 过滤 + COUNT 每页上限语义对齐。
fn struct_scan_cmd(
    h: &crate::handlers::RespHandler,
    rest: &[Vec<u8>],
    name: &str,
    kind: StructScanKind,
) -> Reply {
    if rest.len() < 2 {
        return Reply::err(format!("wrong number of arguments for '{name}'"));
    }
    let key = &rest[0];
    let cursor: usize = match String::from_utf8_lossy(&rest[1]).parse() {
        Ok(n) => n,
        Err(_) => return Reply::err("invalid cursor"),
    };
    let mut count = 10usize;
    let mut pattern: Option<Vec<u8>> = None;
    let mut i = 2;
    while i < rest.len() {
        let arg = String::from_utf8_lossy(&rest[i]).to_lowercase();
        match arg.as_str() {
            "count" => {
                let Some(v) = rest.get(i + 1) else {
                    return Reply::err("syntax error");
                };
                match String::from_utf8_lossy(v).parse::<usize>() {
                    Ok(0) => count = 10,
                    Ok(n) => count = n.min(1000),
                    Err(_) => return Reply::err("value is not an integer or out of range"),
                }
                i += 2;
            }
            "match" => {
                let Some(v) = rest.get(i + 1) else {
                    return Reply::err("syntax error");
                };
                pattern = Some(v.clone());
                i += 2;
            }
            _ => return Reply::err("syntax error"),
        }
    }
    expire_if_due_indexed(h, key);
    // 收集匹配的平铺条目（有序：Hash 按插入序、Set 按字典序、ZSet 按 score 序）
    let entries: Vec<(Vec<u8>, Option<Vec<u8>>)> = match kind {
        StructScanKind::Hash => io(h)
            .hash_load_view(key)
            .into_iter()
            .map(|(f, v)| (f, Some(v)))
            .collect(),
        StructScanKind::Set => sorted_set_items(io(h).set_load(key))
            .into_iter()
            .map(|m| (m, None))
            .collect(),
        StructScanKind::ZSet => io(h)
            .zset_load_view(key)
            .into_iter()
            .map(|(s, m)| (m, Some(s.to_string().into_bytes())))
            .collect(),
    };
    let matched: Vec<&(Vec<u8>, Option<Vec<u8>>)> = entries
        .iter()
        .filter(|(k, _)| pattern.as_ref().is_none_or(|p| glob_match(p, k)))
        .collect();
    let next = (cursor + count).min(matched.len());
    let mut page = Vec::new();
    for (k, v) in &matched[cursor..next] {
        page.push(Reply::Bulk(Some((*k).clone())));
        if let Some(v) = v {
            page.push(Reply::Bulk(Some((*v).clone())));
        }
    }
    let next_cursor = if next >= matched.len() { 0 } else { next };
    Reply::Array(vec![
        Reply::Bulk(Some(next_cursor.to_string().into_bytes())),
        Reply::Array(page),
    ])
}

// ---------- Server 桥接（INFO/CONFIG/TIME/CLIENT/COMMAND COUNT） ----------

/// 进程启动时刻（INFO uptime 真实计算用）
static PROCESS_START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

fn process_start() -> std::time::Instant {
    *PROCESS_START.get_or_init(std::time::Instant::now)
}

/// 本 server 实现的命令总数（COMMAND COUNT；A.20 盘点 126 = 原生 7 +
/// dispatch 表 119，含 SUBSTR/HMSET 别名与 WATCH/UNWATCH 显式报错位）。
/// 新增命令批次时用 dispatch 表 unique 计数复核。
pub(crate) const TOTAL_COMMANDS: usize = 126;

/// 用户键计数（INFO keyspace 用；口径与 DBSIZE/user_visible_keys 一致——
/// 结构键去重合并、TAG_TTL 内部键不计。record_count 数原始引擎键会把
/// TTL 键算进去，与 DBSIZE 对不上——对账测试抓到后修正）
fn user_key_count(h: &crate::handlers::RespHandler, ns: &str) -> usize {
    use std::collections::BTreeSet;
    let mut set = BTreeSet::new();
    if let Ok(pairs) = h.engine.iter(ns) {
        for (k, _) in pairs {
            match k.first() {
                Some(&b) if (0x01..=0x04).contains(&b) => {
                    set.insert(k[1..].to_vec());
                }
                Some(&0x05) => {}
                _ => {
                    set.insert(k);
                }
            }
        }
    }
    set.len()
}

/// INFO [section]：引擎 stats → Redis INFO 文本格式。桥接范围（诚实子集，
/// 每个键都是真实计算值——A.20 复核：输出即验证，keyspace 段有单测对账）：
/// - Server：redis_version（协议兼容目标——Dragonfly/KeyDB 桥接惯例）+
///   pks_version（真实引擎版本）+ uptime/lru_clock（真实计算）
/// - Keyspace：dbN:keys=X,expires=Y（引擎真身计数 + TTL 索引分桶）
/// 未跟踪的段（memory/stats/replication 明细）不输出——不伪造数据。
fn cmd_info(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    let section = rest
        .first()
        .map(|s| String::from_utf8_lossy(s).to_lowercase())
        .unwrap_or_else(|| "default".into());
    let mut out = String::with_capacity(256);
    match section.as_str() {
        "server" | "default" => {
            out.push_str("# Server\r\n");
            out.push_str("redis_version:8.10.2\r\n");
            out.push_str(concat!("pks_version:", env!("CARGO_PKG_VERSION"), "\r\n"));
            out.push_str("redis_mode:standalone\r\n");
            out.push_str("arch_bits:64\r\n");
            out.push_str("process_id:");
            out.push_str(&std::process::id().to_string());
            out.push_str("\r\n");
            // 真实计算值：进程存活秒数 + Redis 风格时钟（unix 分钟）
            out.push_str(&format!(
                "uptime_in_seconds:{}\r\n",
                process_start().elapsed().as_secs()
            ));
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default();
            out.push_str(&format!("lru_clock:{}\r\n", now.as_secs() / 60));
        }
        _ => {}
    }
    if section == "keyspace" || section == "default" {
        out.push_str("# Keyspace\r\n");
        for (db, ns) in crate::handlers::DB_NS.iter().enumerate() {
            // 用户键口径（与 DBSIZE 一致）；只列非空库（Redis 行为）
            let keys = user_key_count(h, ns);
            if keys > 0 {
                let expires = h
                    .ttl_index
                    .read()
                    .get(&(db as u8))
                    .map(|m| m.len())
                    .unwrap_or(0);
                out.push_str(&format!(
                    "db{db}:keys={keys},expires={expires},avg_ttl=0\r\n"
                ));
            }
        }
    }
    if out.is_empty() {
        // 未知 section：Redis 返回空串
        return Reply::Bulk(Some(vec![]));
    }
    Reply::Bulk(Some(out.into_bytes()))
}

/// CONFIG GET 的诚实子集：返回引擎真实取值（GET 无伪装）。
/// CONFIG SET 一律报 Unsupported——本引擎没有任何运行期可变参数，返回 OK
/// 即是"假装可配"（A.20 复核定性与 Redis 对未知参数同款错误消息，双端可
/// 对拍；真实不可变的运行形态见 GET 的真值）。
fn cmd_config(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    let Some(sub) = rest.first() else {
        return Reply::err("wrong number of arguments for 'config'");
    };
    match sub.to_ascii_lowercase().as_slice() {
        b"get" => {
            if rest.len() != 2 {
                return Reply::err("wrong number of arguments for 'config get'");
            }
            let known: &[(&str, &str)] = &[
                ("databases", "16"),
                ("requirepass", h.auth_token.as_deref().unwrap_or("")),
                ("maxmemory", "0"),
                ("save", ""),
                ("appendonly", "yes"),
                ("maxmemory-policy", "noeviction"),
            ];
            let matched: Vec<(&str, &str)> = known
                .iter()
                .copied()
                .filter(|(k, _)| glob_match(rest[1].as_slice(), k.as_bytes()))
                .collect();
            let mut out = Vec::with_capacity(matched.len() * 2);
            for (k, v) in matched {
                out.push(Reply::Bulk(Some(k.as_bytes().to_vec())));
                out.push(Reply::Bulk(Some(v.as_bytes().to_vec())));
            }
            Reply::Array(out)
        }
        b"set" => {
            let Some(param) = rest.get(1) else {
                return Reply::err("wrong number of arguments for 'config set'");
            };
            // 本引擎无运行期可变参数——一律按"未知选项"报错。消息与真
            // Redis 8.10.2 对未知参数的原文逐字对齐（A.20 复核回工：不做
            // no-op 假装可配；实测原文 2026-09-21）
            Reply::err(format!(
                "Unknown option or number of arguments for CONFIG SET - '{}'",
                String::from_utf8_lossy(param)
            ))
        }
        _ => Reply::err("CONFIG subcommand must be one of GET, SET"),
    }
}

/// TIME：服务器时间 [秒, 微秒]
fn cmd_time(h: &crate::handlers::RespHandler) -> Reply {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    Reply::Array(vec![
        Reply::Bulk(Some(now.as_secs().to_string().into_bytes())),
        Reply::Bulk(Some(now.subsec_micros().to_string().into_bytes())),
    ])
}

/// CLIENT SETNAME/GETNAME/ID：连接名连接私有（断开即消失，与 Redis 一致）
fn cmd_client(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    let Some(sub) = rest.first() else {
        return Reply::err("wrong number of arguments for 'client'");
    };
    match sub.to_ascii_lowercase().as_slice() {
        b"setname" => {
            let Some(name) = rest.get(1) else {
                return Reply::err("wrong number of arguments for 'client setname'");
            };
            // Redis 禁含空格的连接名
            if name.contains(&b' ') {
                return Reply::err("Client names cannot contain spaces");
            }
            *h.client_name.lock() = Some(String::from_utf8_lossy(name).into_owned());
            Reply::ok()
        }
        b"getname" => match &*h.client_name.lock() {
            Some(n) => Reply::Bulk(Some(n.clone().into_bytes())),
            None => Reply::Bulk(None),
        },
        b"id" => Reply::Integer(h.pubsub.id as i64),
        _ => Reply::err("CLIENT subcommand must be one of SETNAME, GETNAME, ID"),
    }
}

/// COMMAND COUNT：返回实现的命令总数（文档面其余子命令不支持）。
/// 由 handlers.rs 原生 "command" 分支调用。
fn cmd_command_count(rest: &[Vec<u8>]) -> Reply {
    match rest.first().map(|s| s.to_ascii_lowercase()) {
        Some(c) if c == b"count" => Reply::Integer(TOTAL_COMMANDS as i64),
        _ => Reply::err("unknown subcommand"),
    }
}

/// COMMAND 分发（handlers.rs 原生分支转发）
pub(crate) fn command_dispatch(rest: &[Vec<u8>]) -> Reply {
    cmd_command_count(rest)
}
