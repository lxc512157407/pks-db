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
use crate::handlers::RESP_NS;
use crate::structures as stru;

// ============ 入口：从 handlers 转发 ============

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
    pub fn rebuild_ttl_index(&self) {
        let now = stru::now_ms();
        let mut count = 0usize;
        if let Ok(pairs) = self.engine.iter(crate::handlers::RESP_NS) {
            let mut idx = self.ttl_index.write();
            for (k, v) in pairs {
                // TAG_TTL 键 = 0x05 前缀 + user_key；值 = 8 字节 BE deadline
                if k.first() == Some(&stru::TAG_TTL) && v.len() == 8 {
                    let deadline = u64::from_be_bytes(v.try_into().unwrap());
                    if deadline > now {
                        idx.insert(k[1..].to_vec(), deadline);
                        count += 1;
                    }
                }
            }
            if count > 0 {
                self.ttl_any.store(true, std::sync::atomic::Ordering::Release);
            }
        }
        if count > 0 {
            tracing::info!(count, "TTL index rebuilt from persistent engine");
        }
    }

    pub fn dispatch_chunk(&self, mut cmds: Vec<Command>, out: &mut Vec<Reply>) {
        if cmds.len() == 1 {
            out.push(self.dispatch(&cmds[0]));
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
        match self.engine.insert_many(RESP_NS, &pairs) {
            Ok(_) => {
                for _ in &pairs {
                    out.push(Reply::ok());
                }
            }
            Err(_) => {
                for (k, v) in &pairs {
                    out.push(match self.engine.insert(RESP_NS, k, v) {
                        Ok(_) => Reply::ok(),
                        Err(e) => Reply::err(format!("set failed: {e:?}")),
                    });
                }
            }
        }
    }
}

/// dispatch 转发入口。返回 Some(reply) 表示命令已处理，None 表示未知命令。
pub fn dispatch(h: &crate::handlers::RespHandler, name: &str, rest: &[Vec<u8>]) -> Option<Reply> {
    match name {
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
        "type" => Some(cmd_type(h, rest)),
        "flushdb" => Some(cmd_flushdb(h)),
        // Hash
        "hset" => Some(cmd_hset(h, rest)),
        "hget" => Some(cmd_hget(h, rest)),
        "hdel" => Some(cmd_hdel(h, rest)),
        "hgetall" => Some(cmd_hgetall(h, rest)),
        "hlen" => Some(cmd_hlen(h, rest)),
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
        // Set
        "sadd" => Some(cmd_sadd(h, rest)),
        "srem" => Some(cmd_srem(h, rest)),
        "smembers" => Some(cmd_smembers(h, rest)),
        "sismember" => Some(cmd_sismember(h, rest)),
        "scard" => Some(cmd_scard(h, rest)),
        // ZSet
        "zadd" => Some(cmd_zadd(h, rest)),
        "zrange" => Some(cmd_zrange(h, rest)),
        "zrevrange" => Some(cmd_zrevrange(h, rest)),
        "zscore" => Some(cmd_zscore(h, rest)),
        "zcard" => Some(cmd_zcard(h, rest)),
        "zrem" => Some(cmd_zrem(h, rest)),
        // TTL
        "expire" => Some(cmd_expire(h, rest, false)),
        "pexpire" => Some(cmd_expire(h, rest, true)),
        "ttl" => Some(cmd_ttl(h, rest, false)),
        "pttl" => Some(cmd_ttl(h, rest, true)),
        "persist" => Some(cmd_persist(h, rest)),
        "setex" => Some(cmd_setex(h, rest, false)),
        "psetex" => Some(cmd_setex(h, rest, true)),
        // TTL 感知版的核心命令（覆盖 handlers.rs 原有逻辑）
        "get" => Some(cmd_get_ttl_aware(h, rest)),
        "del" => Some(cmd_del_ttl_aware(h, rest)),
        "keys" => Some(cmd_keys_filtered(h)),
        "scan" => Some(cmd_scan_filtered(h, rest)),
        "dbsize" => Some(cmd_dbsize_filtered(h)),
        // 未知命令
        _ => None,
    }
}

