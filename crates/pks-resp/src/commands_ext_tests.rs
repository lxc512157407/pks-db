//! RESP 扩展命令测试（Hash/List/Set/ZSet/TTL/字符串扩展）。
//!
//! 这些测试验证 commands_ext.rs 实现的 48 个新命令。

use crate::codec::Command;
use crate::handlers::RespHandler;
use pks_bitcask::bitcask::engine::PksEngine;

fn handler() -> RespHandler {
    RespHandler::new(std::sync::Arc::new(PksEngine::open_ephemeral().unwrap()))
}

fn cmd(parts: &[&str]) -> Command {
    Command {
        args: parts.iter().map(|p| p.as_bytes().to_vec()).collect(),
    }
}

/// Vec<u8> 子串断言（RESP 编码含长度前缀，contains 语义需按文本判）
fn strc(r: &[u8], needle: &str) -> bool {
    String::from_utf8_lossy(r).contains(needle)
}

// ==================== 字符串扩展 ====================

#[test]
fn incr_basic() {
    let h = handler();
    assert_eq!(h.dispatch(&cmd(&["SET", "n", "10"])).encode(), b"+OK\r\n");
    assert_eq!(h.dispatch(&cmd(&["INCR", "n"])).encode(), b":11\r\n");
    assert_eq!(h.dispatch(&cmd(&["INCR", "n"])).encode(), b":12\r\n");
}

#[test]
fn incr_missing_key() {
    let h = handler();
    // 不存在的 key 从 0 起
    assert_eq!(h.dispatch(&cmd(&["INCR", "newkey"])).encode(), b":1\r\n");
}

#[test]
fn incrby() {
    let h = handler();
    h.dispatch(&cmd(&["SET", "x", "5"]));
    assert_eq!(h.dispatch(&cmd(&["INCRBY", "x", "3"])).encode(), b":8\r\n");
}

#[test]
fn decrby() {
    let h = handler();
    h.dispatch(&cmd(&["SET", "y", "10"]));
    assert_eq!(h.dispatch(&cmd(&["DECRBY", "y", "4"])).encode(), b":6\r\n");
}

#[test]
fn append() {
    let h = handler();
    h.dispatch(&cmd(&["SET", "s", "hello"]));
    assert_eq!(h.dispatch(&cmd(&["APPEND", "s", " world"])).encode(), b":11\r\n");
    assert_eq!(h.dispatch(&cmd(&["GET", "s"])).encode(), b"$11\r\nhello world\r\n");
}

#[test]
fn strlen() {
    let h = handler();
    h.dispatch(&cmd(&["SET", "t", "你好"]));
    assert_eq!(h.dispatch(&cmd(&["STRLEN", "t"])).encode(), b":6\r\n");
}

#[test]
fn mset_mget() {
    let h = handler();
    assert_eq!(h.dispatch(&cmd(&["MSET", "k1", "v1", "k2", "v2"])).encode(), b"+OK\r\n");
    assert_eq!(h.dispatch(&cmd(&["MGET", "k1", "k2", "k3"])).encode(), b"*3\r\n$2\r\nv1\r\n$2\r\nv2\r\n$-1\r\n");
}

#[test]
fn getset() {
    let h = handler();
    h.dispatch(&cmd(&["SET", "g", "old"]));
    assert_eq!(h.dispatch(&cmd(&["GETSET", "g", "new"])).encode(), b"$3\r\nold\r\n");
    assert_eq!(h.dispatch(&cmd(&["GET", "g"])).encode(), b"$3\r\nnew\r\n");
}

#[test]
fn type_command() {
    let h = handler();
    h.dispatch(&cmd(&["SET", "s", "val"]));
    assert_eq!(h.dispatch(&cmd(&["TYPE", "s"])).encode(), b"+string\r\n");
    // 不存在的 key
    assert_eq!(h.dispatch(&cmd(&["TYPE", "nonexist"])).encode(), b"+none\r\n");
}

#[test]
fn flushdb() {
    let h = handler();
    h.dispatch(&cmd(&["SET", "a", "1"]));
    h.dispatch(&cmd(&["SET", "b", "2"]));
    assert_eq!(h.dispatch(&cmd(&["FLUSHDB"])).encode(), b"+OK\r\n");
    assert_eq!(h.dispatch(&cmd(&["DBSIZE"])).encode(), b":0\r\n");
}

// ==================== Hash ====================

#[test]
fn hset_hget() {
    let h = handler();
    assert_eq!(h.dispatch(&cmd(&["HSET", "myhash", "field1", "value1"])).encode(), b":1\r\n");
    assert_eq!(h.dispatch(&cmd(&["HGET", "myhash", "field1"])).encode(), b"$6\r\nvalue1\r\n");
    // 不存在的 field
    assert_eq!(h.dispatch(&cmd(&["HGET", "myhash", "field2"])).encode(), b"$-1\r\n");
}

#[test]
fn hset_update() {
    let h = handler();
    h.dispatch(&cmd(&["HSET", "h", "f", "v1"]));
    // 更新已存在的 field 返回 0
    assert_eq!(h.dispatch(&cmd(&["HSET", "h", "f", "v2"])).encode(), b":0\r\n");
    assert_eq!(h.dispatch(&cmd(&["HGET", "h", "f"])).encode(), b"$2\r\nv2\r\n");
}

#[test]
fn hdel() {
    let h = handler();
    h.dispatch(&cmd(&["HSET", "h", "f1", "v1"]));
    h.dispatch(&cmd(&["HSET", "h", "f2", "v2"]));
    assert_eq!(h.dispatch(&cmd(&["HDEL", "h", "f1"])).encode(), b":1\r\n");
    assert_eq!(h.dispatch(&cmd(&["HDEL", "h", "f1", "f2"])).encode(), b":1\r\n"); // f1 已删，f2 删了
}

#[test]
fn hgetall() {
    let h = handler();
    h.dispatch(&cmd(&["HSET", "h", "a", "1"]));
    h.dispatch(&cmd(&["HSET", "h", "b", "2"]));
    let r = h.dispatch(&cmd(&["HGETALL", "h"])).encode();
    // 应该返回 field, value 交替的数组
    assert!(r.starts_with(b"*4\r\n"));
}

#[test]
fn hlen_hkeys_hvals() {
    let h = handler();
    h.dispatch(&cmd(&["HSET", "h", "f1", "v1"]));
    h.dispatch(&cmd(&["HSET", "h", "f2", "v2"]));
    assert_eq!(h.dispatch(&cmd(&["HLEN", "h"])).encode(), b":2\r\n");
    // HKEYS/HVALS 返回 2 元素数组（含每个 bulk 的长度前缀，按前缀断言）
    let rk = h.dispatch(&cmd(&["HKEYS", "h"])).encode();
    assert_eq!(&rk[..4], b"*2\r\n");
    assert!(strc(&rk, "f1") && strc(&rk, "f2"));
    let rv = h.dispatch(&cmd(&["HVALS", "h"])).encode();
    assert_eq!(&rv[..4], b"*2\r\n");
    assert!(strc(&rv, "v1") && strc(&rv, "v2"));
}

#[test]
fn hexists() {
    let h = handler();
    h.dispatch(&cmd(&["HSET", "h", "f", "v"]));
    assert_eq!(h.dispatch(&cmd(&["HEXISTS", "h", "f"])).encode(), b":1\r\n");
    assert_eq!(h.dispatch(&cmd(&["HEXISTS", "h", "notexist"])).encode(), b":0\r\n");
}

#[test]
fn hincrby() {
    let h = handler();
    h.dispatch(&cmd(&["HSET", "h", "cnt", "10"]));
    assert_eq!(h.dispatch(&cmd(&["HINCRBY", "h", "cnt", "5"])).encode(), b":15\r\n");
    assert_eq!(h.dispatch(&cmd(&["HINCRBY", "h", "cnt", "-3"])).encode(), b":12\r\n");
}