// ============ Helper ============

fn io(h: &crate::handlers::RespHandler) -> stru::StructureIo<'_> {
    stru::StructureIo::new(&h.engine)
}

// ============ TTL 内存索引（A.8）============
//
// GET/结构读热路径的 expire_if_due 原先每次过引擎 TTL 键点查（含
// advise_all 双跳），无 TTL 的 key 也付这个税——实测 GET 3.9M→2.5M。
// ttl_index 只记带 TTL 的 key：miss（绝大多数）直接跳过引擎检查。
// 引擎内 TAG_TTL 键仍是持久真身，索引纯加速。

/// TTL 索引版过期检查：索引 miss → 未过期（无 TTL）；命中且过 deadline →
/// 执行删除（主键+结构键+TTL 键+索引项）。
/// A.9 空表免锁快判：ttl_any=false 时连 RwLock 读锁都不拿（无 TTL 工作负载
/// 的 GET 热路径零锁）。
fn expire_if_due_indexed(h: &crate::handlers::RespHandler, key: &[u8]) -> bool {
    if !h.ttl_any.load(std::sync::atomic::Ordering::Acquire) {
        return false; // 索引空：无任何 TTL key，免锁免引擎点查
    }
    {
        let idx = h.ttl_index.read();
        match idx.get(key) {
            None => return false, // 无 TTL：免引擎点查
            Some(&deadline) => {
                if stru::now_ms() < deadline {
                    return false;
                }
            }
        }
    }
    expire_delete(h, key);
    true
}

/// 过期删除体（惰性路径与主动扫描共用）：删主键 + 4 类结构键 + TTL 键 +
/// 索引项；索引清空时回写 ttl_any。
fn expire_delete(h: &crate::handlers::RespHandler, key: &[u8]) {
    let _ = h.engine.remove(RESP_NS, key);
    let io = io(h);
    for tag in [stru::TAG_HASH, stru::TAG_LIST, stru::TAG_SET, stru::TAG_ZSET] {
        let _ = io.store(tag, key, None);
    }
    let _ = io.ttl_clear(key);
    let mut idx = h.ttl_index.write();
    idx.remove(key);
    if idx.is_empty() {
        // 写锁内确认真空再回 false（保守：并发 ttl_set 置 true 在锁前）
        h.ttl_any.store(false, std::sync::atomic::Ordering::Release);
    }
}

/// TTL 主动过期扫描（A.11）：周期遍历 ttl_index 清理已过 deadline 的冷 key。
/// 惰性删除只清"被访问的 key"——冷 key 不访问就永远滞留内存；本扫描每
/// TICK_MS 一轮，单轮上限 MAX_PER_SWEEP 条（防大索引长持写锁）。
/// 返回本轮清理数（serve 的后台 ticker 调用；测试直接调用）。
pub fn sweep_expired(h: &crate::handlers::RespHandler) -> usize {
    if !h.ttl_any.load(std::sync::atomic::Ordering::Acquire) {
        return 0;
    }
    let now = stru::now_ms();
    // 读锁内收集到期 key（短持），删除在锁外逐条（expire_delete 自管锁）
    let due: Vec<Vec<u8>> = {
        let idx = h.ttl_index.read();
        idx.iter()
            .filter(|(_, &deadline)| now >= deadline)
            .map(|(k, _)| k.clone())
            .take(MAX_PER_SWEEP)
            .collect()
    };
    for key in &due {
        expire_delete(h, key);
    }
    due.len()
}

/// 单轮扫描上限：写锁分段防大索引阻塞写命令
const MAX_PER_SWEEP: usize = 512;