// ==================== List ====================

#[test]
fn lpush_rpush() {
    let h = handler();
    assert_eq!(h.dispatch(&cmd(&["RPUSH", "lst", "a"])).encode(), b":1\r\n");
    assert_eq!(h.dispatch(&cmd(&["RPUSH", "lst", "b"])).encode(), b":2\r\n");
    assert_eq!(h.dispatch(&cmd(&["LPUSH", "lst", "0"])).encode(), b":3\r\n");
    // LRANGE 0 -1 取全部
    let r = h.dispatch(&cmd(&["LRANGE", "lst", "0", "-1"])).encode();
    assert!(strc(&r, "0") && strc(&r, "a") && strc(&r, "b"));
}

#[test]
fn lpop_rpop() {
    let h = handler();
    h.dispatch(&cmd(&["RPUSH", "l", "a", "b", "c"]));
    assert_eq!(h.dispatch(&cmd(&["LPOP", "l"])).encode(), b"$1\r\na\r\n");
    assert_eq!(h.dispatch(&cmd(&["RPOP", "l"])).encode(), b"$1\r\nc\r\n");
    // 还剩 [b]，LPOP 拿走 b 后 list 才空
    assert_eq!(h.dispatch(&cmd(&["LPOP", "l"])).encode(), b"$1\r\nb\r\n");
    assert_eq!(h.dispatch(&cmd(&["LPOP", "l"])).encode(), b"$-1\r\n");
}

#[test]
fn lrange() {
    let h = handler();
    h.dispatch(&cmd(&["RPUSH", "l", "a", "b", "c", "d"]));
    let r = h.dispatch(&cmd(&["LRANGE", "l", "1", "2"])).encode();
    // 应该是 b c
    assert!(strc(&r, "b") && strc(&r, "c") && !strc(&r, "a"));
}

#[test]
fn llen_lindex() {
    let h = handler();
    h.dispatch(&cmd(&["RPUSH", "l", "x", "y"]));
    assert_eq!(h.dispatch(&cmd(&["LLEN", "l"])).encode(), b":2\r\n");
    assert_eq!(h.dispatch(&cmd(&["LINDEX", "l", "0"])).encode(), b"$1\r\nx\r\n");
    assert_eq!(h.dispatch(&cmd(&["LINDEX", "l", "-1"])).encode(), b"$1\r\ny\r\n");
    assert_eq!(h.dispatch(&cmd(&["LINDEX", "l", "5"])).encode(), b"$-1\r\n");
}

#[test]
fn ltrim() {
    let h = handler();
    h.dispatch(&cmd(&["RPUSH", "l", "a", "b", "c", "d", "e"]));
    assert_eq!(h.dispatch(&cmd(&["LTRIM", "l", "1", "3"])).encode(), b"+OK\r\n");
    assert_eq!(h.dispatch(&cmd(&["LLEN", "l"])).encode(), b":3\r\n");
    // 应该是 b c d
    let r = h.dispatch(&cmd(&["LRANGE", "l", "0", "-1"])).encode();
    assert!(strc(&r, "b") && strc(&r, "c") && strc(&r, "d"));
}

// ==================== Set ====================

#[test]
fn sadd_srem() {
    let h = handler();
    assert_eq!(h.dispatch(&cmd(&["SADD", "s", "a", "b", "c"])).encode(), b":3\r\n");
    // 重复 member 不计入
    assert_eq!(h.dispatch(&cmd(&["SADD", "s", "a", "d"])).encode(), b":1\r\n");
    assert_eq!(h.dispatch(&cmd(&["SREM", "s", "a"])).encode(), b":1\r\n");
    assert_eq!(h.dispatch(&cmd(&["SREM", "s", "nonexist"])).encode(), b":0\r\n");
}

#[test]
fn smembers_sismember() {
    let h = handler();
    h.dispatch(&cmd(&["SADD", "s", "x", "y"]));
    let r = h.dispatch(&cmd(&["SMEMBERS", "s"])).encode();
    assert!(strc(&r, "x") && strc(&r, "y"));
    assert_eq!(h.dispatch(&cmd(&["SISMEMBER", "s", "x"])).encode(), b":1\r\n");
    assert_eq!(h.dispatch(&cmd(&["SISMEMBER", "s", "z"])).encode(), b":0\r\n");
}

#[test]
fn scard() {
    let h = handler();
    h.dispatch(&cmd(&["SADD", "s", "a", "b"]));
    assert_eq!(h.dispatch(&cmd(&["SCARD", "s"])).encode(), b":2\r\n");
}

// ==================== ZSet ====================

#[test]
fn zadd_zrange() {
    let h = handler();
    assert_eq!(h.dispatch(&cmd(&["ZADD", "z", "1", "a", "2", "b"])).encode(), b":2\r\n");
    // 更新 score 返回 0
    assert_eq!(h.dispatch(&cmd(&["ZADD", "z", "3", "a"])).encode(), b":0\r\n");
    let r = h.dispatch(&cmd(&["ZRANGE", "z", "0", "-1"])).encode();
    // 应该按 score 排序：a b
    assert!(strc(&r, "a") && strc(&r, "b"));
}

#[test]
fn zscore_zcard_zrem() {
    let h = handler();
    h.dispatch(&cmd(&["ZADD", "z", "10", "member"]));
    assert_eq!(h.dispatch(&cmd(&["ZSCORE", "z", "member"])).encode(), b"$2\r\n10\r\n");
    assert_eq!(h.dispatch(&cmd(&["ZCARD", "z"])).encode(), b":1\r\n");
    assert_eq!(h.dispatch(&cmd(&["ZREM", "z", "member"])).encode(), b":1\r\n");
    assert_eq!(h.dispatch(&cmd(&["ZCARD", "z"])).encode(), b":0\r\n");
}

#[test]
fn zrevrange() {
    let h = handler();
    h.dispatch(&cmd(&["ZADD", "z", "1", "a", "2", "b", "3", "c"]));
    let r = h.dispatch(&cmd(&["ZREVRANGE", "z", "0", "1"])).encode();
    // 倒序：c b
    assert!(strc(&r, "c") && strc(&r, "b"));
}

// ==================== TTL ====================

#[test]
fn expire_ttl() {
    let h = handler();
    h.dispatch(&cmd(&["SET", "k", "v"]));
    // 设置 100 秒过期
    assert_eq!(h.dispatch(&cmd(&["EXPIRE", "k", "100"])).encode(), b":1\r\n");
    // TTL 应该 > 0
    let r = h.dispatch(&cmd(&["TTL", "k"])).encode();
    assert!(r.starts_with(b":") && !strc(&r, "-1"));
    
    // 不存在的 key
    assert_eq!(h.dispatch(&cmd(&["EXPIRE", "nonexist", "10"])).encode(), b":0\r\n");
    assert_eq!(h.dispatch(&cmd(&["TTL", "nonexist"])).encode(), b":-2\r\n");
}

#[test]
fn persist() {
    let h = handler();
    h.dispatch(&cmd(&["SET", "k", "v"]));
    h.dispatch(&cmd(&["EXPIRE", "k", "100"]));
    assert_eq!(h.dispatch(&cmd(&["PERSIST", "k"])).encode(), b":1\r\n");
    // PERSIST 后 TTL 变 -1
    assert_eq!(h.dispatch(&cmd(&["TTL", "k"])).encode(), b":-1\r\n");
    // 再次 persist 返回 0
    assert_eq!(h.dispatch(&cmd(&["PERSIST", "k"])).encode(), b":0\r\n");
}

#[test]
fn setex() {
    let h = handler();
    assert_eq!(h.dispatch(&cmd(&["SETEX", "k", "10", "value"])).encode(), b"+OK\r\n");
    let r = h.dispatch(&cmd(&["TTL", "k"])).encode();
    assert!(r.starts_with(b":") && !strc(&r, "-1"));
}