/// 设 TTL（写引擎真身 + 索引同步）。置 any 在拿写锁**前**——宁可后续
/// 多拿一次读锁，不可让并发 GET 在空表判 false 时漏掉刚设的 TTL。
fn ttl_set(h: &crate::handlers::RespHandler, key: &[u8], deadline_ms: u64) -> Result<(), String> {
    io(h).ttl_store(key, deadline_ms)?;
    h.ttl_any.store(true, std::sync::atomic::Ordering::Release);
    h.ttl_index.write().insert(key.to_vec(), deadline_ms);
    Ok(())
}

/// 清 TTL（PERSIST/DEL 级联）
fn ttl_drop(h: &crate::handlers::RespHandler, key: &[u8]) {
    let _ = io(h).ttl_clear(key);
    let mut idx = h.ttl_index.write();
    idx.remove(key);
    if idx.is_empty() {
        h.ttl_any.store(false, std::sync::atomic::Ordering::Release);
    }
}

/// 读剩余 TTL（索引优先；miss 时也查一次引擎——容忍索引与真身的短暂
/// 不一致窗口：EXPIRE 经 ttl_set 双写，正常路径不漂移）
fn ttl_remaining(h: &crate::handlers::RespHandler, key: &[u8]) -> Option<u64> {
    if let Some(&d) = h.ttl_index.read().get(key) {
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
    match h.engine.get(RESP_NS, &rest[0]) {
        Ok(Some(v)) => {
            let cur: i64 = match String::from_utf8_lossy(&v).parse() {
                Ok(n) => n,
                Err(_) => return Reply::err("value is not an integer or out of range"),
            };
            let new = cur.wrapping_add(delta);
            match h.engine.insert(RESP_NS, &rest[0], new.to_string().as_bytes()) {
                Ok(_) => Reply::Integer(new),
                Err(e) => Reply::err(format!("incr failed: {e:?}")),
            }
        }
        Ok(None) => {
            let new = delta;
            match h.engine.insert(RESP_NS, &rest[0], new.to_string().as_bytes()) {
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
    let old = h.engine.get(RESP_NS, key).ok().flatten().unwrap_or_default();
    let mut combined = old;
    combined.extend_from_slice(val);
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    match h.engine.insert(RESP_NS, key, &combined) {
        Ok(_) => Reply::Integer(combined.len() as i64),
        Err(e) => Reply::err(format!("append failed: {e:?}")),
    }
}

fn cmd_strlen(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'strlen'");
    }
    match h.engine.get(RESP_NS, &rest[0]) {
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
    match h.engine.insert_many(RESP_NS, &pairs) {
        Ok(_) => Reply::ok(),
        Err(_) => {
            for (k, v) in &pairs {
                if h.engine.insert(RESP_NS, k, v).is_err() {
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
    let keys: Vec<&[u8]> = rest.iter().map(|k| k.as_slice()).collect();
    match h.engine.get_many(RESP_NS, &keys) {
        Ok(pairs) => {
            let mut map = std::collections::HashMap::new();
            for (k, v) in pairs {
                map.insert(k, v);
            }
            Reply::Array(
                rest.iter()
                    .map(|k| {
                        map.get(k.as_slice())
                            .map(|v| Reply::Bulk(Some(v.clone())))
                            .unwrap_or(Reply::Bulk(None))
                    })
                    .collect(),
            )
        }
        Err(_) => Reply::Array(rest.iter().map(|_| Reply::Bulk(None)).collect()),
    }
}

fn cmd_getset(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'getset'");
    }
    let old = h.engine.get(RESP_NS, &rest[0]).ok().flatten();
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    match h.engine.insert(RESP_NS, &rest[0], &rest[1]) {
        Ok(_) => Reply::Bulk(old),
        Err(e) => Reply::err(format!("getset failed: {e:?}")),
    }
}

fn cmd_type(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'type'");
    }
    let key = &rest[0];
    if h.engine.get(RESP_NS, key).map(|v| v.is_some()).unwrap_or(false) {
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

fn cmd_flushdb(h: &crate::handlers::RespHandler) -> Reply {
    // 遍历删除全部 key（含内部结构键与 TTL 键）
    match h.engine.iter(RESP_NS) {
        Ok(pairs) => {
            for (k, _) in pairs {
                let _ = h.engine.remove(RESP_NS, &k);
            }
        }
        Err(_) => {}
    }
    // TTL 索引随库清空
    h.ttl_index.write().clear();
    h.ttl_any.store(false, std::sync::atomic::Ordering::Release);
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
    match h.engine.get(RESP_NS, key) {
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
        match h.engine.remove(RESP_NS, key) {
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
        h.ttl_index.write().remove(key);
        // DEL 后可能清空索引——回写 ttl_any
        if h.ttl_index.read().is_empty() {
            h.ttl_any.store(false, std::sync::atomic::Ordering::Release);
        }
    }
    Reply::Integer(deleted)
}

/// KEYS 过滤内部键
fn cmd_keys_filtered(h: &crate::handlers::RespHandler) -> Reply {
    match h.engine.iter(RESP_NS) {
        Ok(pairs) => {
            let filtered: Vec<_> = pairs
                .into_iter()
                .filter(|(k, _)| !stru::is_reserved_key(k))
                .map(|(k, _)| Reply::Bulk(Some(k)))
                .collect();
            Reply::Array(filtered)
        }
        Err(_) => Reply::Array(vec![]),
    }
}

/// SCAN 过滤内部键 + 支持 COUNT
fn cmd_scan_filtered(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.is_empty() {
        return Reply::err("wrong number of arguments for 'scan'");
    }
    let mut count = 10usize;
    let mut i = 1;
    while i < rest.len() {
        let arg = String::from_utf8_lossy(&rest[i]).to_lowercase();
        match arg.as_str() {
            "count" => {
                if let Some(v) = rest.get(i + 1) {
                    if let Ok(n) = String::from_utf8_lossy(v).parse::<usize>() {
                        count = n.min(1000);
                    }
                }
                i += 2;
            }
            "match" => i += 2, // 忽略
            _ => return Reply::err("syntax error"),
        }
    }
    match h.engine.iter(RESP_NS) {
        Ok(pairs) => {
            let filtered: Vec<_> = pairs
                .into_iter()
                .filter(|(k, _)| !stru::is_reserved_key(k))
                .map(|(k, _)| k)
                .take(count)
                .map(|k| Reply::Bulk(Some(k)))
                .collect();
            Reply::Array(vec![
                Reply::Bulk(Some(b"0".to_vec())),
                Reply::Array(filtered),
            ])
        }
        Err(_) => Reply::Array(vec![Reply::Bulk(Some(b"0".to_vec())), Reply::Array(vec![])]),
    }
}

/// DBSIZE 过滤内部键
fn cmd_dbsize_filtered(h: &crate::handlers::RespHandler) -> Reply {
    match h.engine.iter(RESP_NS) {
        Ok(pairs) => {
            let count = pairs
                .into_iter()
                .filter(|(k, _)| !stru::is_reserved_key(k))
                .count();
            Reply::Integer(count as i64)
        }
        Err(_) => Reply::Integer(0),
    }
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
    let map = io(h).hash_load(key);
    match map.iter().find(|(f, _)| f == &rest[1]) {
        Some((_, v)) => Reply::Bulk(Some(v.clone())),
        None => Reply::Bulk(None),
    }
}

fn cmd_hdel(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 2 {
        return Reply::err("wrong number of arguments for 'hdel'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let mut map = io(h).hash_load(key);
    let before = map.len();
    map.retain(|(f, _)| !rest[1..].iter().any(|d| d == f));
    let removed = (before - map.len()) as i64;
    if removed > 0 {
        if let Err(e) = io(h).hash_store(key, &map) {
            return Reply::err(format!("hdel failed: {e}"));
        }
    }
    Reply::Integer(removed)
}

fn cmd_hgetall(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'hgetall'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let map = io(h).hash_load(key);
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
    Reply::Integer(io(h).hash_load(key).len() as i64)
}

fn cmd_hkeys(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'hkeys'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    Reply::Array(io(h).hash_load(key).into_iter().map(|(f, _)| Reply::Bulk(Some(f))).collect())
}

fn cmd_hvals(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'hvals'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    Reply::Array(io(h).hash_load(key).into_iter().map(|(_, v)| Reply::Bulk(Some(v))).collect())
}

fn cmd_hexists(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'hexists'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let map = io(h).hash_load(key);
    Reply::Integer(map.iter().any(|(f, _)| f == &rest[1]) as i64)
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
    let mut map = io(h).hash_load(key);
    let cur: i64 = match map.iter().find(|(f, _)| f == field) {
        Some((_, v)) => match String::from_utf8_lossy(v).parse() {
            Ok(n) => n,
            Err(_) => return Reply::err("hash value is not an integer"),
        },
        None => 0,
    };
    let new = cur.wrapping_add(delta);
    match map.iter_mut().find(|(f, _)| f == field) {
        Some(slot) => slot.1 = new.to_string().into_bytes(),
        None => map.push((field.clone(), new.to_string().into_bytes())),
    }
    match io(h).hash_store(key, &map) {
        Ok(()) => Reply::Integer(new),
        Err(e) => Reply::err(format!("hincrby failed: {e}")),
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

fn cmd_lpop(h: &crate::handlers::RespHandler, rest: &[Vec<u8>], left: bool) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'lpop/rpop'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let mut items = io(h).list_load(key);
    if items.is_empty() {
        return Reply::Bulk(None);
    }
    let popped = if left {
        items.remove(0)
    } else {
        items.pop().unwrap()
    };
    let _ = io(h).list_store(key, &items);
    Reply::Bulk(Some(popped))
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
    if rest.len() != 3 {
        return Reply::err("wrong number of arguments for 'zrange'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let items = io(h).zset_load(key);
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
    // ZRANGE 默认不返回 score，用 WITHSCORES 参数才返回
    Reply::Array(items[start..stop].iter().map(|(_, m)| Reply::Bulk(Some(m.clone()))).collect())
}

fn cmd_zrevrange(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 {
        return Reply::err("wrong number of arguments for 'zrevrange'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let mut items = io(h).zset_load(key);
    items.reverse();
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
    Reply::Array(items[start..stop].iter().map(|(_, m)| Reply::Bulk(Some(m.clone()))).collect())
}

fn cmd_zscore(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'zscore'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let items = io(h).zset_load(key);
    match items.iter().find(|(_, m)| m == &rest[1]) {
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
    Reply::Integer(io(h).zset_load(key).len() as i64)
}

fn cmd_zrem(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 2 {
        return Reply::err("wrong number of arguments for 'zrem'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let mut items = io(h).zset_load(key);
    let before = items.len();
    items.retain(|(_, m)| !rest[1..].iter().any(|mm| mm == m));
    let removed = (before - items.len()) as i64;
    if let Err(e) = io(h).zset_store(key, &items) {
        return Reply::err(format!("zrem failed: {e}"));
    }
    Reply::Integer(removed)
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
    let key_exists = h.engine.get(RESP_NS, key).map(|v| v.is_some()).unwrap_or(false)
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
    let key_exists = h.engine.get(RESP_NS, key).map(|v| v.is_some()).unwrap_or(false)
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
    if let Err(e) = h.engine.insert(RESP_NS, key, value) {
        return Reply::err(format!("setex failed: {e:?}"));
    }
    let deadline = stru::now_ms().saturating_add(ttl_ms);
    match ttl_set(h, key, deadline) {
        Ok(()) => Reply::ok(),
        Err(e) => Reply::err(format!("setex failed: {e}")),
    }
}