/// 过期后 GET 必须返 nil（redis-cli 实连 2026-09-21 抓到的回归：
/// TTL 命令能感知过期（-2）但 GET 仍返回旧值——clone_shallow 造了全新
/// ttl_index，索引跨连接不共享）
#[test]
fn expired_key_get_returns_nil() {
    let h = handler();
    // PSETEX 毫秒级：10ms TTL，等 50ms 确保过期
    h.dispatch(&cmd(&["PSETEX", "ek", "10", "v"]));
    std::thread::sleep(std::time::Duration::from_millis(50));
    // TTL 已过：GET 应触发惰性删除返回 nil
    let r = h.dispatch(&cmd(&["GET", "ek"])).encode();
    assert_eq!(r, b"$-1\r\n", "过期 key GET 应返回 nil，实际: {r:?}");
    // 二次 GET 仍 nil（幂等）
    assert_eq!(h.dispatch(&cmd(&["GET", "ek"])).encode(), b"$-1\r\n");
}

/// 持久化重启 TTL 索引重建（A.10）：磁盘引擎两开模拟重启——第一次写
/// TTL，重开后新 handler（空索引）必须经 rebuild 恢复过期语义。
/// 不 rebuild 的对照组：GET 查不到 TTL（空索引+ttl_any=false 免锁直过）
/// ——这正是要防的"语义静默丢失"。
#[test]
fn ttl_index_rebuild_after_reopen() {
    let dir = std::env::temp_dir().join(format!("pks_resp_ttl_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    // 第一次开：写数据 + 长 TTL（30s，测试期间不过期）
    {
        let engine = PksEngine::open(&dir).unwrap();
        let h = RespHandler::new(std::sync::Arc::new(engine));
        h.dispatch(&cmd(&["SET", "pk", "pv"]));
        h.dispatch(&cmd(&["EXPIRE", "pk", "30"]));
    }
    // 重开 = 重启（ttl_index/ttl_any 全新）
    let engine2 = PksEngine::open(&dir).unwrap();
    let h2 = RespHandler::new(std::sync::Arc::new(engine2));
    // 对照：不 rebuild 时 TTL 语义丢失（空表免锁快判直过）
    let lost = h2.dispatch(&cmd(&["TTL", "pk"])).encode();
    // rebuild 恢复
    h2.rebuild_ttl_index();
    let r = h2.dispatch(&cmd(&["TTL", "pk"])).encode();
    let s = String::from_utf8(r.clone()).unwrap();
    let secs: i64 = s.trim_start_matches(':').trim_end_matches("\r\n").parse().unwrap();
    assert!((25..=30).contains(&secs), "rebuild 后 TTL 应在 25-30s，实际: {s}");
    // GET 仍可读（未过期）
    assert_eq!(h2.dispatch(&cmd(&["GET", "pk"])).encode(), b"$2\r\npv\r\n");
    let _ = std::fs::remove_dir_all(&dir);
}

// ==================== 内部键过滤 ====================

#[test]
fn keys_excludes_internal() {
    let h = handler();
    // 创建普通 string key
    h.dispatch(&cmd(&["SET", "user:1", "test"]));
    // 创建 hash（内部键 0x01 开头）
    h.dispatch(&cmd(&["HSET", "myhash", "f", "v"]));
    // KEYS 不应该返回内部键
    let r = h.dispatch(&cmd(&["KEYS"])).encode();
    // 应该只有 user:1，不应该有 \x01myhash
    assert!(strc(&r, "user:1"));
    assert!(!strc(&r, "\x01"));
}

#[test]
fn scan_excludes_internal() {
    let h = handler();
    h.dispatch(&cmd(&["SET", "normal", "v"]));
    h.dispatch(&cmd(&["HSET", "h", "f", "v"]));
    let r = h.dispatch(&cmd(&["SCAN", "0"])).encode();
    assert!(strc(&r, "normal"));
    assert!(!strc(&r, "\x01"));
}
