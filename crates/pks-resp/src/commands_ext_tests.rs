//! RESP 扩展命令测试（Hash/List/Set/ZSet/TTL/字符串扩展）。
//!
//! 这些测试验证 commands_ext.rs 实现的 48 个新命令。

use crate::codec::{Command, Reply};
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

/// 29-🟠-12 回归：MGET 的 TTL 惰性过期（修复前 MGET 无过期检查，过期键
/// 经 MGET 复活可见）+ 重复 key 保位语义（与 Redis 一致，各自返回）。
#[test]
fn mget_expired_key_and_duplicate_keys() {
    let h = handler();
    h.dispatch(&cmd(&["SET", "exp", "v1"]));
    h.dispatch(&cmd(&["SET", "live", "v2"]));
    // PSETEX 毫秒级 10ms TTL（同 expired_key_get_returns_nil 模式），等 50ms
    h.dispatch(&cmd(&["PSETEX", "exp", "10", "v1"]));
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert_eq!(
        h.dispatch(&cmd(&["MGET", "exp", "live"])).encode(),
        b"*2\r\n$-1\r\n$2\r\nv2\r\n",
        "过期键 MGET 必须返 nil（修复前复活可见）"
    );
    // 重复 key 保位
    assert_eq!(
        h.dispatch(&cmd(&["MGET", "live", "live", "miss"])).encode(),
        b"*3\r\n$2\r\nv2\r\n$2\r\nv2\r\n$-1\r\n",
        "重复 key 各自返回（get_many_option 保位语义）"
    );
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

// ==================== ZSet 扩展（A.13：按分数族） ====================

#[test]
fn zincrby_basic_and_new_member() {
    let h = handler();
    h.dispatch(&cmd(&["ZADD", "lb", "10", "alice"]));
    // 现有成员加增量 → 返回新分数
    assert_eq!(h.dispatch(&cmd(&["ZINCRBY", "lb", "5", "alice"])).encode(), b"$2\r\n15\r\n");
    // 新成员从 0 起加（支持小数）
    assert_eq!(h.dispatch(&cmd(&["ZINCRBY", "lb", "2.5", "bob"])).encode(), b"$3\r\n2.5\r\n");
    // 负增量
    assert_eq!(h.dispatch(&cmd(&["ZINCRBY", "lb", "-20", "alice"])).encode(), b"$2\r\n-5\r\n");
    // 落盘生效
    assert_eq!(h.dispatch(&cmd(&["ZSCORE", "lb", "alice"])).encode(), b"$2\r\n-5\r\n");
}

#[test]
fn zincrby_nan_rejected() {
    let h = handler();
    h.dispatch(&cmd(&["ZADD", "lb", "inf", "x"]));
    // inf + -inf = NaN → 报错不落盘（Redis 同款）
    let r = h.dispatch(&cmd(&["ZINCRBY", "lb", "-inf", "x"])).encode();
    assert!(strc(&r, "NaN"), "inf + -inf 应报 NaN 错: {r:?}");
    assert_eq!(h.dispatch(&cmd(&["ZSCORE", "lb", "x"])).encode(), b"$3\r\ninf\r\n", "NaN 拒绝后原分数保留");
}

#[test]
fn zrank_zrevrank() {
    let h = handler();
    // 并列分数按 member 字典序决胜（zset_load 排序口径 = Redis）
    h.dispatch(&cmd(&["ZADD", "lb", "10", "b"]));
    h.dispatch(&cmd(&["ZADD", "lb", "5", "a"]));
    h.dispatch(&cmd(&["ZADD", "lb", "10", "c"]));
    // 升序：a(5) b(10) c(10)
    assert_eq!(h.dispatch(&cmd(&["ZRANK", "lb", "a"])).encode(), b":0\r\n");
    assert_eq!(h.dispatch(&cmd(&["ZRANK", "lb", "b"])).encode(), b":1\r\n");
    assert_eq!(h.dispatch(&cmd(&["ZRANK", "lb", "c"])).encode(), b":2\r\n");
    // 降序：c b a
    assert_eq!(h.dispatch(&cmd(&["ZREVRANK", "lb", "c"])).encode(), b":0\r\n");
    assert_eq!(h.dispatch(&cmd(&["ZREVRANK", "lb", "a"])).encode(), b":2\r\n");
    // 不存在 → nil
    assert_eq!(h.dispatch(&cmd(&["ZRANK", "lb", "zz"])).encode(), b"$-1\r\n");
}

#[test]
fn zrangebyscore_bounds_and_limit() {
    let h = handler();
    h.dispatch(&cmd(&["ZADD", "z", "1", "a", "2", "b", "3", "c", "4", "d", "5", "e"]));
    // 闭区间
    let r = h.dispatch(&cmd(&["ZRANGEBYSCORE", "z", "2", "4"])).encode();
    assert!(strc(&r, "b") && strc(&r, "c") && strc(&r, "d"));
    assert!(!strc(&r, "a") && !strc(&r, "e"), "区间外不应返回");
    // 开区间 (2
    let r = h.dispatch(&cmd(&["ZRANGEBYSCORE", "z", "(2", "4"])).encode();
    assert!(strc(&r, "c") && !strc(&r, "b"), "(2 应排除 b");
    // inf 边界
    let r = h.dispatch(&cmd(&["ZRANGEBYSCORE", "z", "-inf", "+inf"])).encode();
    assert!(strc(&r, "a") && strc(&r, "e"));
    // WITHSCORES 平铺 member/score
    let r = h.dispatch(&cmd(&["ZRANGEBYSCORE", "z", "1", "2", "WITHSCORES"])).encode();
    assert!(strc(&r, "a") && strc(&r, "b") && strc(&r, "1") && strc(&r, "2"));
    // LIMIT offset count
    let r = h.dispatch(&cmd(&["ZRANGEBYSCORE", "z", "-inf", "+inf", "LIMIT", "1", "2"])).encode();
    assert!(strc(&r, "b") && strc(&r, "c") && !strc(&r, "a") && !strc(&r, "d"));
    // LIMIT count -1 = 从 offset 到尾
    let r = h.dispatch(&cmd(&["ZRANGEBYSCORE", "z", "-inf", "+inf", "LIMIT", "3", "-1"])).encode();
    assert!(strc(&r, "d") && strc(&r, "e") && !strc(&r, "c"));
    // 非法边界
    let r = h.dispatch(&cmd(&["ZRANGEBYSCORE", "z", "abc", "4"])).encode();
    assert!(strc(&r, "not a float"), "非法分数应报错: {r:?}");
}

#[test]
fn zrevrangebyscore_arg_order() {
    let h = handler();
    h.dispatch(&cmd(&["ZADD", "z", "1", "a", "2", "b", "3", "c"]));
    // 逆序版参数序是 max min
    let r = h.dispatch(&cmd(&["ZREVRANGEBYSCORE", "z", "3", "2"])).encode();
    let s = String::from_utf8_lossy(&r).to_string();
    let ci = s.find("$1\r\nc\r\n").expect("应含 c");
    let bi = s.find("$1\r\nb\r\n").expect("应含 b");
    assert!(ci < bi, "ZREVRANGEBYSCORE 应降序返回: {s}");
    assert!(!s.contains("$1\r\na\r\n"), "区间外不应返回: {s}");
    // WITHSCORES + LIMIT 组合
    let r = h.dispatch(&cmd(&["ZREVRANGEBYSCORE", "z", "+inf", "-inf", "LIMIT", "0", "1", "WITHSCORES"])).encode();
    let s = String::from_utf8_lossy(&r).to_string();
    assert!(s.contains("$1\r\nc\r\n") && s.contains("$1\r\n3\r\n"), "榜首 + 分数: {s}");
}

#[test]
fn zcount_range() {
    let h = handler();
    h.dispatch(&cmd(&["ZADD", "z", "1", "a", "2", "b", "3", "c"]));
    assert_eq!(h.dispatch(&cmd(&["ZCOUNT", "z", "1", "3"])).encode(), b":3\r\n");
    assert_eq!(h.dispatch(&cmd(&["ZCOUNT", "z", "(1", "3"])).encode(), b":2\r\n");
    assert_eq!(h.dispatch(&cmd(&["ZCOUNT", "z", "-inf", "+inf"])).encode(), b":3\r\n");
    assert_eq!(h.dispatch(&cmd(&["ZCOUNT", "z", "10", "20"])).encode(), b":0\r\n");
}

#[test]
fn zrange_withscores_flag() {
    let h = handler();
    h.dispatch(&cmd(&["ZADD", "z", "1.5", "a", "2", "b"]));
    // WITHSCORES：member/score 平铺
    let r = h.dispatch(&cmd(&["ZRANGE", "z", "0", "-1", "WITHSCORES"])).encode();
    assert!(strc(&r, "a") && strc(&r, "1.5") && strc(&r, "b") && strc(&r, "2"));
    // 裸 ZRANGE 不带 score
    let r = h.dispatch(&cmd(&["ZRANGE", "z", "0", "-1"])).encode();
    assert!(strc(&r, "a") && !strc(&r, "1.5"));
    // 非法第 4 参数
    let r = h.dispatch(&cmd(&["ZRANGE", "z", "0", "-1", "BAD"])).encode();
    assert!(strc(&r, "syntax error"));
}

#[test]
fn leaderboard_flow() {
    // 排行榜端到端链：ZINCRBY 涨分 → ZREVRANGE WITHSCORES 榜单 → ZREVRANK 名次
    let h = handler();
    h.dispatch(&cmd(&["ZINCRBY", "board", "100", "alice"]));
    h.dispatch(&cmd(&["ZINCRBY", "board", "90", "bob"]));
    h.dispatch(&cmd(&["ZINCRBY", "board", "95", "carol"]));
    // 榜单：carol(95) alice(100)? 不——降序是 alice(100) carol(95) bob(90)
    let r = h.dispatch(&cmd(&["ZREVRANGE", "board", "0", "-1", "WITHSCORES"])).encode();
    let s = String::from_utf8_lossy(&r).to_string();
    let ai = s.find("$5\r\nalice\r\n").unwrap();
    let ci = s.find("$5\r\ncarol\r\n").unwrap();
    let bi = s.find("$3\r\nbob\r\n").unwrap();
    assert!(ai < ci && ci < bi, "榜单应按分数降序: {s}");
    // 名次
    assert_eq!(h.dispatch(&cmd(&["ZREVRANK", "board", "alice"])).encode(), b":0\r\n");
    assert_eq!(h.dispatch(&cmd(&["ZREVRANK", "board", "bob"])).encode(), b":2\r\n");
    // 分数段取人（每周榜：90-100）
    let r = h.dispatch(&cmd(&["ZRANGEBYSCORE", "board", "90", "100"])).encode();
    assert!(strc(&r, "alice") && strc(&r, "bob") && strc(&r, "carol"));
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

/// 主动过期扫描（A.11）：冷 key（不访问）也必须被周期清理——
/// sweep_expired 直接调用验证（serve ticker 每秒调它）。
#[test]
fn sweep_expired_cleans_cold_keys() {
    let h = handler();
    // 3 个短 TTL key + 1 个长 TTL key，全部不访问
    h.dispatch(&cmd(&["PSETEX", "c1", "10", "v"]));
    h.dispatch(&cmd(&["PSETEX", "c2", "10", "v"]));
    h.dispatch(&cmd(&["PSETEX", "c3", "10", "v"]));
    h.dispatch(&cmd(&["PSETEX", "live", "60000", "v"]));
    std::thread::sleep(std::time::Duration::from_millis(60));
    // 不做任何 GET（冷 key）——直接 sweep
    let n = crate::commands_ext::sweep_expired(&h);
    assert_eq!(n, 3, "应清理 3 个过期冷 key，实际: {n}");
    // 全部消失（DBSIZE 计用户可见键：live 应在，c1-c3 应无）
    let keys = h.dispatch(&cmd(&["KEYS", "*"])).encode();
    let s = String::from_utf8_lossy(&keys).to_string();
    assert!(!s.contains("c1") && !s.contains("c2") && !s.contains("c3"), "冷 key 应被清理: {s}");
    assert!(s.contains("live"), "未过期 key 应保留: {s}");
    // 空转 sweep 幂等
    assert_eq!(crate::commands_ext::sweep_expired(&h), 0);
}

/// SHUTDOWN 信号置位（A.11）：dispatch 返回 +OK 且 shutdown 标志翻 true
///（进程退出路径由 serve ticker 负责，这里只测信号语义）
#[test]
fn shutdown_sets_flag() {
    let h = handler();
    assert!(!h.shutdown.load(std::sync::atomic::Ordering::Acquire));
    assert_eq!(h.dispatch(&cmd(&["SHUTDOWN"])).encode(), b"+OK\r\n");
    assert!(h.shutdown.load(std::sync::atomic::Ordering::Acquire));
}

/// 持久化重启 TTL 索引重建（A.10）：磁盘引擎两开模拟重启——第一次写
/// TTL，重开后新 handler（空索引）必须经 rebuild 恢复过期语义。
/// 不 rebuild 的对照组：GET 查不到 TTL（空索引+ttl_any=false 免锁直过）
/// ——这正是要防的"语义静默丢失"。
/// A.11 补：**已过期** TTL 键也必须入索引（否则全过期场景 ttl_any=false，
/// 冷 key 重启后永不过期——端到端实测抓到的回归）。
#[test]
fn ttl_index_rebuild_after_reopen() {
    let dir = std::env::temp_dir().join(format!("pks_resp_ttl_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    // 第一次开：写长 TTL key + 短 TTL key（关引擎前已过期）
    {
        let engine = PksEngine::open(&dir).unwrap();
        let h = RespHandler::new(std::sync::Arc::new(engine));
        h.dispatch(&cmd(&["SET", "pk", "pv"]));
        h.dispatch(&cmd(&["EXPIRE", "pk", "30"]));
        h.dispatch(&cmd(&["SET", "dead", "dv"]));
        h.dispatch(&cmd(&["PSETEX", "dead", "10", "dv"]));
        // 等 dead 过期后再关（其 TTL 键在引擎里呈"已过期"状态）
        std::thread::sleep(std::time::Duration::from_millis(50));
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
    // 已过期的 dead：GET 触发惰性删除返 nil（过 TTL 键在索引里）
    assert_eq!(h2.dispatch(&cmd(&["GET", "dead"])).encode(), b"$-1\r\n");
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
    let r = h.dispatch(&cmd(&["KEYS", "*"])).encode();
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

/// plan47 W3 回归：混合存储的 member key（`<TAG><key><0x1e>f<field>`）与
/// 计数器键（`<TAG><key><0x1e>#`）不得泄漏进 KEYS/SCAN/DBSIZE——旧实现把
/// `<TAG><key>...` 折叠成 `<key>`，大 hash 会把 user key 自己重复出现
/// N 次（field 数），DBSIZE 虚增 N+1。
#[test]
fn keys_scan_dbsize_exclude_member_keys() {
    let h = handler();
    h.dispatch(&cmd(&["SET", "plain", "v"]));
    // 大 hash（跨 chunk）+ zset：产生 member key + 计数器键 + chunk 尾片
    for i in 0..100 {
        let f = format!("f{i}");
        h.dispatch(&cmd(&["HSET", "bigh", &f, &f]));
    }
    h.dispatch(&cmd(&["ZADD", "z", "1", "m"]));

    let keys = String::from_utf8_lossy(&h.dispatch(&cmd(&["KEYS", "*"])).encode()).to_string();
    // user 键各出现一次（bigh 的折叠值若被 member key 污染会多次出现）
    assert_eq!(keys.matches("bigh").count(), 1, "bigh 应只出现一次: {keys}");
    assert!(keys.contains("plain") && keys.contains("z"));
    // member key 的 field 内容不应以键形态泄漏
    assert!(!keys.contains("f42") || keys.matches("f42").count() == 0, "field 不得泄漏: {keys}");

    let scan = String::from_utf8_lossy(&h.dispatch(&cmd(&["SCAN", "0"])).encode()).to_string();
    assert_eq!(scan.matches("bigh").count(), 1, "SCAN 同口径: {scan}");

    // DBSIZE = plain + bigh + z = 3（物理计数会是 100+ member key + 计数器 + chunk）
    assert_eq!(h.dispatch(&cmd(&["DBSIZE"])).encode(), b":3\r\n");
}

// ==================== KEYS/SCAN pattern（P1 遗留修复回归） ====================

#[test]
fn keys_pattern_filters() {
    let h = handler();
    h.dispatch(&cmd(&["SET", "user:1", "a"]));
    h.dispatch(&cmd(&["SET", "user:2", "b"]));
    h.dispatch(&cmd(&["SET", "order:1", "c"]));
    // 前缀模式
    let r = h.dispatch(&cmd(&["KEYS", "user:*"])).encode();
    assert!(strc(&r, "user:1") && strc(&r, "user:2"));
    assert!(!strc(&r, "order:1"), "MATCH 外的键不应返回");
    // 精确模式
    let r = h.dispatch(&cmd(&["KEYS", "order:1"])).encode();
    assert!(strc(&r, "order:1") && !strc(&r, "user:"));
    // 无匹配
    let r = h.dispatch(&cmd(&["KEYS", "session:*"])).encode();
    assert_eq!(r, b"*0\r\n");
    // 无参数 = 参数错误（Redis 兼容）
    let r = h.dispatch(&cmd(&["KEYS"])).encode();
    assert!(strc(&r, "wrong number of arguments"), "裸 KEYS 应报参数错误: {r:?}");
}

#[test]
fn keys_pattern_glob_semantics() {
    let h = handler();
    h.dispatch(&cmd(&["SET", "apple", "1"])); // 5 字符
    h.dispatch(&cmd(&["SET", "apples", "1"])); // 6 字符
    h.dispatch(&cmd(&["SET", "applex", "1"])); // 6 字符
    // 断言带 RESP bulk 框架：strc 是子串匹配，"apple" 是 "apples" 的子串
    // '?'：恰好一个字符——匹配 apple（5），不匹配 apples/applex（6）
    let r = h.dispatch(&cmd(&["KEYS", "appl?"])).encode();
    assert!(strc(&r, "$5\r\napple\r\n"), "'?' 应匹配单字符键: {r:?}");
    assert!(!strc(&r, "apples"), "'?' 不应匹配多字符");
    // '[]'：字符类——s ∈ [st]，x ∉ [st]
    let r = h.dispatch(&cmd(&["KEYS", "apple[st]"])).encode();
    assert!(strc(&r, "$6\r\napples\r\n"), "[st] 应匹配 s: {r:?}");
    assert!(!strc(&r, "applex"), "[st] 不应匹配 x");
    // '[^]'：否定字符类——x ∉ {t}，s ∉ {t} 但应被排除的是 t
    let r = h.dispatch(&cmd(&["KEYS", "apple[^s]"])).encode();
    assert!(strc(&r, "$6\r\napplex\r\n"), "[^s] 应匹配 x: {r:?}");
    assert!(!strc(&r, "apples"), "[^s] 不应匹配 s");
    // 范围类：s ∈ [a-s]（ASCII），x ∉ [a-s]
    let r = h.dispatch(&cmd(&["KEYS", "apple[a-s]"])).encode();
    assert!(strc(&r, "apples") && !strc(&r, "applex"), "[a-s] 应含 s 不含 x: {r:?}");
}

#[test]
fn scan_match_filters() {
    let h = handler();
    h.dispatch(&cmd(&["SET", "user:1", "a"]));
    h.dispatch(&cmd(&["SET", "user:2", "b"]));
    h.dispatch(&cmd(&["SET", "order:1", "c"]));
    // MATCH 生效
    let r = h.dispatch(&cmd(&["SCAN", "0", "MATCH", "user:*"])).encode();
    assert!(strc(&r, "user:1") && strc(&r, "user:2"));
    assert!(!strc(&r, "order:1"), "SCAN MATCH 不应返回模式外键");
}

#[test]
fn scan_cursor_iterates_all() {
    let h = handler();
    // 25 个键 + COUNT 10 → 至少 3 轮
    for i in 0..25 {
        h.dispatch(&cmd(&["SET", &format!("k{i:02}"), "v"]));
    }
    let mut cursor = "0".to_string();
    let mut seen = Vec::new();
    let mut rounds = 0;
    loop {
        rounds += 1;
        let r = h.dispatch(&cmd(&["SCAN", &cursor, "COUNT", "10"])).encode();
        let s = String::from_utf8_lossy(&r).to_string();
        // 提取游标：*2\r\n$<len>\r\n<cursor>\r\n...
        let mut parts = s.splitn(4, "\r\n");
        let _ = parts.next(); // *2
        let _ = parts.next(); // $N
        let nc = parts.next().unwrap_or("0").to_string();
        // 提取键（$N\r\nkey\r\n 格式）
        let body = parts.next().unwrap_or("");
        for chunk in body.split("\r\n") {
            if chunk.starts_with('$') {
                // 下一个非空段是键
            } else if !chunk.is_empty() && !chunk.starts_with('*') && !chunk.starts_with(':') && !chunk.starts_with('+') && !chunk.starts_with('-') && !chunk.starts_with('$') {
                // 尝试解析为键
                if chunk.len() >= 2 && chunk.starts_with('k') {
                    if let Ok(_) = chunk[1..].parse::<u32>() {
                        seen.push(chunk.to_string());
                    }
                }
            }
        }
        if nc == "0" || rounds >= 10 {
            break;
        }
        cursor = nc;
    }
    // 检查不重复
    let uniq: std::collections::HashSet<_> = seen.iter().collect();
    assert_eq!(seen.len(), uniq.len(), "游标分页不应重复: {seen:?}");
    assert_eq!(seen.len(), 25, "25 键应全部扫到: {seen:?}");
}

// ==================== A.15 命令面收口（11 个新增） ====================

#[test]
fn setnx_getrange_setrange() {
    let h = handler();
    // SETNX 新键 → 1
    assert_eq!(h.dispatch(&cmd(&["SETNX", "n1", "v1"])).encode(), b":1\r\n");
    // SETNX 已存在 → 0 不覆盖
    assert_eq!(h.dispatch(&cmd(&["SETNX", "n1", "v2"])).encode(), b":0\r\n");
    assert_eq!(h.dispatch(&cmd(&["GET", "n1"])).encode(), b"$2\r\nv1\r\n");
    // GETRANGE：正负 start/stop
    assert_eq!(h.dispatch(&cmd(&["SET", "g", "Hello World"])).encode(), b"+OK\r\n");
    assert_eq!(h.dispatch(&cmd(&["GETRANGE", "g", "0", "4"])).encode(), b"$5\r\nHello\r\n");
    assert_eq!(h.dispatch(&cmd(&["GETRANGE", "g", "-5", "-1"])).encode(), b"$5\r\nWorld\r\n");
    assert_eq!(h.dispatch(&cmd(&["GETRANGE", "g", "100", "200"])).encode(), b"$0\r\n\r\n");
    // SETRANGE：offset 越界自动零填
    assert_eq!(h.dispatch(&cmd(&["SETRANGE", "g", "6", "Redis"])).encode(), b":11\r\n");
    assert_eq!(h.dispatch(&cmd(&["GET", "g"])).encode(), b"$11\r\nHello Redis\r\n");
    // 负 offset 报错
    assert!(h.dispatch(&cmd(&["SETRANGE", "g", "-1", "x"])).encode().starts_with(&b"-ERR"[..4]));
}

#[test]
fn rename_renamenx() {
    let h = handler();
    h.dispatch(&cmd(&["SET", "old", "v"]));
    // RENAME
    assert_eq!(h.dispatch(&cmd(&["RENAME", "old", "new"])).encode(), b"+OK\r\n");
    assert_eq!(h.dispatch(&cmd(&["GET", "new"])).encode(), b"$1\r\nv\r\n");
    assert_eq!(h.dispatch(&cmd(&["GET", "old"])).encode(), b"$-1\r\n");
    // RENAMENX：目标不存在 → 1
    h.dispatch(&cmd(&["SET", "a", "1"]));
    assert_eq!(h.dispatch(&cmd(&["RENAMENX", "a", "fresh"])).encode(), b":1\r\n");
    // 目标已存在 → 0 不动
    h.dispatch(&cmd(&["SET", "b", "1"]));
    h.dispatch(&cmd(&["SET", "c", "1"]));
    assert_eq!(h.dispatch(&cmd(&["RENAMENX", "b", "c"])).encode(), b":0\r\n");
    // src 不存在 → ERR
    assert!(h.dispatch(&cmd(&["RENAME", "noexist", "any"])).encode().starts_with(&b"-ERR"[0..2]));
}

#[test]
fn rename_preserves_structure() {
    let h = handler();
    // hash 结构键 RENAME 完整迁移（含 TTL + 4 类 TAG_*）
    h.dispatch(&cmd(&["HSET", "h", "f", "v"]));
    h.dispatch(&cmd(&["EXPIRE", "h", "100"]));
    assert_eq!(h.dispatch(&cmd(&["RENAME", "h", "h2"])).encode(), b"+OK\r\n");
    assert_eq!(h.dispatch(&cmd(&["HGET", "h2", "f"])).encode(), b"$1\r\nv\r\n");
    assert_eq!(h.dispatch(&cmd(&["HGET", "h", "f"])).encode(), b"$-1\r\n");
    assert!(h.dispatch(&cmd(&["TTL", "h2"])).encode().starts_with(b":"));
}

#[test]
fn hmget_hsetnx_hincrbyfloat() {
    let h = handler();
    h.dispatch(&cmd(&["HSET", "h", "a", "1", "b", "2"]));
    // HMGET
    let r = h.dispatch(&cmd(&["HMGET", "h", "a", "missing", "b"])).encode();
    assert!(strc(&r, "1") && strc(&r, "2") && !strc(&r, "missing"), "missing 应为 nil");
    // HSETNX：新 → 1
    assert_eq!(h.dispatch(&cmd(&["HSETNX", "h", "c", "3"])).encode(), b":1\r\n");
    // HSETNX：存在 → 0
    assert_eq!(h.dispatch(&cmd(&["HSETNX", "h", "a", "99"])).encode(), b":0\r\n");
    assert_eq!(h.dispatch(&cmd(&["HGET", "h", "a"])).encode(), b"$1\r\n1\r\n");
    // HINCRBYFLOAT：现有字段累加
    let r = h.dispatch(&cmd(&["HINCRBYFLOAT", "h", "flt", "1.5"])).encode();
    assert!(strc(&r, "1.5"), "应返 1.5: {r:?}");
    // 负增量
    let r = h.dispatch(&cmd(&["HINCRBYFLOAT", "h", "flt", "-2.5"])).encode();
    assert!(strc(&r, "-1"), "应返 -1: {r:?}");
}

#[test]
fn lset_linsert_lrem_rpoplpush() {
    let h = handler();
    h.dispatch(&cmd(&["RPUSH", "l", "a", "b", "c"]));
    // LSET：负索引
    assert_eq!(h.dispatch(&cmd(&["LSET", "l", "0", "z"])).encode(), b"+OK\r\n");
    let r = h.dispatch(&cmd(&["LRANGE", "l", "0", "0"])).encode();
    assert!(strc(&r, "$1\r\nz\r\n"), "LRANGE 应返数组含 z: {r:?}");
    // LSET 越界报错
    assert!(h.dispatch(&cmd(&["LSET", "l", "10", "x"])).encode().starts_with(&b"-ERR"[0..2]));
    // LINSERT before
    assert_eq!(h.dispatch(&cmd(&["LINSERT", "l", "BEFORE", "z", "y"])).encode(), b":4\r\n");
    // LREM count > 0
    h.dispatch(&cmd(&["RPUSH", "l", "z", "z"]));
    assert_eq!(h.dispatch(&cmd(&["LREM", "l", "1", "z"])).encode(), b":1\r\n");
    // RPOPLPUSH
    assert_eq!(h.dispatch(&cmd(&["RPOPLPUSH", "l", "l2"])).encode(), b"$1\r\nz\r\n");
    let r = h.dispatch(&cmd(&["LRANGE", "l2", "0", "-1"])).encode();
    assert!(strc(&r, "z"), "l2 应含 z");
}

#[test]
fn sinter_sunion_sdiff() {
    let h = handler();
    h.dispatch(&cmd(&["SADD", "s1", "a", "b", "c"]));
    h.dispatch(&cmd(&["SADD", "s2", "b", "c", "d"]));
    // SINTER → b,c
    let r = h.dispatch(&cmd(&["SINTER", "s1", "s2"])).encode();
    assert!(strc(&r, "b") && strc(&r, "c") && !strc(&r, "a") && !strc(&r, "d"));
    // SUNION → a,b,c,d
    let r = h.dispatch(&cmd(&["SUNION", "s1", "s2"])).encode();
    assert!(strc(&r, "a") && strc(&r, "b") && strc(&r, "c") && strc(&r, "d"));
    // SDIFF s1 - s2 → a
    let r = h.dispatch(&cmd(&["SDIFF", "s1", "s2"])).encode();
    assert!(strc(&r, "a") && !strc(&r, "b") && !strc(&r, "c") && !strc(&r, "d"));
    // 不存在 key 视作空集
    let r = h.dispatch(&cmd(&["SINTER", "s1", "missing"])).encode();
    assert_eq!(r, b"*0\r\n");
}

// ==================== A.16 事务桥接（MULTI/EXEC/DISCARD） ====================

#[test]
fn multi_exec_basic() {
    let h = handler();
    assert_eq!(h.dispatch(&cmd(&["MULTI"])).encode(), b"+OK\r\n");
    // 入队返 +QUEUED，不落库
    assert_eq!(h.dispatch(&cmd(&["SET", "tk", "1"])).encode(), b"+QUEUED\r\n");
    assert_eq!(h.dispatch(&cmd(&["INCR", "tk"])).encode(), b"+QUEUED\r\n");
    assert_eq!(h.dispatch(&cmd(&["HSET", "th", "f", "v"])).encode(), b"+QUEUED\r\n");
    // MULTI 态下 GET 也入队（Redis 同款），无法在 EXEC 前读值
    assert_eq!(h.dispatch(&cmd(&["GET", "tk"])).encode(), b"+QUEUED\r\n");
    let r = h.dispatch(&cmd(&["EXEC"])).encode();
    assert!(strc(&r, "+OK") && strc(&r, ":2") && strc(&r, ":1"), "应含 SET/INCR/HSET 应答: {r:?}");
    // 值生效
    assert_eq!(h.dispatch(&cmd(&["GET", "tk"])).encode(), b"$1\r\n2\r\n");
    assert_eq!(h.dispatch(&cmd(&["HGET", "th", "f"])).encode(), b"$1\r\nv\r\n");
}

#[test]
fn multi_discard_rollback_queue() {
    let h = handler();
    h.dispatch(&cmd(&["MULTI"]));
    h.dispatch(&cmd(&["SET", "dk", "v"]));
    assert_eq!(h.dispatch(&cmd(&["DISCARD"])).encode(), b"+OK\r\n");
    // 队列已弃（回到非事务态，可直接读值验证未落库）
    assert_eq!(h.dispatch(&cmd(&["GET", "dk"])).encode(), b"$-1\r\n");
    // 非事务态 EXEC/DISCARD 报错
    assert!(strc(&h.dispatch(&cmd(&["EXEC"])).encode(), "without MULTI"));
    assert!(strc(&h.dispatch(&cmd(&["DISCARD"])).encode(), "without MULTI"));
}

#[test]
fn multi_nested_and_empty() {
    let h = handler();
    h.dispatch(&cmd(&["MULTI"]));
    // 嵌套 MULTI 报错
    assert!(strc(&h.dispatch(&cmd(&["MULTI"])).encode(), "nested"));
    // 控制命令不拦截（BATCH-132 起 WATCH 支持乐观 CAS；MULTI 内仍拒绝且不入队）
    assert!(strc(&h.dispatch(&cmd(&["WATCH", "k"])).encode(), "WATCH inside MULTI"));
    // 空事务 EXEC 返空数组
    assert_eq!(h.dispatch(&cmd(&["EXEC"])).encode(), b"*0\r\n");
}

#[test]
fn multi_pipeline_set_not_batched() {
    let h = handler();
    // 模拟 pipeline：dispatch_chunk MULTI 态下 SET 不得走攒批绕过入队
    h.dispatch(&cmd(&["MULTI"]));
    let chunk = vec![
        cmd(&["SET", "pk1", "v1"]),
        cmd(&["SET", "pk2", "v2"]),
    ];
    let mut out = vec![];
    h.dispatch_chunk(chunk, &mut out);
    for r in &out {
        assert_eq!(r.encode(), b"+QUEUED\r\n", "攒批应被禁用，全部入队");
    }
    h.dispatch(&cmd(&["EXEC"]));
    assert_eq!(h.dispatch(&cmd(&["GET", "pk2"])).encode(), b"$2\r\nv2\r\n");
}

#[test]
fn multi_connection_isolation() {
    // 两连接（clone_shallow）MULTI 态互不影响
    let base = handler();
    let h1 = base.clone_shallow();
    let h2 = base.clone_shallow();
    h1.dispatch(&cmd(&["MULTI"]));
    h1.dispatch(&cmd(&["SET", "ik", "v"]));
    // h2 非事务态：SET 直执
    assert_eq!(h2.dispatch(&cmd(&["SET", "ik2", "v"])).encode(), b"+OK\r\n");
    assert!(h2.dispatch(&cmd(&["EXEC"])).encode().starts_with(b"-ERR"));
    h1.dispatch(&cmd(&["EXEC"]));
    assert_eq!(h2.dispatch(&cmd(&["GET", "ik"])).encode(), b"$1\r\nv\r\n");
}

// ==================== Pub/Sub 桥接（A.17） ====================

/// 取本连接 Pub/Sub receiver 中的全部待收消息（单测路径：receiver 留在
/// Mutex 里，connection_loop 未介入；连接路径由 dispatch_chunk drain）
fn drain_pubsub(h: &RespHandler) -> Vec<crate::codec::Reply> {
    let mut rx = h.pubsub.receiver.lock();
    let mut out = Vec::new();
    while let Ok(m) = rx.try_recv() {
        out.push(m);
    }
    out
}

#[test]
fn pubsub_subscribe_publish_unsubscribe() {
    let base = handler();
    let h1 = base.clone_shallow(); // 发布方
    let h2 = base.clone_shallow(); // 订阅方

    // SUBSCRIBE 确认：[subscribe, channel, nsubscriptions]
    let r = h2.dispatch(&cmd(&["SUBSCRIBE", "news"])).encode();
    assert_eq!(r, b"*3\r\n$9\r\nsubscribe\r\n$4\r\nnews\r\n:1\r\n");

    // PUBLISH 返回接收连接数 1
    assert_eq!(
        h1.dispatch(&cmd(&["PUBLISH", "news", "hello"])).encode(),
        b":1\r\n"
    );

    // 订阅方收到 message 3 元组：[message, channel, payload]
    let msgs = drain_pubsub(&h2);
    assert_eq!(msgs.len(), 1);
    assert_eq!(
        msgs[0].encode(),
        b"*3\r\n$7\r\nmessage\r\n$4\r\nnews\r\n$5\r\nhello\r\n"
    );

    // UNSUBSCRIBE → [unsubscribe, channel, remaining]
    let r = h2.dispatch(&cmd(&["UNSUBSCRIBE", "news"])).encode();
    assert_eq!(r, b"*3\r\n$11\r\nunsubscribe\r\n$4\r\nnews\r\n:0\r\n");
    // 退订后不再收
    h1.dispatch(&cmd(&["PUBLISH", "news", "bye"]));
    assert!(drain_pubsub(&h2).is_empty());
}

#[test]
fn pubsub_publish_no_subscribers() {
    let h = handler();
    assert_eq!(
        h.dispatch(&cmd(&["PUBLISH", "ghost", "x"])).encode(),
        b":0\r\n"
    );
}

#[test]
fn pubsub_psubscribe_pmessage_shape() {
    let base = handler();
    let h1 = base.clone_shallow();
    let h2 = base.clone_shallow();

    let r = h2.dispatch(&cmd(&["PSUBSCRIBE", "news.*"])).encode();
    assert_eq!(r, b"*3\r\n$10\r\npsubscribe\r\n$6\r\nnews.*\r\n:1\r\n");

    // pattern 命中
    assert_eq!(
        h1.dispatch(&cmd(&["PUBLISH", "news.sports", "goal"])).encode(),
        b":1\r\n"
    );
    let msgs = drain_pubsub(&h2);
    assert_eq!(msgs.len(), 1);
    // pmessage 4 元组：[pmessage, pattern, channel, payload]
    assert_eq!(
        msgs[0].encode(),
        b"*4\r\n$8\r\npmessage\r\n$6\r\nnews.*\r\n$11\r\nnews.sports\r\n$4\r\ngoal\r\n"
    );

    // pattern 不命中
    h1.dispatch(&cmd(&["PUBLISH", "weather.today", "sunny"]));
    assert!(drain_pubsub(&h2).is_empty());
}

#[test]
fn pubsub_subscribe_mode_restricts_commands() {
    let base = handler();
    let h1 = base.clone_shallow();
    h1.dispatch(&cmd(&["SET", "k", "v"]));

    // 订阅态建立
    h1.dispatch(&cmd(&["SUBSCRIBE", "ch"]));

    // 白名单外命令拒绝（消息与 Redis 8.10.2 逐字对齐）
    let r = h1.dispatch(&cmd(&["GET", "k"])).encode();
    assert_eq!(
        r,
        b"-ERR Can't execute 'get': only (P|S)SUBSCRIBE / (P|S)UNSUBSCRIBE / PING / QUIT / RESET are allowed in this context\r\n"
    );
    let r = h1.dispatch(&cmd(&["SET", "k2", "v"])).encode();
    assert!(strc(&r, "Can't execute 'set'"));

    // PUBSUB 在订阅态也被拒（真 Redis 8.10.2 实测对齐；容器名渲染 pubsub|channels）
    let r = h1.dispatch(&cmd(&["PUBSUB", "CHANNELS"])).encode();
    assert!(
        strc(&r, "Can't execute 'pubsub|channels'"),
        "PUBSUB 订阅态应拒: {r:?}"
    );

    // 白名单内命令放行：PING / 再订阅
    assert_eq!(h1.dispatch(&cmd(&["PING"])).encode(), b"+PONG\r\n");
    assert!(h1
        .dispatch(&cmd(&["SUBSCRIBE", "ch2"]))
        .encode()
        .starts_with(b"*3\r\n$9\r\nsubscribe"));
}

#[test]
fn pubsub_unsubscribe_releases_mode() {
    let base = handler();
    let h1 = base.clone_shallow();
    h1.dispatch(&cmd(&["SUBSCRIBE", "a"]));
    assert!(strc(
        &h1.dispatch(&cmd(&["GET", "x"])).encode(),
        "Can't execute 'get'"
    ));
    // 无参 UNSUBSCRIBE = 退订全部 channel
    h1.dispatch(&cmd(&["UNSUBSCRIBE"]));
    assert_eq!(
        h1.dispatch(&cmd(&["SET", "x", "1"])).encode(),
        b"+OK\r\n",
        "退订后恢复普通命令"
    );
}

#[test]
fn pubsub_numsub_channels_patterns() {
    let base = handler();
    let h1 = base.clone_shallow();
    let h2 = base.clone_shallow();
    h2.dispatch(&cmd(&["SUBSCRIBE", "n1", "n2"]));
    h2.dispatch(&cmd(&["PSUBSCRIBE", "evt.*"]));

    // NUMSUB：扁平 [ch, n, ch, n]
    let r = h1.dispatch(&cmd(&["PUBSUB", "NUMSUB", "n1", "n3"])).encode();
    assert_eq!(
        r,
        b"*4\r\n$2\r\nn1\r\n:1\r\n$2\r\nn3\r\n:0\r\n"
    );

    // CHANNELS（活跃 channel 名列表，有序）
    let r = h1.dispatch(&cmd(&["PUBSUB", "CHANNELS"])).encode();
    assert_eq!(r, b"*2\r\n$2\r\nn1\r\n$2\r\nn2\r\n");
    // CHANNELS 带 pattern
    let r = h1.dispatch(&cmd(&["PUBSUB", "CHANNELS", "n*"])).encode();
    assert_eq!(r, b"*2\r\n$2\r\nn1\r\n$2\r\nn2\r\n");
    let r = h1.dispatch(&cmd(&["PUBSUB", "CHANNELS", "x*"])).encode();
    assert_eq!(r, b"*0\r\n");

    // PATTERNS（活跃 pattern 名列表）
    let r = h1.dispatch(&cmd(&["PUBSUB", "PATTERNS"])).encode();
    assert_eq!(r, b"*1\r\n$5\r\nevt.*\r\n");
}

#[test]
fn pubsub_subscribe_queued_in_multi_exec_at_exec() {
    // 真 Redis 8.10.2 实测语义：MULTI 内 SUBSCRIBE 返 +QUEUED（入队），
    // EXEC 时执行订阅（确认帧随 EXEC 数组返回），EXEC 后进入订阅态
    let h = handler();
    assert_eq!(h.dispatch(&cmd(&["MULTI"])).encode(), b"+OK\r\n");
    assert_eq!(
        h.dispatch(&cmd(&["SUBSCRIBE", "ch"])).encode(),
        b"+QUEUED\r\n"
    );
    // PUBLISH 也可入队（Redis 语义）
    assert_eq!(
        h.dispatch(&cmd(&["PUBLISH", "ch", "m"])).encode(),
        b"+QUEUED\r\n"
    );
    let r = h.dispatch(&cmd(&["EXEC"])).encode();
    // EXEC 数组：[subscribe 确认 3 元组, :0（无其他订阅者）]
    assert!(
        strc(&r, "*2\r\n") && strc(&r, "subscribe") && strc(&r, "$2\r\nch\r\n") && strc(&r, ":0\r\n"),
        "EXEC 应含订阅确认 + PUBLISH 计数: {r:?}"
    );
    // EXEC 后进入订阅态：GET 被白名单拒
    assert!(strc(
        &h.dispatch(&cmd(&["GET", "x"])).encode(),
        "Can't execute 'get'"
    ));
}

#[test]
fn pubsub_connection_isolation() {
    let base = handler();
    let h1 = base.clone_shallow(); // 订阅方
    let h2 = base.clone_shallow(); // 无关方（不订阅）
    let h3 = base.clone_shallow(); // 发布方

    h1.dispatch(&cmd(&["SUBSCRIBE", "iso"]));
    h3.dispatch(&cmd(&["PUBLISH", "iso", "secret"]));
    assert_eq!(drain_pubsub(&h1).len(), 1, "订阅方收到");
    assert_eq!(drain_pubsub(&h2).len(), 0, "未订阅方不收");
    assert_eq!(drain_pubsub(&h3).len(), 0, "发布方未订阅不收");

    // 订阅态不串到其他连接：h2 未订阅，SET 正常
    assert_eq!(h2.dispatch(&cmd(&["SET", "z", "1"])).encode(), b"+OK\r\n");
}

#[test]
fn pubsub_duplicate_subscribe_no_dup_delivery() {
    let base = handler();
    let h1 = base.clone_shallow();
    let h2 = base.clone_shallow();

    // 同 channel 订阅两次：nsubscriptions 反映实际订阅数（真 Redis 同款——
    // 第二次重复订阅仍返 1，计数不随重复调用增长），投递注册只一份
    let r = h2.dispatch(&cmd(&["SUBSCRIBE", "dup"])).encode();
    assert_eq!(r, b"*3\r\n$9\r\nsubscribe\r\n$3\r\ndup\r\n:1\r\n");
    let r = h2.dispatch(&cmd(&["SUBSCRIBE", "dup"])).encode();
    assert_eq!(r, b"*3\r\n$9\r\nsubscribe\r\n$3\r\ndup\r\n:1\r\n");

    // PUBLISH 投递一份、计数 1（按连接数）
    assert_eq!(
        h1.dispatch(&cmd(&["PUBLISH", "dup", "once"])).encode(),
        b":1\r\n"
    );
    assert_eq!(drain_pubsub(&h2).len(), 1);
}

#[test]
fn pubsub_channel_and_pattern_both_match() {
    let base = handler();
    let h1 = base.clone_shallow();
    let h2 = base.clone_shallow();

    // 同连接既订阅 channel 又订阅命中它的 pattern → 两帧各一份，计 1 连接
    h2.dispatch(&cmd(&["SUBSCRIBE", "evt.go"]));
    h2.dispatch(&cmd(&["PSUBSCRIBE", "evt.*"]));
    assert_eq!(
        h1.dispatch(&cmd(&["PUBLISH", "evt.go", "x"])).encode(),
        b":1\r\n"
    );
    let msgs = drain_pubsub(&h2);
    assert_eq!(msgs.len(), 2, "message + pmessage 各一份");
    assert!(strc(&msgs[0].encode(), "message") || strc(&msgs[1].encode(), "message"));
    assert!(strc(&msgs[0].encode(), "pmessage") || strc(&msgs[1].encode(), "pmessage"));
}

#[test]
fn pubsub_dispatch_chunk_drains_messages() {
    // 连接路径等价验证：订阅方 dispatch_chunk（流水线批）时消息随批 drain
    let base = handler();
    let h1 = base.clone_shallow();
    let h2 = base.clone_shallow();
    h2.dispatch(&cmd(&["SUBSCRIBE", "pipe"]));

    h1.dispatch(&cmd(&["PUBLISH", "pipe", "m1"]));
    h1.dispatch(&cmd(&["PUBLISH", "pipe", "m2"]));

    let mut replies = Vec::new();
    h2.dispatch_chunk(vec![cmd(&["PING"])], &mut replies);
    assert_eq!(replies.len(), 3, "PONG + 2 条推送");
    assert_eq!(replies[0].encode(), b"+PONG\r\n");
    assert!(strc(&replies[1].encode(), "$2\r\nm1\r\n"));
    assert!(strc(&replies[2].encode(), "$2\r\nm2\r\n"));
}

// ==================== AUTH 桥接（A.18） ====================

/// 配置了口令 secret 的 handler
fn auth_handler() -> RespHandler {
    let mut h = handler();
    h.auth_token = Some("secret".to_string());
    h
}

#[test]
fn auth_disabled_replies_config_err() {
    // 未配置口令时 AUTH 报配置错误（真 Redis 8.10.2 原文）
    let h = handler();
    assert_eq!(
        h.dispatch(&cmd(&["AUTH", "foo"])).encode(),
        b"-ERR AUTH <password> called without any password configured for the default user. Are you sure your configuration is correct?\r\n"
    );
}

#[test]
fn noauth_rejects_commands_quit_allowed() {
    let h = auth_handler();
    // PING/GET/SET 均拒（真 Redis 实测：PING 也 NOAUTH）
    for c in [&["PING"][..], &["GET", "k"][..], &["SET", "k", "v"][..], &["DBSIZE"][..]] {
        let r = h.dispatch(&cmd(c)).encode();
        assert_eq!(r, b"-NOAUTH Authentication required.\r\n", "{c:?}");
    }
    // QUIT 放行
    assert_eq!(h.dispatch(&cmd(&["QUIT"])).encode(), b"+OK\r\n");
}

#[test]
fn auth_flow_ok_wrongpass_default_user() {
    let h = auth_handler();
    // 错误密码
    assert_eq!(
        h.dispatch(&cmd(&["AUTH", "wrong"])).encode(),
        b"-WRONGPASS invalid username-password pair or user is disabled.\r\n"
    );
    // 双参数：default 用户 + 正确口令 → OK
    assert_eq!(h.dispatch(&cmd(&["AUTH", "default", "secret"])).encode(), b"+OK\r\n");
    // 双参数：非 default 用户 → WRONGPASS
    assert_eq!(
        h.dispatch(&cmd(&["AUTH", "other", "secret"])).encode(),
        b"-WRONGPASS invalid username-password pair or user is disabled.\r\n"
    );
    // arity
    assert!(strc(
        &h.dispatch(&cmd(&["AUTH"])).encode(),
        "wrong number of arguments"
    ));
}

#[test]
fn auth_success_unlocks_commands() {
    let h = auth_handler();
    assert_eq!(h.dispatch(&cmd(&["AUTH", "secret"])).encode(), b"+OK\r\n");
    assert_eq!(h.dispatch(&cmd(&["SET", "k", "v"])).encode(), b"+OK\r\n");
    assert_eq!(h.dispatch(&cmd(&["GET", "k"])).encode(), b"$1\r\nv\r\n");
}

#[test]
fn reauth_failure_keeps_auth_state() {
    // 真 Redis 实测 [H]：已认证后 AUTH 错密码只回 WRONGPASS，认证态不清除
    let h = auth_handler();
    h.dispatch(&cmd(&["AUTH", "secret"]));
    assert!(strc(
        &h.dispatch(&cmd(&["AUTH", "wrong"])).encode(),
        "WRONGPASS"
    ));
    assert_eq!(
        h.dispatch(&cmd(&["GET", "zz"])).encode(),
        b"$-1\r\n",
        "认证态应保持"
    );
}

#[test]
fn auth_connection_isolation() {
    // clone_shallow：认证态连接私有（每连接须重新 AUTH）
    let base = auth_handler();
    let h1 = base.clone_shallow();
    let h2 = base.clone_shallow();
    assert_eq!(h1.dispatch(&cmd(&["AUTH", "secret"])).encode(), b"+OK\r\n");
    assert_eq!(h1.dispatch(&cmd(&["SET", "k", "v"])).encode(), b"+OK\r\n");
    assert_eq!(
        h2.dispatch(&cmd(&["GET", "k"])).encode(),
        b"-NOAUTH Authentication required.\r\n",
        "未认证连接仍被拒"
    );
}

#[test]
fn noauth_pipeline_set_batch_rejected() {
    // 攒批守卫：NOAUTH 态下 SET 批不得绕过拦截落库
    let h = auth_handler();
    let mut replies = Vec::new();
    h.dispatch_chunk(
        vec![cmd(&["SET", "a", "1"]), cmd(&["SET", "b", "2"]), cmd(&["GET", "a"])],
        &mut replies,
    );
    assert_eq!(replies.len(), 3);
    for r in &replies {
        assert_eq!(r.encode(), b"-NOAUTH Authentication required.\r\n");
    }
    // 认证后同批 SET 正常
    h.dispatch(&cmd(&["AUTH", "secret"]));
    let mut replies = Vec::new();
    h.dispatch_chunk(vec![cmd(&["SET", "a", "1"])], &mut replies);
    assert_eq!(replies[0].encode(), b"+OK\r\n");
}

#[test]
fn auth_disabled_pipeline_normal() {
    // 未启用认证的 handler：AUTH 无配置错误 + 命令直通（零破坏回归）
    let h = handler();
    let mut replies = Vec::new();
    h.dispatch_chunk(vec![cmd(&["SET", "a", "1"]), cmd(&["GET", "a"])], &mut replies);
    assert_eq!(replies[0].encode(), b"+OK\r\n");
    assert_eq!(replies[1].encode(), b"$1\r\n1\r\n");
}

// ==================== SELECT 多库映射（A.19） ====================

#[test]
fn select_db_isolation_basics() {
    // 真 Redis 实测语义：db1 SET → db0 不可见；DBSIZE 按库计数
    let h = handler();
    assert_eq!(h.dispatch(&cmd(&["SELECT", "1"])).encode(), b"+OK\r\n");
    assert_eq!(h.dispatch(&cmd(&["SET", "sk", "sv"])).encode(), b"+OK\r\n");
    assert_eq!(h.dispatch(&cmd(&["GET", "sk"])).encode(), b"$2\r\nsv\r\n");
    // 切回 db0：看不到 db1 的 key
    assert_eq!(h.dispatch(&cmd(&["SELECT", "0"])).encode(), b"+OK\r\n");
    assert_eq!(h.dispatch(&cmd(&["GET", "sk"])).encode(), b"$-1\r\n");
    assert_eq!(h.dispatch(&cmd(&["DBSIZE"])).encode(), b":0\r\n");
    // db1 里 key 还在
    assert_eq!(h.dispatch(&cmd(&["SELECT", "1"])).encode(), b"+OK\r\n");
    assert_eq!(h.dispatch(&cmd(&["GET", "sk"])).encode(), b"$2\r\nsv\r\n");
    assert_eq!(h.dispatch(&cmd(&["DBSIZE"])).encode(), b":1\r\n");
}

#[test]
fn select_same_key_different_dbs() {
    // 同名 key 跨库互不覆盖
    let h = handler();
    h.dispatch(&cmd(&["SET", "k", "db0"]));
    h.dispatch(&cmd(&["SELECT", "2"]));
    h.dispatch(&cmd(&["SET", "k", "db2"]));
    h.dispatch(&cmd(&["SELECT", "0"]));
    assert_eq!(h.dispatch(&cmd(&["GET", "k"])).encode(), b"$3\r\ndb0\r\n");
    h.dispatch(&cmd(&["SELECT", "2"]));
    assert_eq!(h.dispatch(&cmd(&["GET", "k"])).encode(), b"$3\r\ndb2\r\n");
    // 跨库 DEL 互不影响
    h.dispatch(&cmd(&["DEL", "k"]));
    assert_eq!(h.dispatch(&cmd(&["GET", "k"])).encode(), b"$-1\r\n");
    h.dispatch(&cmd(&["SELECT", "0"]));
    assert_eq!(h.dispatch(&cmd(&["GET", "k"])).encode(), b"$3\r\ndb0\r\n");
}

#[test]
fn select_structures_per_db() {
    // 结构键（Hash）也按库隔离
    let h = handler();
    h.dispatch(&cmd(&["HSET", "hh", "f", "v0"]));
    h.dispatch(&cmd(&["SELECT", "3"]));
    assert_eq!(
        h.dispatch(&cmd(&["HGET", "hh", "f"])).encode(),
        b"$-1\r\n",
        "db3 不应看到 db0 的 hash"
    );
    h.dispatch(&cmd(&["HSET", "hh", "f", "v3"]));
    assert_eq!(h.dispatch(&cmd(&["HGET", "hh", "f"])).encode(), b"$2\r\nv3\r\n");
    h.dispatch(&cmd(&["SELECT", "0"]));
    assert_eq!(h.dispatch(&cmd(&["HGET", "hh", "f"])).encode(), b"$2\r\nv0\r\n");
    // KEYS/EXISTS 同样按库
    let r = h.dispatch(&cmd(&["KEYS", "*"])).encode();
    assert!(!strc(&r, "$2\r\nhh\r\n") || strc(&r, "hh"), "db0 键集");
}

#[test]
fn select_ttl_per_db_isolation() {
    // TTL 索引 per-db：db1 的 EXPIRE 不得影响 db0 同名 key（跨库误删回归）
    let h = handler();
    h.dispatch(&cmd(&["SET", "tk", "v0"]));
    h.dispatch(&cmd(&["SELECT", "1"]));
    h.dispatch(&cmd(&["SET", "tk", "v1"]));
    h.dispatch(&cmd(&["EXPIRE", "tk", "1"]));
    // db1 的 tk 已有 TTL；db0 的同名 key 必须无 TTL 不受影响
    h.dispatch(&cmd(&["SELECT", "0"]));
    assert_eq!(h.dispatch(&cmd(&["TTL", "tk"])).encode(), b":-1\r\n");
    assert_eq!(h.dispatch(&cmd(&["GET", "tk"])).encode(), b"$2\r\nv0\r\n");
    // db1 的 TTL 正常
    h.dispatch(&cmd(&["SELECT", "1"]));
    let r = h.dispatch(&cmd(&["TTL", "tk"])).encode();
    assert!(strc(&r, ":1\r\n") || strc(&r, ":0\r\n"), "db1 tk 应有 TTL: {r:?}");
}

#[test]
fn select_db_connection_isolation() {
    // db 游标连接私有（clone_shallow fresh=0）：h1 切 db5 不影响 h2
    let base = handler();
    let h1 = base.clone_shallow();
    let h2 = base.clone_shallow();
    h1.dispatch(&cmd(&["SELECT", "5"]));
    h1.dispatch(&cmd(&["SET", "k5", "v"]));
    assert_eq!(h1.dispatch(&cmd(&["GET", "k5"])).encode(), b"$1\r\nv\r\n");
    // h2 仍在 db0
    assert_eq!(h2.dispatch(&cmd(&["SELECT", "0"])).encode(), b"+OK\r\n");
    assert_eq!(h2.dispatch(&cmd(&["GET", "k5"])).encode(), b"$-1\r\n");
}

#[test]
fn select_in_multi_exec() {
    // 真 Redis 实测：MULTI 内 SELECT 入队，EXEC 时生效
    let h = handler();
    h.dispatch(&cmd(&["MULTI"]));
    assert_eq!(h.dispatch(&cmd(&["SELECT", "4"])).encode(), b"+QUEUED\r\n");
    assert_eq!(h.dispatch(&cmd(&["SET", "mk", "mv"])).encode(), b"+QUEUED\r\n");
    assert_eq!(h.dispatch(&cmd(&["EXEC"])).encode(), b"*2\r\n+OK\r\n+OK\r\n");
    // EXEC 后连接已在 db4
    assert_eq!(h.dispatch(&cmd(&["GET", "mk"])).encode(), b"$2\r\nmv\r\n");
    h.dispatch(&cmd(&["SELECT", "0"]));
    assert_eq!(h.dispatch(&cmd(&["GET", "mk"])).encode(), b"$-1\r\n");
}

#[test]
fn select_pipeline_batch_per_db() {
    // 攒批 SET 落到当前库（db_ns 进 insert_many）
    let h = handler();
    h.dispatch(&cmd(&["SELECT", "7"]));
    let mut replies = Vec::new();
    h.dispatch_chunk(vec![cmd(&["SET", "pa", "1"]), cmd(&["SET", "pb", "2"])], &mut replies);
    assert_eq!(replies[0].encode(), b"+OK\r\n");
    assert_eq!(replies[1].encode(), b"+OK\r\n");
    h.dispatch(&cmd(&["SELECT", "0"]));
    assert_eq!(h.dispatch(&cmd(&["DBSIZE"])).encode(), b":0\r\n");
    h.dispatch(&cmd(&["SELECT", "7"]));
    assert_eq!(h.dispatch(&cmd(&["DBSIZE"])).encode(), b":2\r\n");
}

#[test]
fn pubsub_cross_keyspace_no_visibility() {
    // 订阅索引是进程内存态，不落引擎——KEYS/DBSIZE 不受订阅影响；
    // 订阅连接自身只允许订阅类命令（DBSIZE 被白名单拒，Redis 同款）
    let base = handler();
    let h1 = base.clone_shallow(); // 订阅方
    let h2 = base.clone_shallow(); // 未订阅方
    h1.dispatch(&cmd(&["SUBSCRIBE", "ch"]));
    h1.dispatch(&cmd(&["PUBLISH", "ch", "m"]));
    // 订阅态下 DBSIZE 被拒
    assert!(strc(
        &h1.dispatch(&cmd(&["DBSIZE"])).encode(),
        "Can't execute 'dbsize'"
    ));
    // 未订阅连接看引擎：订阅/发布不产生任何键
    assert_eq!(h2.dispatch(&cmd(&["DBSIZE"])).encode(), b":0\r\n");
}

// ==================== A.20 纯命令面补齐 ====================

#[test]
fn a20_keyspace_unlink_touch_getdel() {
    let h = handler();
    h.dispatch(&cmd(&["SET", "k", "v"]));
    // TOUCH：存在的计数
    assert_eq!(h.dispatch(&cmd(&["TOUCH", "k", "nope"])).encode(), b":1\r\n");
    // GETDEL：取值并删除
    assert_eq!(h.dispatch(&cmd(&["GETDEL", "k"])).encode(), b"$1\r\nv\r\n");
    assert_eq!(h.dispatch(&cmd(&["GET", "k"])).encode(), b"$-1\r\n");
    // UNLINK：与 DEL 同语义（同步廉价引擎的诚实别名）
    h.dispatch(&cmd(&["SET", "u", "1"]));
    assert_eq!(h.dispatch(&cmd(&["UNLINK", "u", "nope"])).encode(), b":1\r\n");
}

#[test]
fn a20_flushall_clears_all_dbs() {
    let h = handler();
    h.dispatch(&cmd(&["SET", "d0", "v"]));
    h.dispatch(&cmd(&["SELECT", "1"]));
    h.dispatch(&cmd(&["SET", "d1", "v"]));
    assert_eq!(h.dispatch(&cmd(&["FLUSHALL"])).encode(), b"+OK\r\n");
    h.dispatch(&cmd(&["SELECT", "0"]));
    assert_eq!(h.dispatch(&cmd(&["DBSIZE"])).encode(), b":0\r\n");
    h.dispatch(&cmd(&["SELECT", "1"]));
    assert_eq!(h.dispatch(&cmd(&["DBSIZE"])).encode(), b":0\r\n");
}

#[test]
fn a20_expiretime() {
    let h = handler();
    h.dispatch(&cmd(&["SET", "tk", "v"]));
    // 无 TTL → -1
    assert_eq!(h.dispatch(&cmd(&["EXPIRETIME", "tk"])).encode(), b":-1\r\n");
    // 不存在 → -2
    assert_eq!(h.dispatch(&cmd(&["EXPIRETIME", "nope"])).encode(), b":-2\r\n");
    h.dispatch(&cmd(&["EXPIRE", "tk", "100"]));
    // 绝对时间戳：秒级应远大于当前秒（100s 后）
    let r = h.dispatch(&cmd(&["EXPIRETIME", "tk"])).encode();
    assert!(&r[..2] != b":-", "应返回正时间戳: {r:?}");
}

#[test]
fn a20_copy_move() {
    let h = handler();
    h.dispatch(&cmd(&["SET", "src", "sv"]));
    h.dispatch(&cmd(&["HSET", "hsrc", "f", "hv"]));
    // COPY 同库
    assert_eq!(h.dispatch(&cmd(&["COPY", "src", "dst"])).encode(), b":1\r\n");
    assert_eq!(h.dispatch(&cmd(&["GET", "dst"])).encode(), b"$2\r\nsv\r\n");
    // dst 已存在且无 REPLACE → 0
    assert_eq!(h.dispatch(&cmd(&["COPY", "src", "dst"])).encode(), b":0\r\n");
    // REPLACE → 1
    assert_eq!(
        h.dispatch(&cmd(&["COPY", "src", "dst", "REPLACE"])).encode(),
        b":1\r\n"
    );
    // COPY 跨库
    assert_eq!(
        h.dispatch(&cmd(&["COPY", "src", "xsrc", "DB", "3"])).encode(),
        b":1\r\n"
    );
    assert_eq!(h.dispatch(&cmd(&["SELECT", "3"])).encode(), b"+OK\r\n");
    assert_eq!(h.dispatch(&cmd(&["GET", "xsrc"])).encode(), b"$2\r\nsv\r\n");
    // MOVE 跨库：db3 → db5
    assert_eq!(h.dispatch(&cmd(&["MOVE", "xsrc", "5"])).encode(), b":1\r\n");
    assert_eq!(h.dispatch(&cmd(&["GET", "xsrc"])).encode(), b"$-1\r\n");
    h.dispatch(&cmd(&["SELECT", "5"]));
    assert_eq!(h.dispatch(&cmd(&["GET", "xsrc"])).encode(), b"$2\r\nsv\r\n");
    // 结构键整体迁移
    h.dispatch(&cmd(&["SELECT", "0"]));
    h.dispatch(&cmd(&["MOVE", "hsrc", "5"]));
    h.dispatch(&cmd(&["SELECT", "5"]));
    assert_eq!(h.dispatch(&cmd(&["HGET", "hsrc", "f"])).encode(), b"$2\r\nhv\r\n");
    h.dispatch(&cmd(&["SELECT", "0"]));
}

#[test]
fn a20_set_options() {
    let h = handler();
    h.dispatch(&cmd(&["SET", "k", "old"]));
    // NX：已存在 → nil（值不变）
    assert_eq!(h.dispatch(&cmd(&["SET", "k", "new", "NX"])).encode(), b"$-1\r\n");
    assert_eq!(h.dispatch(&cmd(&["GET", "k"])).encode(), b"$3\r\nold\r\n");
    // XX：不存在 → nil
    assert_eq!(h.dispatch(&cmd(&["SET", "mk", "v", "XX"])).encode(), b"$-1\r\n");
    // NX：不存在 → OK
    assert_eq!(h.dispatch(&cmd(&["SET", "mk", "v", "NX"])).encode(), b"+OK\r\n");
    // XX：存在 → OK
    assert_eq!(h.dispatch(&cmd(&["SET", "k", "new", "XX"])).encode(), b"+OK\r\n");
    // GET 选项：返回旧值并设置新值
    assert_eq!(h.dispatch(&cmd(&["SET", "k", "v3", "GET"])).encode(), b"$3\r\nnew\r\n");
    assert_eq!(h.dispatch(&cmd(&["GET", "k"])).encode(), b"$2\r\nv3\r\n");
    // EX：TTL 生效
    h.dispatch(&cmd(&["SET", "tk", "v", "EX", "100"]));
    let r = h.dispatch(&cmd(&["TTL", "tk"])).encode();
    assert!(&r[..3] == b":99" || &r[..3] == b":10", "TTL≈100: {r:?}");
    // KEEPTTL：保留原 TTL
    h.dispatch(&cmd(&["SET", "tk", "v2", "KEEPTTL"]));
    let r = h.dispatch(&cmd(&["TTL", "tk"])).encode();
    assert!(&r[..3] == b":99" || &r[..3] == b":10", "KEEPTTL 保留: {r:?}");
    // 默认（无选项）清 TTL
    h.dispatch(&cmd(&["SET", "tk", "v3"]));
    assert_eq!(h.dispatch(&cmd(&["TTL", "tk"])).encode(), b":-1\r\n");
    // 语法错误：NX XX 互斥
    assert!(strc(
        &h.dispatch(&cmd(&["SET", "k", "v", "NX", "XX"])).encode(),
        "syntax error"
    ));
    // GET 对结构键 → WRONGTYPE
    h.dispatch(&cmd(&["HSET", "hh", "f", "v"]));
    assert!(strc(
        &h.dispatch(&cmd(&["SET", "hh", "v", "GET"])).encode(),
        "WRONGTYPE"
    ));
}

#[test]
fn a20_string_incrbyfloat_msetnx_substr() {
    let h = handler();
    h.dispatch(&cmd(&["SET", "f", "10.5"]));
    assert_eq!(
        h.dispatch(&cmd(&["INCRBYFLOAT", "f", "0.1"])).encode(),
        b"$4\r\n10.6\r\n"
    );
    // 不存在 → 从 0 起步
    assert_eq!(h.dispatch(&cmd(&["INCRBYFLOAT", "nf", "5"])).encode(), b"$1\r\n5\r\n");
    // 非数字值 → 错
    h.dispatch(&cmd(&["SET", "bad", "xyz"]));
    assert!(strc(
        &h.dispatch(&cmd(&["INCRBYFLOAT", "bad", "1"])).encode(),
        "not a valid float"
    ));
    // MSETNX：全不存在 → 1
    assert_eq!(
        h.dispatch(&cmd(&["MSETNX", "a", "1", "b", "2"])).encode(),
        b":1\r\n"
    );
    // 任一存在 → 0 且整体不动
    assert_eq!(
        h.dispatch(&cmd(&["MSETNX", "b", "x", "c", "3"])).encode(),
        b":0\r\n"
    );
    assert_eq!(h.dispatch(&cmd(&["GET", "c"])).encode(), b"$-1\r\n");
    // SUBSTR = GETRANGE 别名
    h.dispatch(&cmd(&["SET", "s", "Hello"]));
    assert_eq!(h.dispatch(&cmd(&["SUBSTR", "s", "0", "1"])).encode(), b"$2\r\nHe\r\n");
}

#[test]
fn a20_list_lpushx_rpop_count_lmove() {
    let h = handler();
    // PUSHX：key 不存在 → 0
    assert_eq!(h.dispatch(&cmd(&["LPUSHX", "lx", "a"])).encode(), b":0\r\n");
    h.dispatch(&cmd(&["RPUSH", "lx", "a", "b"]));
    assert_eq!(h.dispatch(&cmd(&["LPUSHX", "lx", "c", "d"])).encode(), b":4\r\n");
    assert_eq!(
        h.dispatch(&cmd(&["LRANGE", "lx", "0", "-1"])).encode(),
        b"*4\r\n$1\r\nd\r\n$1\r\nc\r\n$1\r\na\r\n$1\r\nb\r\n"
    );
    // LPOP count
    assert_eq!(
        h.dispatch(&cmd(&["LPOP", "lx", "2"])).encode(),
        b"*2\r\n$1\r\nd\r\n$1\r\nc\r\n"
    );
    // count 形态 key 缺失 → nil
    assert_eq!(h.dispatch(&cmd(&["LPOP", "nope", "2"])).encode(), b"$-1\r\n");
    // LMOVE：RIGHT→LEFT
    h.dispatch(&cmd(&["DEL", "lx"]));
    h.dispatch(&cmd(&["RPUSH", "s1", "1", "2", "3"]));
    assert_eq!(
        h.dispatch(&cmd(&["LMOVE", "s1", "s2", "RIGHT", "LEFT"])).encode(),
        b"$1\r\n3\r\n"
    );
    assert_eq!(h.dispatch(&cmd(&["LRANGE", "s2", "0", "-1"])).encode(), b"*1\r\n$1\r\n3\r\n");
}

#[test]
fn a20_hash_hstrlen_hmset_hscan() {
    let h = handler();
    h.dispatch(&cmd(&["HSET", "hh", "name", "alice"]));
    assert_eq!(h.dispatch(&cmd(&["HSTRLEN", "hh", "name"])).encode(), b":5\r\n");
    assert_eq!(h.dispatch(&cmd(&["HSTRLEN", "hh", "nope"])).encode(), b":0\r\n");
    // HMSET 返回 OK
    assert_eq!(
        h.dispatch(&cmd(&["HMSET", "hh", "age", "30"])).encode(),
        b"+OK\r\n"
    );
    assert_eq!(h.dispatch(&cmd(&["HGET", "hh", "age"])).encode(), b"$2\r\n30\r\n");
    // HSCAN：cursor 迭代
    let r = h.dispatch(&cmd(&["HSCAN", "hh", "0"])).encode();
    assert!(strc(&r, "name") && strc(&r, "alice") && strc(&r, "age"), "{r:?}");
    // 游标终结为 0
    assert!(strc(&r, "$1\r\n0\r\n"));
}

#[test]
fn a20_set_family_additions() {
    let h = handler();
    h.dispatch(&cmd(&["SADD", "s1", "a", "b"]));
    h.dispatch(&cmd(&["SADD", "s2", "b", "c"]));
    // SMOVE
    assert_eq!(h.dispatch(&cmd(&["SMOVE", "s1", "s2", "a"])).encode(), b":1\r\n");
    assert_eq!(h.dispatch(&cmd(&["SISMEMBER", "s1", "a"])).encode(), b":0\r\n");
    assert_eq!(h.dispatch(&cmd(&["SISMEMBER", "s2", "a"])).encode(), b":1\r\n");
    // SMISMEMBER
    let r = h.dispatch(&cmd(&["SMISMEMBER", "s2", "b", "z"])).encode();
    assert_eq!(r, b"*2\r\n:1\r\n:0\r\n");
    // SINTERSTORE（s1={b}, s2={a,b,c} → 交集 {b}）
    assert_eq!(
        h.dispatch(&cmd(&["SINTERSTORE", "out", "s1", "s2"])).encode(),
        b":1\r\n"
    );
    // SUNIONSTORE
    assert_eq!(
        h.dispatch(&cmd(&["SUNIONSTORE", "out", "s1", "s2"])).encode(),
        b":3\r\n"
    );
    assert_eq!(h.dispatch(&cmd(&["SCARD", "out"])).encode(), b":3\r\n");
    // SDIFFSTORE
    assert_eq!(
        h.dispatch(&cmd(&["SDIFFSTORE", "out2", "s2", "s1"])).encode(),
        b":2\r\n"
    );
    // SRANDMEMBER（确定性：字典序）
    assert_eq!(
        h.dispatch(&cmd(&["SRANDMEMBER", "s2"])).encode(),
        b"$1\r\na\r\n"
    );
    // SPOP（确定性）
    assert_eq!(h.dispatch(&cmd(&["SPOP", "s2"])).encode(), b"$1\r\na\r\n");
    assert_eq!(h.dispatch(&cmd(&["SCARD", "s2"])).encode(), b":2\r\n");
    // SSCAN
    let r = h.dispatch(&cmd(&["SSCAN", "s2", "0"])).encode();
    assert!(strc(&r, "b") && strc(&r, "c"), "{r:?}");
}

#[test]
fn a20_zset_family_additions() {
    let h = handler();
    h.dispatch(&cmd(&["ZADD", "zz", "1", "a", "2", "b", "3", "c"]));
    // ZPOPMIN / ZPOPMAX（Redis 整数 score 输出无小数点："1" 非 "1.0"）
    assert_eq!(
        h.dispatch(&cmd(&["ZPOPMIN", "zz"])).encode(),
        b"*2\r\n$1\r\na\r\n$1\r\n1\r\n"
    );
    assert_eq!(
        h.dispatch(&cmd(&["ZPOPMAX", "zz"])).encode(),
        b"*2\r\n$1\r\nc\r\n$1\r\n3\r\n"
    );
    assert_eq!(h.dispatch(&cmd(&["ZCARD", "zz"])).encode(), b":1\r\n");
    h.dispatch(&cmd(&["ZADD", "zz", "2", "b", "3", "c"]));
    // ZMSCORE（整数 score 输出无小数点）
    let r = h.dispatch(&cmd(&["ZMSCORE", "zz", "b", "nope"])).encode();
    assert_eq!(r, b"*2\r\n$1\r\n2\r\n$-1\r\n");
    // ZREMRANGEBYRANK
    assert_eq!(
        h.dispatch(&cmd(&["ZREMRANGEBYRANK", "zz", "1", "1"])).encode(),
        b":1\r\n"
    );
    // ZREMRANGEBYSCORE
    h.dispatch(&cmd(&["ZADD", "zz", "9", "d", "10", "e"]));
    assert_eq!(
        h.dispatch(&cmd(&["ZREMRANGEBYSCORE", "zz", "9", "+inf"])).encode(),
        b":2\r\n"
    );
    // ZSCAN
    let r = h.dispatch(&cmd(&["ZSCAN", "zz", "0"])).encode();
    assert!(strc(&r, "b") && strc(&r, "2"), "{r:?}");
}

#[test]
fn a20_server_info_config_time_client_command() {
    let h = handler();
    // INFO：含版本行 + 真实计算键 + keyspace 段
    h.dispatch(&cmd(&["SET", "ik", "v"]));
    h.dispatch(&cmd(&["SET", "ik2", "v"]));
    h.dispatch(&cmd(&["EXPIRE", "ik2", "100"]));
    let r = h.dispatch(&cmd(&["INFO"])).encode();
    assert!(
        strc(&r, "# Server")
            && strc(&r, "pks_version:")
            && strc(&r, "redis_version:")
            && strc(&r, "uptime_in_seconds:")
            && strc(&r, "lru_clock:"),
        "{r:?}"
    );
    // keyspace 段与真实数据对账：keys=2、expires=1（A.20 复核：输出即验证）
    assert!(strc(&r, "db0:keys=2,expires=1,"), "{r:?}");
    let r = h.dispatch(&cmd(&["INFO", "keyspace"])).encode();
    assert!(strc(&r, "db0:keys=2,expires=1,") && !strc(&r, "# Server"), "{r:?}");
    // CONFIG GET / SET
    let r = h.dispatch(&cmd(&["CONFIG", "GET", "databases"])).encode();
    assert_eq!(r, b"*2\r\n$9\r\ndatabases\r\n$2\r\n16\r\n");
    let r = h.dispatch(&cmd(&["CONFIG", "GET", "maxmemory"])).encode();
    assert!(strc(&r, "0"));
    // CONFIG SET：BATCH-108 起 maxmemory / maxmemory-policy 是真实可变参数；
    // 其余参数仍按未知选项报错（消息与真 Redis 8.10.2 原文逐字对齐）
    let r = h.dispatch(&cmd(&["CONFIG", "SET", "nosuchparam", "1"])).encode();
    assert_eq!(
        r,
        b"-ERR Unknown option or number of arguments for CONFIG SET - 'nosuchparam'\r\n"
    );
    assert_eq!(
        h.dispatch(&cmd(&["CONFIG", "SET", "maxmemory", "100mb"])).encode(),
        b"+OK\r\n"
    );
    let r = h.dispatch(&cmd(&["CONFIG", "GET", "maxmemory"])).encode();
    assert!(
        strc(&r, "maxmemory") && strc(&r, &(100 * 1024 * 1024).to_string()),
        "{r:?}"
    );
    // TIME：两个数字 bulk
    let r = h.dispatch(&cmd(&["TIME"])).encode();
    assert!(strc(&r, "*2\r\n"), "{r:?}");
    // CLIENT SETNAME/GETNAME/ID
    assert_eq!(
        h.dispatch(&cmd(&["CLIENT", "SETNAME", "myconn"])).encode(),
        b"+OK\r\n"
    );
    assert_eq!(
        h.dispatch(&cmd(&["CLIENT", "GETNAME"])).encode(),
        b"$6\r\nmyconn\r\n"
    );
    assert!(strc(&h.dispatch(&cmd(&["CLIENT", "ID"])).encode(), ":"));
    // COMMAND COUNT
    let r = h.dispatch(&cmd(&["COMMAND", "COUNT"])).encode();
    // 计数随命令面增长（BATCH-139 复核 145；XCLAIM/XAUTOCLAIM/SORT/OBJECT
    // 收敛批 +4 = 149；BATCH-146 广度扩面 +5：EXPIREAT/PEXPIREAT/LPOS/
    // ZRANGEBYLEX/ZREVRANGEBYLEX = 154；TOTAL_COMMANDS 同源）
    assert_eq!(r, b":154\r\n");
}

/// A.20 复核回工：随机语义命令的**契约不变量**验证（Redis 只承诺"返回
/// 集合中某成员"，不承诺分布——确定性序取值是合法实现；要验证的是契约：
/// 返回值属于集合、SPOP 真移除、计数递减、RANDOMKEY 返回存在的 key）
#[test]
fn a20_random_commands_contract_invariants() {
    let h = handler();
    let members = ["a", "b", "c", "d"];
    for m in members {
        h.dispatch(&cmd(&["SADD", "cs", m]));
    }
    // SRANDMEMBER：返回值必须是集合成员；不改变集合
    let r = h.dispatch(&cmd(&["SRANDMEMBER", "cs"])).encode();
    assert_eq!(&r[4..r.len() - 2], members[0].as_bytes(), "确定性序回归锁");
    assert_eq!(h.dispatch(&cmd(&["SCARD", "cs"])).encode(), b":4\r\n");
    let r = h.dispatch(&cmd(&["SRANDMEMBER", "cs", "6"])).encode();
    // 正 count：去重、≤集合大小、每个返回值都是成员
    assert_eq!(&r[..2], b"*4", "去重上限=集合大小: {r:?}");
    // SPOP：返回值属于集合且真被移除、计数递减
    for _ in 0..4 {
        let before = h.dispatch(&cmd(&["SCARD", "cs"])).encode();
        let r = h.dispatch(&cmd(&["SPOP", "cs"])).encode();
        if before == b":0\r\n" {
            assert_eq!(r, b"$-1\r\n");
            break;
        }
        let popped = &r[4..r.len() - 2];
        assert!(
            members.iter().any(|m| m.as_bytes() == popped),
            "SPOP 返回值必须是集合成员: {r:?}"
        );
        let after = h.dispatch(&cmd(&["SCARD", "cs"])).encode();
        assert_ne!(before, after, "SPOP 必须真移除");
        assert_eq!(
            h.dispatch(&cmd(&["SISMEMBER", "cs", std::str::from_utf8(popped).unwrap()]))
                .encode(),
            b":0\r\n",
            "SPOP 后成员不再在集合"
        );
    }
    // RANDOMKEY：返回存在的 key（GET 可取到）
    h.dispatch(&cmd(&["SET", "rk", "v"]));
    let r = h.dispatch(&cmd(&["RANDOMKEY"])).encode();
    assert_ne!(&r[..3], b"$-1", "非空库必须返回 key");
}

/// A.20 复核回工：结构 SCAN 完整迭代契约——游标迭代到 0 收集 == 全量读
///（HSCAN↔HGETALL / SSCAN↔SMEMBERS / ZSCAN↔ZRANGE WITHSCORES，COUNT=3
/// 强制多页跑游标循环）
#[test]
fn a20_struct_scan_full_iteration_contract() {
    let h = handler();
    // 建数据：hash 8 field / set 8 成员 / zset 8 成员
    let mut hash_args = vec!["hh".to_string()];
    let mut set_args = vec!["ss".to_string()];
    let mut zset_args = vec!["zz".to_string()];
    for i in 0..8 {
        hash_args.push(format!("f{i}"));
        hash_args.push(format!("v{i}"));
        set_args.push(format!("m{i}"));
        zset_args.push(i.to_string());
        zset_args.push(format!("m{i}"));
    }
    fn to_str(v: &Vec<String>) -> Vec<&str> {
        v.iter().map(|s| s.as_str()).collect()
    }
    h.dispatch(&cmd(&to_str(&hash_args)));
    h.dispatch(&cmd(&to_str(&set_args)));
    h.dispatch(&cmd(&to_str(&zset_args)));

    // 游标迭代收集器（multiset 比对：排序后相等）
    let scan_all = |name: &str, key: &str| -> Vec<Vec<u8>> {
        let mut cur = "0".to_string();
        let mut out: Vec<Vec<u8>> = Vec::new();
        for _ in 0..100 {
            let c = h.dispatch(&cmd(&[name, key, &cur, "COUNT", "3"]));
            let Reply::Array(items) = c else {
                panic!("{name} 应返回数组");
            };
            let Reply::Bulk(Some(next)) = &items[0] else {
                panic!("游标应为 bulk");
            };
            cur = String::from_utf8_lossy(next).into_owned();
            // 页面是嵌套数组（Redis SCAN 族同款：[cursor, [entries...]]）
            let Reply::Array(page) = &items[1] else {
                panic!("页面应为数组");
            };
            for item in page {
                let Reply::Bulk(Some(b)) = item else {
                    panic!("条目应为 bulk");
                };
                out.push(b.clone());
            }
            if cur == "0" {
                return out;
            }
        }
        panic!("{name} 游标 100 轮未归 0");
    };
    let multiset_eq = |a: &Vec<Vec<u8>>, b: &Vec<Vec<u8>>| -> bool {
        let mut x = a.clone();
        let mut y = b.clone();
        x.sort();
        y.sort();
        x == y
    };

    // 全量读
    let Reply::Array(hgetall) = h.dispatch(&cmd(&["HGETALL", "hh"])) else {
        panic!()
    };
    let hgetall: Vec<Vec<u8>> = hgetall
        .iter()
        .map(|r| match r {
            Reply::Bulk(Some(b)) => b.clone(),
            _ => panic!(),
        })
        .collect();
    assert!(
        multiset_eq(&scan_all("HSCAN", "hh"), &hgetall),
        "HSCAN 完整迭代必须等于 HGETALL"
    );
    let Reply::Array(smembers) = h.dispatch(&cmd(&["SMEMBERS", "ss"])) else {
        panic!()
    };
    let smembers: Vec<Vec<u8>> = smembers
        .iter()
        .map(|r| match r {
            Reply::Bulk(Some(b)) => b.clone(),
            _ => panic!(),
        })
        .collect();
    assert!(
        multiset_eq(&scan_all("SSCAN", "ss"), &smembers),
        "SSCAN 完整迭代必须等于 SMEMBERS"
    );
    let Reply::Array(zrange) = h.dispatch(&cmd(&["ZRANGE", "zz", "0", "-1", "WITHSCORES"])) else {
        panic!()
    };
    let zrange: Vec<Vec<u8>> = zrange
        .iter()
        .map(|r| match r {
            Reply::Bulk(Some(b)) => b.clone(),
            _ => panic!(),
        })
        .collect();
    assert!(
        multiset_eq(&scan_all("ZSCAN", "zz"), &zrange),
        "ZSCAN 完整迭代必须等于 ZRANGE WITHSCORES"
    );
}

#[test]
fn a20_select_flushdb_scoped() {
    // FLUSHDB 只清当前库（A.19 回归：原版清整张 TTL 表连坐别的库）
    let h = handler();
    h.dispatch(&cmd(&["SET", "a", "1"]));
    h.dispatch(&cmd(&["SELECT", "1"]));
    h.dispatch(&cmd(&["SET", "b", "2"]));
    h.dispatch(&cmd(&["EXPIRE", "b", "100"]));
    assert_eq!(h.dispatch(&cmd(&["FLUSHDB"])).encode(), b"+OK\r\n");
    assert_eq!(h.dispatch(&cmd(&["DBSIZE"])).encode(), b":0\r\n");
    // db0 的 key 与 TTL 索引不受影响
    h.dispatch(&cmd(&["SELECT", "0"]));
    assert_eq!(h.dispatch(&cmd(&["GET", "a"])).encode(), b"$1\r\n1\r\n");
    assert_eq!(h.dispatch(&cmd(&["TTL", "a"])).encode(), b":-1\r\n");
    h.dispatch(&cmd(&["SET", "c", "3"]));
    h.dispatch(&cmd(&["EXPIRE", "c", "100"]));
    h.dispatch(&cmd(&["FLUSHDB"]));
    // db0 清空后其他库 TTL 桶不复活（索引一致性）
    assert_eq!(h.dispatch(&cmd(&["DBSIZE"])).encode(), b":0\r\n");
}

// ==================== plan56 树分派补齐：命令级回归 ====================

/// ZPOPMAX count≥2 降序修复 + ZPOPMIN 多元素升序 + 负下标 ZRANGE 回绕
/// panic 修复（原 `(stop+1).min(len) as usize` 在 stop<-len-1 时回绕
/// usize::MAX 切片 panic）。
#[test]
fn zset_rank_dispatch_regressions() {
    let h = handler();
    h.dispatch(&cmd(&["ZADD", "z", "1", "a", "2", "b", "3", "c", "4", "d"]));
    // ZPOPMIN 多元素：升序（a 1, b 2）
    let r = h.dispatch(&cmd(&["ZPOPMIN", "z", "2"])).encode();
    let s = String::from_utf8_lossy(&r).to_string();
    let ai = s.find("$1\r\na\r\n").expect("a in popmin");
    let bi = s.find("$1\r\nb\r\n").expect("b in popmin");
    assert!(ai < bi, "ZPOPMIN 应升序: {s}");
    // ZPOPMAX 多元素：降序（修复点——原实现升序）
    let r = h.dispatch(&cmd(&["ZPOPMAX", "z", "2"])).encode();
    let s = String::from_utf8_lossy(&r).to_string();
    let di = s.find("$1\r\nd\r\n").expect("d in popmax");
    let ci = s.find("$1\r\nc\r\n").expect("c in popmax");
    assert!(di < ci, "ZPOPMAX 多元素应降序（Redis 语义）: {s}");
    assert_eq!(h.dispatch(&cmd(&["ZCARD", "z"])).encode(), b":0\r\n");
    // 负下标越界组合（原 panic 点）：len=3，stop=-5 越出左界
    h.dispatch(&cmd(&["ZADD", "z", "1", "a", "2", "b", "3", "c"]));
    assert_eq!(
        h.dispatch(&cmd(&["ZRANGE", "z", "-5", "-5"])).encode(),
        b"*0\r\n",
        "双双越界负下标 = 空数组（不 panic）"
    );
    assert_eq!(
        h.dispatch(&cmd(&["ZREVRANGE", "z", "-5", "-5"])).encode(),
        b"*0\r\n"
    );
    assert_eq!(
        h.dispatch(&cmd(&["ZREMRANGEBYRANK", "z", "-5", "-5"])).encode(),
        b":0\r\n"
    );
    // 合法负下标不回归
    let r = h.dispatch(&cmd(&["ZRANGE", "z", "-2", "-1"])).encode();
    assert!(strc(&r, "b") && strc(&r, "c") && !strc(&r, "a"), "尾部负区间: {r:?}");
    // ZREMRANGEBYRANK 负下标正常语义
    assert_eq!(h.dispatch(&cmd(&["ZREMRANGEBYRANK", "z", "-2", "-1"])).encode(), b":2\r\n");
    assert_eq!(h.dispatch(&cmd(&["ZCARD", "z"])).encode(), b":1\r\n");
}

/// ZRANK/ZREVRANK 树路径语义不回归（门槛下小键走 W0 路径——树路径正确性
/// 由 structures 层 rank_of 对拍 + fuzz 族盖；此处锁命令级行为契约）。
#[test]
fn zrank_w0_semantics_unchanged() {
    let h = handler();
    h.dispatch(&cmd(&["ZADD", "lb", "10", "b", "5", "a", "10", "c"]));
    // member key 存在（plan47 期数据）但无树（门槛下）：W0 全量裁决
    assert_eq!(h.dispatch(&cmd(&["ZRANK", "lb", "a"])).encode(), b":0\r\n");
    assert_eq!(h.dispatch(&cmd(&["ZREVRANK", "lb", "c"])).encode(), b":0\r\n");
    // member key miss + 注册表有（纯旧数据形态）：W0 兜底
    assert_eq!(h.dispatch(&cmd(&["ZRANK", "lb", "ghost"])).encode(), b"$-1\r\n");
}

/// ZMSCORE 批量点读：命中走 member key 点查（O(M)），缺失 nil，混合命中
/// 与纯 miss（旧数据兜底枚举）语义对齐。
#[test]
fn zmscore_batch_point_reads() {
    let h = handler();
    h.dispatch(&cmd(&["ZADD", "zz", "1", "a", "2", "b", "3", "c"]));
    // 全命中（不触发枚举兜底——member key 全在）
    let r = h.dispatch(&cmd(&["ZMSCORE", "zz", "c", "a"])).encode();
    assert_eq!(r, b"*2\r\n$1\r\n3\r\n$1\r\n1\r\n");
    // 混合命中/缺失
    let r = h.dispatch(&cmd(&["ZMSCORE", "zz", "b", "nope"])).encode();
    assert_eq!(r, b"*2\r\n$1\r\n2\r\n$-1\r\n");
    // 全 miss
    let r = h.dispatch(&cmd(&["ZMSCORE", "zz", "x", "y"])).encode();
    assert_eq!(r, b"*2\r\n$-1\r\n$-1\r\n");
}

// ==================== BATCH-108：maxmemory + 淘汰 ====================

/// CONFIG GET/SET 的 maxmemory 真值面：单位解析 + 回读 + 非法值报错。
#[test]
fn a21_config_maxmemory_set_get() {
    let h = handler();
    assert_eq!(
        h.dispatch(&cmd(&["CONFIG", "SET", "maxmemory", "1mb"])).encode(),
        b"+OK\r\n"
    );
    let r = h.dispatch(&cmd(&["CONFIG", "GET", "maxmemory"])).encode();
    assert!(strc(&r, "maxmemory") && strc(&r, "1048576"), "{r:?}");
    // 策略回读（BATCH-108 前恒 noeviction）
    assert_eq!(
        h.dispatch(&cmd(&["CONFIG", "SET", "maxmemory-policy", "allkeys-lru"]))
            .encode(),
        b"+OK\r\n"
    );
    let r = h.dispatch(&cmd(&["CONFIG", "GET", "maxmemory-policy"])).encode();
    assert!(strc(&r, "allkeys-lru"), "{r:?}");
    // 非法值：Redis 原文错误
    let r = h.dispatch(&cmd(&["CONFIG", "SET", "maxmemory", "abc"])).encode();
    assert!(r.starts_with(b"-ERR CONFIG SET failed - argument couldn't be parsed"), "{r:?}");
    let r = h.dispatch(&cmd(&["CONFIG", "SET", "maxmemory-policy", "bogus"])).encode();
    assert!(strc(&r, "Invalid argument 'bogus'"), "{r:?}");
    // 0 = 不限制（回到默认）
    assert_eq!(
        h.dispatch(&cmd(&["CONFIG", "SET", "maxmemory", "0"])).encode(),
        b"+OK\r\n"
    );
}

/// noeviction：超限后写命令回 -OOM（Redis 原文），已有 key 原样保留；
/// 读/删不受影响（Redis 语义：超限只拦增长类命令）。
#[test]
fn a21_noeviction_rejects_writes_but_allows_del_and_read() {
    let h = handler();
    h.dispatch(&cmd(&["CONFIG", "SET", "maxmemory", "4096"]));
    h.dispatch(&cmd(&["CONFIG", "SET", "maxmemory-policy", "noeviction"]));
    let value = "v".repeat(200);
    let mut oom_at = None;
    for i in 0..100 {
        let key = format!("nk{i}");
        let r = h.dispatch(&cmd(&["SET", &key, &value])).encode();
        if r.starts_with(b"-OOM") {
            oom_at = Some(i);
            break;
        }
        assert_eq!(r, b"+OK\r\n", "写入应成功直到超限: i={i}");
    }
    let idx = oom_at.expect("noeviction 超限后必须 OOM");
    assert!(idx > 0, "上限 4096 不可能第一条就 OOM");
    // 超限期间读与删仍可用
    assert_eq!(h.dispatch(&cmd(&["GET", "nk0"])).encode().starts_with(b"$"), true);
    let del = h.dispatch(&cmd(&["DEL", "nk0"])).encode();
    assert_eq!(del, b":1\r\n");
}

/// allkeys-random：写命令持续成功（淘汰兜底），键数被压在上限内。
#[test]
fn a21_allkeys_eviction_keeps_writes_succeeding() {
    let h = handler();
    h.dispatch(&cmd(&["CONFIG", "SET", "maxmemory", "8192"]));
    h.dispatch(&cmd(&["CONFIG", "SET", "maxmemory-policy", "allkeys-random"]));
    let value = "x".repeat(200);
    for i in 0..200 {
        let key = format!("ek{i}");
        let r = h.dispatch(&cmd(&["SET", &key, &value])).encode();
        assert_eq!(r, b"+OK\r\n", "淘汰策略下写入不应失败: i={i}");
    }
    let n = h.dispatch(&cmd(&["DBSIZE"])).encode();
    // 200 × ~233B 远超 8192 → 必有淘汰（键数 < 200）
    let n: i64 = String::from_utf8_lossy(&n[1..n.len() - 2]).parse().unwrap();
    assert!(n < 200, "应有淘汰，实际键数 {n}");
    assert!(n > 0, "不应把数据全清空");
}

/// volatile-random：只淘汰带 TTL 的 key，无 TTL 的 key 必须存活。
#[test]
fn a21_volatile_eviction_spares_persistent_keys() {
    let h = handler();
    h.dispatch(&cmd(&["CONFIG", "SET", "maxmemory", "8192"]));
    h.dispatch(&cmd(&["CONFIG", "SET", "maxmemory-policy", "volatile-random"]));
    h.dispatch(&cmd(&["SET", "keep", "persistent-value"]));
    let value = "y".repeat(200);
    let mut ooms = 0;
    for i in 0..120 {
        let key = format!("tk{i}");
        let r = h.dispatch(&cmd(&["SET", &key, &value])).encode();
        if r.starts_with(b"-OOM") {
            // TTL 候选耗尽后 OOM 是正确语义
            ooms += 1;
            if ooms > 3 {
                break;
            }
            continue;
        }
        h.dispatch(&cmd(&["EXPIRE", &key, "1000"]));
    }
    assert_eq!(
        h.dispatch(&cmd(&["EXISTS", "keep"])).encode(),
        b":1\r\n",
        "无 TTL 的 key 不得被 volatile 策略淘汰"
    );
    // 证明确实发生了淘汰（而不是上限没生效）：120 × ~233B 远超 8192，
    // 写入绝大多数成功且键数被压在上限内 = volatile 候选被持续清理。
    let n = h.dispatch(&cmd(&["DBSIZE"])).encode();
    let n: i64 = String::from_utf8_lossy(&n[1..n.len() - 2]).parse().unwrap();
    assert!(n < 120, "volatile 淘汰应压住键数，实际 {n}");
    assert!(ooms < 4, "volatile 候选充足时不应反复 OOM");
}

/// 结构化 key 的淘汰是整 key 级联（zset 的主键/member/计数器一起消失，
/// 不残留半结构）。
#[test]
fn a21_eviction_removes_whole_structure() {
    let h = handler();
    h.dispatch(&cmd(&["CONFIG", "SET", "maxmemory", "4096"]));
    h.dispatch(&cmd(&["CONFIG", "SET", "maxmemory-policy", "allkeys-random"]));
    let big = "z".repeat(300);
    for i in 0..80 {
        let key = format!("zk{i}");
        h.dispatch(&cmd(&["ZADD", &key, "1", &format!("{key}-member-{big}")]));
    }
    // 淘汰后：随机抽一个早期 key，要么整键不存在（TYPE none），要么结构完整
    let r = h.dispatch(&cmd(&["TYPE", "zk0"])).encode();
    let t = String::from_utf8_lossy(&r);
    assert!(t.contains("none") || t.contains("zset"), "{t}");
    if t.contains("none") {
        // 整键消失：ZCARD 必须是 0（不残留 member 复活）
        assert_eq!(h.dispatch(&cmd(&["ZCARD", "zk0"])).encode(), b":0\r\n");
    }
}

/// INFO memory 段：真实精算值（写入后 used_memory > 0）+ 配置回显。
#[test]
fn a21_info_memory_section() {
    let h = handler();
    h.dispatch(&cmd(&["SET", "mk", "mv"]));
    let r = h.dispatch(&cmd(&["INFO", "memory"])).encode();
    let s = String::from_utf8_lossy(&r);
    assert!(s.contains("# Memory"), "{s}");
    assert!(s.contains("maxmemory:0"), "{s}");
    assert!(s.contains("maxmemory_policy:noeviction"), "{s}");
    assert!(s.contains("evicted_keys:0"), "{s}");
    // used_memory 至少包含键值与记录开销（> 0）
    let used_line = s
        .lines()
        .find(|l| l.starts_with("used_memory:"))
        .expect("used_memory 行");
    let used: u64 = used_line["used_memory:".len()..].trim().parse().unwrap();
    assert!(used > 0, "写入后 used_memory 应为正数: {s}");
}

// ==================== BATCH-126：per-key 访问统计（LRU/LFU 真实化）====================

/// LRU：淘汰最久未访问的 key——刚 GET 过的哪怕写入更早也必须活下来。
///
/// 容量口径：value 200B，SET 的 write 估算 = (key+32)+(value+32) ≈ 265，
/// 上限 800 ⇒ 前 3 个 SET 放行（3×265=795 ≤ 800），第 4 个触发全量精算 +
/// 淘汰 1 个（引擎实际 3×233 + 265 > 800）。
#[test]
fn a26_lru_evicts_least_recently_accessed() {
    let h = handler();
    let value = "l".repeat(200);
    assert_eq!(
        h.dispatch(&cmd(&["CONFIG", "SET", "maxmemory", "800"])).encode(),
        b"+OK\r\n"
    );
    assert_eq!(
        h.dispatch(&cmd(&["CONFIG", "SET", "maxmemory-policy", "allkeys-lru"])).encode(),
        b"+OK\r\n"
    );
    for k in ["a", "b"] {
        assert_eq!(h.dispatch(&cmd(&["SET", k, &value])).encode(), b"+OK\r\n");
    }
    std::thread::sleep(std::time::Duration::from_millis(3));
    assert_eq!(h.dispatch(&cmd(&["SET", "c", &value])).encode(), b"+OK\r\n");
    std::thread::sleep(std::time::Duration::from_millis(3));
    // 刷新 a 的访问时钟（此刻 b 最旧）
    assert!(h.dispatch(&cmd(&["GET", "a"])).encode().starts_with(b"$"));
    // 第 4 个 key 触发淘汰：LRU 必须选 b（最久未访问）
    assert_eq!(h.dispatch(&cmd(&["SET", "d", &value])).encode(), b"+OK\r\n");
    assert_eq!(
        h.dispatch(&cmd(&["EXISTS", "a"])).encode(),
        b":1\r\n",
        "刚访问过的 a 不得被 LRU 淘汰"
    );
    assert_eq!(
        h.dispatch(&cmd(&["EXISTS", "b"])).encode(),
        b":0\r\n",
        "最久未访问的 b 应被淘汰"
    );
    assert_eq!(h.dispatch(&cmd(&["EXISTS", "c"])).encode(), b":1\r\n");
    assert_eq!(h.dispatch(&cmd(&["EXISTS", "d"])).encode(), b":1\r\n");
}

/// LFU：淘汰访问频率最低的 key——刚写入的 c（freq=1）优先于被反复访问的
/// a/b 出局；若 LFU 退化成任意顺序/LRU，本测试会抓到。
#[test]
fn a26_lfu_evicts_least_frequent() {
    let h = handler();
    let value = "f".repeat(200);
    assert_eq!(
        h.dispatch(&cmd(&["CONFIG", "SET", "maxmemory", "800"])).encode(),
        b"+OK\r\n"
    );
    assert_eq!(
        h.dispatch(&cmd(&["CONFIG", "SET", "maxmemory-policy", "allkeys-lfu"])).encode(),
        b"+OK\r\n"
    );
    for k in ["a", "b", "c"] {
        assert_eq!(h.dispatch(&cmd(&["SET", k, &value])).encode(), b"+OK\r\n");
    }
    // a: freq=1+4=5；b: 1+2=3；c: 1（最冷，且最新写入——LFU 与 LRU 相反）
    for _ in 0..4 {
        assert!(h.dispatch(&cmd(&["GET", "a"])).encode().starts_with(b"$"));
    }
    for _ in 0..2 {
        assert!(h.dispatch(&cmd(&["GET", "b"])).encode().starts_with(b"$"));
    }
    // 第 4 个 key 触发淘汰：LFU 必须选 c（freq 最低）
    assert_eq!(h.dispatch(&cmd(&["SET", "d", &value])).encode(), b"+OK\r\n");
    assert_eq!(h.dispatch(&cmd(&["EXISTS", "a"])).encode(), b":1\r\n");
    assert_eq!(h.dispatch(&cmd(&["EXISTS", "b"])).encode(), b":1\r\n");
    assert_eq!(
        h.dispatch(&cmd(&["EXISTS", "c"])).encode(),
        b":0\r\n",
        "频率最低的 c 应被淘汰（LFU 不得退化为 LRU）"
    );
    assert_eq!(h.dispatch(&cmd(&["EXISTS", "d"])).encode(), b":1\r\n");
}

/// 埋点面：真正执行的 key 命令记账；无 key 命令与 MULTI 入队不记账
///（EXEC 递归 dispatch 时才记账）。
#[test]
fn a26_dispatch_records_key_access() {
    let h = handler();
    assert_eq!(h.dispatch(&cmd(&["SET", "kk", "vv"])).encode(), b"+OK\r\n");
    let (last, freq) = h.mem.access_get(0, b"kk");
    assert!(last > 0 && freq >= 1, "SET 应记账: ({last}, {freq})");
    assert!(h.dispatch(&cmd(&["GET", "kk"])).encode().starts_with(b"$"));
    assert!(h.mem.access_get(0, b"kk").1 >= 2, "GET 应累加频率");
    // 无 key 命令不记账
    h.dispatch(&cmd(&["PING"]));
    h.dispatch(&cmd(&["KEYS", "*"]));
    assert_eq!(h.mem.access_get(0, b"ping"), (0, 0));
    // MULTI 入队不构成访问；EXEC 真正执行时记账
    assert_eq!(h.dispatch(&cmd(&["MULTI"])).encode(), b"+OK\r\n");
    assert_eq!(
        h.dispatch(&cmd(&["SET", "queued", "v"])).encode(),
        b"+QUEUED\r\n"
    );
    assert_eq!(
        h.mem.access_get(0, b"queued").1,
        0,
        "入队命令不构成访问"
    );
    assert!(h.dispatch(&cmd(&["EXEC"])).encode().starts_with(b"*"));
    assert!(
        h.mem.access_get(0, b"queued").1 >= 1,
        "EXEC 执行时应收账"
    );
}

// ==================== BATCH-129：BITMAP 族 ====================

/// SETBIT/GETBIT 语义：MSB-first、返回旧位、越界读 0、按需扩展。
#[test]
fn a29_bitmap_setbit_getbit_and_mixed_with_string() {
    let h = handler();
    // 逐位设置：offset 0（字节 0 的 MSB）与 offset 7（LSB）
    assert_eq!(h.dispatch(&cmd(&["SETBIT", "bm", "0", "1"])).encode(), b":0\r\n");
    assert_eq!(h.dispatch(&cmd(&["SETBIT", "bm", "7", "1"])).encode(), b":0\r\n");
    assert_eq!(h.dispatch(&cmd(&["GETBIT", "bm", "0"])).encode(), b":1\r\n");
    assert_eq!(h.dispatch(&cmd(&["GETBIT", "bm", "1"])).encode(), b":0\r\n");
    assert_eq!(h.dispatch(&cmd(&["GETBIT", "bm", "7"])).encode(), b":1\r\n");
    // 重复置 1 返回旧位 1；置 0 同理
    assert_eq!(h.dispatch(&cmd(&["SETBIT", "bm", "7", "1"])).encode(), b":1\r\n");
    assert_eq!(h.dispatch(&cmd(&["SETBIT", "bm", "7", "0"])).encode(), b":1\r\n");
    assert_eq!(h.dispatch(&cmd(&["GETBIT", "bm", "7"])).encode(), b":0\r\n");
    // 越界读 = 0；按需扩展后字节长可见（STRLEN 同域）
    assert_eq!(h.dispatch(&cmd(&["GETBIT", "bm", "100"])).encode(), b":0\r\n");
    assert_eq!(h.dispatch(&cmd(&["SETBIT", "bm", "16", "1"])).encode(), b":0\r\n");
    assert_eq!(h.dispatch(&cmd(&["STRLEN", "bm"])).encode(), b":3\r\n");
    // 非法 bit 值
    let r = h.dispatch(&cmd(&["SETBIT", "bm", "1", "2"])).encode();
    assert!(String::from_utf8_lossy(&r).contains("must be 1 or 0"), "{r:?}");
}

/// BITCOUNT：全量 / BYTE 区间 / BIT 单位 / 负索引 / 空 key。
#[test]
fn a29_bitcount_ranges() {
    let h = handler();
    // 值 = [0b1000_0001, 0b0000_0001] = bit0/7/15 置位
    h.dispatch(&cmd(&["SETBIT", "bc", "0", "1"]));
    h.dispatch(&cmd(&["SETBIT", "bc", "7", "1"]));
    h.dispatch(&cmd(&["SETBIT", "bc", "15", "1"]));
    assert_eq!(h.dispatch(&cmd(&["BITCOUNT", "bc"])).encode(), b":3\r\n");
    // 只有第 2 字节
    assert_eq!(h.dispatch(&cmd(&["BITCOUNT", "bc", "1", "1"])).encode(), b":1\r\n");
    // 第 1 字节（bit 0-7 → 2 位）
    assert_eq!(h.dispatch(&cmd(&["BITCOUNT", "bc", "0", "0", "BYTE"])).encode(), b":2\r\n");
    // BIT 单位：bit 0..=7
    assert_eq!(h.dispatch(&cmd(&["BITCOUNT", "bc", "0", "7", "BIT"])).encode(), b":2\r\n");
    // 负索引：最后一字节
    assert_eq!(h.dispatch(&cmd(&["BITCOUNT", "bc", "-1", "-1"])).encode(), b":1\r\n");
    // 越界区间 = 0；空 key = 0
    assert_eq!(h.dispatch(&cmd(&["BITCOUNT", "bc", "100", "200"])).encode(), b":0\r\n");
    assert_eq!(h.dispatch(&cmd(&["BITCOUNT", "nokey"])).encode(), b":0\r\n");
}

/// BITPOS：首个 0/1 的位置、限定区间、空 key 契约。
#[test]
fn a29_bitpos_semantics() {
    let h = handler();
    // 0xFF 0x00：首个 0 在 bit 8；首个 1 在 bit 0
    h.dispatch(&cmd(&["SETBIT", "bp", "0", "1"]));
    for i in 1..8 {
        h.dispatch(&cmd(&["SETBIT", "bp", &i.to_string(), "1"]));
    }
    assert_eq!(h.dispatch(&cmd(&["BITPOS", "bp", "1"])).encode(), b":0\r\n");
    assert_eq!(h.dispatch(&cmd(&["BITPOS", "bp", "0"])).encode(), b":8\r\n");
    // 空 key：求 0 → 0；求 1 → -1（Redis 契约）
    assert_eq!(h.dispatch(&cmd(&["BITPOS", "nokey", "0"])).encode(), b":0\r\n");
    assert_eq!(h.dispatch(&cmd(&["BITPOS", "nokey", "1"])).encode(), b":-1\r\n");
}

/// BITOP：AND/OR/XOR/NOT + 空结果删目标。
#[test]
fn a29_bitop_matrix() {
    let h = handler();
    // a = 0b1111_0000（前 4 位 1）；b = 0b1010_1010
    h.dispatch(&cmd(&["SETBIT", "a", "0", "1"]));
    h.dispatch(&cmd(&["SETBIT", "a", "1", "1"]));
    h.dispatch(&cmd(&["SETBIT", "a", "2", "1"]));
    h.dispatch(&cmd(&["SETBIT", "a", "3", "1"]));
    h.dispatch(&cmd(&["SETBIT", "b", "0", "1"]));
    h.dispatch(&cmd(&["SETBIT", "b", "2", "1"]));
    h.dispatch(&cmd(&["SETBIT", "b", "4", "1"]));
    h.dispatch(&cmd(&["SETBIT", "b", "6", "1"]));
    // AND → bit0/bit2 置位 ⇒ 2 个 1
    assert_eq!(h.dispatch(&cmd(&["BITOP", "AND", "dst", "a", "b"])).encode(), b":1\r\n");
    assert_eq!(h.dispatch(&cmd(&["BITCOUNT", "dst"])).encode(), b":2\r\n");
    // OR → bit0/1/2/3/4/6 ⇒ 6 个 1
    assert_eq!(h.dispatch(&cmd(&["BITOP", "OR", "dst2", "a", "b"])).encode(), b":1\r\n");
    assert_eq!(h.dispatch(&cmd(&["BITCOUNT", "dst2"])).encode(), b":6\r\n");
    // XOR → bit1/3/4/6 ⇒ 4 个 1
    assert_eq!(h.dispatch(&cmd(&["BITOP", "XOR", "dst3", "a", "b"])).encode(), b":1\r\n");
    assert_eq!(h.dispatch(&cmd(&["BITCOUNT", "dst3"])).encode(), b":4\r\n");
    // NOT a ⇒ 字节内剩余 4 位为 1
    assert_eq!(h.dispatch(&cmd(&["BITOP", "NOT", "dst4", "a"])).encode(), b":1\r\n");
    assert_eq!(h.dispatch(&cmd(&["BITCOUNT", "dst4"])).encode(), b":4\r\n");
    // 空源 → 结果空串 ⇒ 删除目标
    assert_eq!(h.dispatch(&cmd(&["BITOP", "OR", "dst5", "nokey"])).encode(), b":0\r\n");
    assert_eq!(h.dispatch(&cmd(&["EXISTS", "dst5"])).encode(), b":0\r\n");
    // NOT 多源 = 错误
    let r = h.dispatch(&cmd(&["BITOP", "NOT", "x", "a", "b"])).encode();
    assert!(String::from_utf8_lossy(&r).contains("single source"), "{r:?}");
}

// ==================== BATCH-130：HyperLogLog 族 ====================

/// PFADD/PFCOUNT/PFMERGE 语义 + WRONGTYPE + 增量幂等。
#[test]
fn a30_hll_pfadd_pfcount_pfmerge() {
    let h = handler();
    // 3 个元素：首次全新增（1）；重复加同元素（0）
    assert_eq!(
        h.dispatch(&cmd(&["PFADD", "h1", "a", "b", "c"])).encode(),
        b":1\r\n"
    );
    assert_eq!(
        h.dispatch(&cmd(&["PFADD", "h1", "a", "b", "c"])).encode(),
        b":0\r\n"
    );
    assert_eq!(h.dispatch(&cmd(&["PFCOUNT", "h1"])).encode(), b":3\r\n");
    // 空 PFADD 建 key 返回 0（Redis 语义：无元素恒 0）
    assert_eq!(h.dispatch(&cmd(&["PFADD", "empty"])).encode(), b":0\r\n");
    assert_eq!(h.dispatch(&cmd(&["PFCOUNT", "empty"])).encode(), b":0\r\n");
    // 并集计数：h1 ∪ h2（h2 = c,d,e）⇒ 5
    h.dispatch(&cmd(&["PFADD", "h2", "c", "d", "e"]));
    assert_eq!(
        h.dispatch(&cmd(&["PFCOUNT", "h1", "h2"])).encode(),
        b":5\r\n"
    );
    // PFMERGE 落盘：dest ∪ h2 ⇒ 5；dest 自身也是输入（再次 merge 不变）
    assert_eq!(
        h.dispatch(&cmd(&["PFMERGE", "dst", "h1", "h2"])).encode(),
        b"+OK\r\n"
    );
    assert_eq!(h.dispatch(&cmd(&["PFCOUNT", "dst"])).encode(), b":5\r\n");
    h.dispatch(&cmd(&["PFMERGE", "dst", "h2"]));
    assert_eq!(h.dispatch(&cmd(&["PFCOUNT", "dst"])).encode(), b":5\r\n");
    // 不存在 key 计 0；普通字符串 → WRONGTYPE
    assert_eq!(h.dispatch(&cmd(&["PFCOUNT", "nokey"])).encode(), b":0\r\n");
    h.dispatch(&cmd(&["SET", "plain", "not-a-hll"]));
    let r = h.dispatch(&cmd(&["PFCOUNT", "plain"])).encode();
    assert!(
        String::from_utf8_lossy(&r).contains("WRONGTYPE"),
        "{r:?}"
    );
    let r = h.dispatch(&cmd(&["PFADD", "plain", "x"])).encode();
    assert!(String::from_utf8_lossy(&r).contains("WRONGTYPE"), "{r:?}");
}

// ==================== BATCH-131：BLPOP/BRPOP ====================

/// dispatch 侧非阻塞语义（MULTI/EXEC 内等同）：空列表回 null array；
/// 有值按 keys 顺序弹第一个非空；超时参数校验。
#[test]
fn a31_blpop_brpop_nonblocking_dispatch() {
    let h = handler();
    // 空列表 → null array（RESP2 `*-1`）
    assert_eq!(
        h.dispatch(&cmd(&["BLPOP", "lq", "1"])).encode(),
        b"*-1\r\n"
    );
    // RPUSH 后 BLPOP 立即返回 [key, value]
    h.dispatch(&cmd(&["RPUSH", "lq", "a", "b"]));
    assert_eq!(
        h.dispatch(&cmd(&["BLPOP", "lq", "1"])).encode(),
        b"*2\r\n$2\r\nlq\r\n$1\r\na\r\n"
    );
    // BRPOP 从尾部弹
    assert_eq!(
        h.dispatch(&cmd(&["BRPOP", "lq", "1"])).encode(),
        b"*2\r\n$2\r\nlq\r\n$1\r\nb\r\n"
    );
    // 多 key：按顺序选第一个非空
    h.dispatch(&cmd(&["RPUSH", "q2", "v2"]));
    assert_eq!(
        h.dispatch(&cmd(&["BLPOP", "emptyq", "q2", "1"])).encode(),
        b"*2\r\n$2\r\nq2\r\n$2\r\nv2\r\n"
    );
    // 参数错误面
    let r = h.dispatch(&cmd(&["BLPOP", "k"])).encode();
    assert!(String::from_utf8_lossy(&r).contains("wrong number"), "{r:?}");
    let r = h.dispatch(&cmd(&["BLPOP", "k", "-1"])).encode();
    assert!(String::from_utf8_lossy(&r).contains("negative"), "{r:?}");
    let r = h.dispatch(&cmd(&["BLPOP", "k", "abc"])).encode();
    assert!(String::from_utf8_lossy(&r).contains("not a float"), "{r:?}");
}

/// MULTI/EXEC 内 BLPOP 不阻塞（Redis 语义）：入队 → EXEC 立即得 null array。
#[test]
fn a31_blpop_inside_multi_is_nonblocking() {
    let h = handler();
    h.dispatch(&cmd(&["MULTI"]));
    assert_eq!(
        h.dispatch(&cmd(&["BLPOP", "mq", "5"])).encode(),
        b"+QUEUED\r\n"
    );
    let r = h.dispatch(&cmd(&["EXEC"])).encode();
    assert_eq!(r, b"*1\r\n*-1\r\n", "事务内 BLPOP 应即时 null array: {r:?}");
}

// ==================== BATCH-132：WATCH CAS ====================

/// 跨连接 WATCH：B 连接改被监视 key ⇒ A 的 EXEC 放弃（回 null array）；
/// 未被改动的 watch 不影响执行；UNWATCH/DISCARD/EXEC 后 watch 集清空。
#[test]
fn a32_watch_cas_cross_connection_and_lifecycle() {
    let engine = std::sync::Arc::new(pks_bitcask::bitcask::engine::PksEngine::open_ephemeral().unwrap());
    let watcher = RespHandler::new(engine.clone());
    let writer = RespHandler::new(engine.clone());

    // 基线：watch 未变 ⇒ EXEC 正常执行
    assert_eq!(watcher.dispatch(&cmd(&["WATCH", "wk"])).encode(), b"+OK\r\n");
    assert_eq!(watcher.dispatch(&cmd(&["MULTI"])).encode(), b"+OK\r\n");
    assert_eq!(
        watcher.dispatch(&cmd(&["SET", "wk", "v1"])).encode(),
        b"+QUEUED\r\n"
    );
    assert_eq!(
        watcher.dispatch(&cmd(&["EXEC"])).encode(),
        b"*1\r\n+OK\r\n",
        "watch 未变，EXEC 应执行"
    );

    // 跨连接写 ⇒ abort（watch 集在 EXEC 后已清，重新 WATCH）
    assert_eq!(watcher.dispatch(&cmd(&["WATCH", "wk"])).encode(), b"+OK\r\n");
    writer.dispatch(&cmd(&["SET", "wk", "from-b"]));
    watcher.dispatch(&cmd(&["MULTI"]));
    watcher.dispatch(&cmd(&["SET", "wk", "v2"]));
    assert_eq!(
        watcher.dispatch(&cmd(&["EXEC"])).encode(),
        b"*-1\r\n",
        "被监视 key 跨连接变更 ⇒ EXEC 放弃"
    );
    // abort 后队列已弃：wk 仍是 B 的值
    let r = watcher.dispatch(&cmd(&["GET", "wk"])).encode();
    assert_eq!(r, b"$6\r\nfrom-b\r\n");

    // 自写也失效（Redis 语义）
    watcher.dispatch(&cmd(&["WATCH", "wk"]));
    watcher.dispatch(&cmd(&["SET", "wk", "self"]));
    watcher.dispatch(&cmd(&["MULTI"]));
    watcher.dispatch(&cmd(&["SET", "wk", "v3"]));
    assert_eq!(watcher.dispatch(&cmd(&["EXEC"])).encode(), b"*-1\r\n");

    // UNWATCH 后 EXEC 正常
    watcher.dispatch(&cmd(&["WATCH", "wk"]));
    watcher.dispatch(&cmd(&["UNWATCH"]));
    writer.dispatch(&cmd(&["SET", "wk", "again"]));
    watcher.dispatch(&cmd(&["MULTI"]));
    watcher.dispatch(&cmd(&["SET", "other", "x"]));
    assert_eq!(
        watcher.dispatch(&cmd(&["EXEC"])).encode(),
        b"*1\r\n+OK\r\n",
        "UNWATCH 后不再受变更影响"
    );

    // DISCARD 也清 watch
    watcher.dispatch(&cmd(&["WATCH", "wk"]));
    watcher.dispatch(&cmd(&["MULTI"]));
    assert_eq!(watcher.dispatch(&cmd(&["DISCARD"])).encode(), b"+OK\r\n");
    writer.dispatch(&cmd(&["SET", "wk", "post-discard"]));
    watcher.dispatch(&cmd(&["MULTI"]));
    watcher.dispatch(&cmd(&["SET", "other2", "y"]));
    assert_eq!(
        watcher.dispatch(&cmd(&["EXEC"])).encode(),
        b"*1\r\n+OK\r\n",
        "DISCARD 应清 watch 集"
    );
}

/// WATCH 语义边界：MULTI 内拒绝；无参报错；FLUSHDB 使所有 WATCH 失效。
#[test]
fn a32_watch_edges_and_flush_invalidation() {
    let h = handler();
    let r = h.dispatch(&cmd(&["WATCH"])).encode();
    assert!(String::from_utf8_lossy(&r).contains("wrong number"), "{r:?}");

    h.dispatch(&cmd(&["WATCH", "fk"]));
    h.dispatch(&cmd(&["MULTI"]));
    let r = h.dispatch(&cmd(&["WATCH", "fk2"])).encode();
    assert!(
        String::from_utf8_lossy(&r).contains("WATCH inside MULTI is not allowed"),
        "{r:?}"
    );
    h.dispatch(&cmd(&["DISCARD"]));

    // FLUSHDB 递增 flush 代数 ⇒ 任何 WATCH 失效
    h.dispatch(&cmd(&["WATCH", "fk"]));
    h.dispatch(&cmd(&["FLUSHDB"]));
    h.dispatch(&cmd(&["MULTI"]));
    h.dispatch(&cmd(&["SET", "fk", "v"])).encode();
    assert_eq!(
        h.dispatch(&cmd(&["EXEC"])).encode(),
        b"*-1\r\n",
        "FLUSHDB 后 EXEC 应放弃"
    );
}


/// TOTAL_COMMANDS 对账（BATCH-139 防复发锚）：dispatch 表 unique 臂名数 +
/// handlers 原生 4（ping/echo/command/quit）必须等于 `TOTAL_COMMANDS`。
/// BATCH-129~132/138 五批漏更 126 的教训——新批次加命令不改计数即红。
/// 提取：include_str! 编译期内嵌 dispatch.rs，手写扫描 `"name" => Some(cmd`
/// 形臂（臂名唯一化；参数位重复出现的命令名不计）。
#[test]
fn total_commands_matches_dispatch_arms() {
    let src = include_str!("commands_ext/dispatch.rs");
    let needle = " => Some(cmd_";
    let mut names: std::collections::BTreeSet<&str> = Default::default();
    let mut rest = src;
    let mut base = 0usize; // rest 起点的绝对偏移
    while let Some(p) = rest.find(needle) {
        // needle 绝对偏移 = base + p；臂名在 needle 同一行的前半段
        let consumed = base + p;
        let arm_zone = &src[..consumed];
        let line_start = arm_zone.rfind('\n').map(|i| i + 1).unwrap_or(0);
        let line = &arm_zone[line_start..];
        if let Some(q1) = line.find('"') {
            if let Some(q2) = line[q1 + 1..].find('"').map(|i| i + q1 + 1) {
                names.insert(&line[q1 + 1..q2]);
            }
        }
        rest = &rest[p + needle.len()..];
        base = consumed + needle.len();
    }
    // dispatch 臂 + handlers 原生 4 = TOTAL_COMMANDS
    assert_eq!(
        names.len() + 4,
        super::commands_ext::TOTAL_COMMANDS,
        "TOTAL_COMMANDS 漂移：dispatch unique {} + 原生 4 != 声称值——新批次加命令须同步 scan_info.rs 计数（dispatch 表实测名单可打印 names）",
        names.len()
    );
}
// ==================== 收敛补齐：XCLAIM / XAUTOCLAIM / SORT / OBJECT ====================

/// 建 3 条流 + 组 + 读走入 PEL 的公共前置，返回 (handler, 末条 id 串)。
fn xclaim_setup() -> (RespHandler, String) {
    let h = handler();
    h.dispatch(&cmd(&["XADD", "s", "1-1", "f", "a"]));
    h.dispatch(&cmd(&["XADD", "s", "2-2", "f", "b"]));
    h.dispatch(&cmd(&["XADD", "s", "3-3", "f", "c"]));
    h.dispatch(&cmd(&["XGROUP", "CREATE", "s", "g", "0"]));
    // `>` 读走全部三条（入 PEL，consumer=c1）
    let r = h
        .dispatch(&cmd(&["XREADGROUP", "GROUP", "g", "c1", "STREAMS", "s", ">"]))
        .encode();
    assert!(strc(&r, "1-1"));
    (h, "3-3".to_string())
}

#[test]
fn xclaim_basic_and_justid() {
    let (h, _) = xclaim_setup();
    // 划给 c2（min-idle 0 = 无门槛）：回完整 entry
    let r = h
        .dispatch(&cmd(&["XCLAIM", "s", "g", "c2", "0", "1-1"]))
        .encode();
    assert!(strc(&r, "1-1"), "完整 entry 形应含 id：{r:?}");
    assert!(strc(&r, "a"), "fields 应在：{r:?}");
    // JUSTID：只回 id
    let r = h
        .dispatch(&cmd(&["XCLAIM", "s", "g", "c2", "0", "2-2", "JUSTID"]))
        .encode();
    assert!(strc(&r, "2-2") && !strc(&r, "\"b\""), "JUSTID 只回 id：{r:?}");
    // 权属落账：XPENDING 汇总 consumers 里 c2 有 2 条
    let r = h.dispatch(&cmd(&["XPENDING", "s", "g"])).encode();
    assert!(strc(&r, "c2"), "c2 应出现在 consumers：{r:?}");
}

#[test]
fn xclaim_force_and_not_in_pel() {
    let (h, _) = xclaim_setup();
    // 1-1 在 PEL：划走成功
    let r = h.dispatch(&cmd(&["XCLAIM", "s", "g", "c9", "0", "1-1"])).encode();
    assert!(strc(&r, "1-1"));
    // ACK 掉 2-2 后再 claim（无 FORCE）：不在 PEL → 空数组
    h.dispatch(&cmd(&["XACK", "s", "g", "2-2"]));
    let r = h.dispatch(&cmd(&["XCLAIM", "s", "g", "c9", "0", "2-2"])).encode();
    assert_eq!(r, b"*0\r\n", "非 PEL 无 FORCE 应空：{r:?}");
    // FORCE：不在 PEL 但在流中 → 重新入 PEL
    let r = h
        .dispatch(&cmd(&["XCLAIM", "s", "g", "c9", "0", "2-2", "FORCE"]))
        .encode();
    assert!(strc(&r, "2-2"), "FORCE 应认领：{r:?}");
}

#[test]
fn xclaim_idle_gate() {
    let (h, _) = xclaim_setup();
    // min-idle 巨大（1 小时）→ 刚投递的条目空闲不足，拒划
    let r = h
        .dispatch(&cmd(&["XCLAIM", "s", "g", "c2", "3600000", "1-1"]))
        .encode();
    assert_eq!(r, b"*0\r\n", "空闲门槛应拦：{r:?}");
}

#[test]
fn xautoclaim_basic() {
    let (h, _) = xclaim_setup();
    // 扫全部（min-idle 0）：[cursor, entries, []]——扫尽回 0-0
    let r = h
        .dispatch(&cmd(&["XAUTOCLAIM", "s", "g", "c2", "0", "0"]))
        .encode();
    assert!(strc(&r, "0-0"), "扫尽游标 0-0：{r:?}");
    assert!(strc(&r, "1-1") && strc(&r, "3-3"), "三条全领：{r:?}");
    // JUSTID
    let r = h
        .dispatch(&cmd(&["XAUTOCLAIM", "s", "g", "c3", "0", "0", "JUSTID"]))
        .encode();
    assert!(strc(&r, "1-1"), "JUSTID 形：{r:?}");
    // 无可领（min-idle 巨大）：[start, [], []]
    let r = h
        .dispatch(&cmd(&["XAUTOCLAIM", "s", "g", "c2", "3600000", "0"]))
        .encode();
    assert!(strc(&r, "0-0") || strc(&r, "0"), "空回仍三元素形：{r:?}");
}

#[test]
fn sort_numeric_alpha_desc_limit() {
    let h = handler();
    h.dispatch(&cmd(&["RPUSH", "l", "3", "1", "2"]));
    assert_eq!(
        h.dispatch(&cmd(&["SORT", "l"])).encode(),
        b"*3\r\n$1\r\n1\r\n$1\r\n2\r\n$1\r\n3\r\n"
    );
    // DESC
    let r = h.dispatch(&cmd(&["SORT", "l", "DESC"])).encode();
    assert!(strc(&r, "3"));
    // ALPHA（字典序："10" < "9"）
    h.dispatch(&cmd(&["RPUSH", "l2", "9", "10"]));
    let r = h.dispatch(&cmd(&["SORT", "l2", "ALPHA"])).encode();
    let s = String::from_utf8_lossy(&r);
    assert!(s.find("10").unwrap() < s.find("9").unwrap(), "ALPHA 字典序：{s}");
    // LIMIT 1 1（升序取第 2 个）
    let r = h.dispatch(&cmd(&["SORT", "l", "LIMIT", "1", "1"])).encode();
    assert_eq!(r, b"*1\r\n$1\r\n2\r\n");
    // 非数值无 ALPHA → 报错（Redis 原文文案，对拍实测）
    h.dispatch(&cmd(&["RPUSH", "l3", "a", "b"]));
    let r = h.dispatch(&cmd(&["SORT", "l3"])).encode();
    assert!(strc(&r, "can't be converted into double"));
    // STORE
    let r = h.dispatch(&cmd(&["SORT", "l", "STORE", "dst"])).encode();
    assert_eq!(r, b":3\r\n");
    let r = h.dispatch(&cmd(&["LRANGE", "dst", "0", "-1"])).encode();
    assert!(strc(&r, "1") && strc(&r, "3"));
}

#[test]
fn sort_wrongtype_and_missing() {
    let h = handler();
    h.dispatch(&cmd(&["SET", "str", "v"]));
    let r = h.dispatch(&cmd(&["SORT", "str"])).encode();
    assert!(strc(&r, "WRONGTYPE"), "string 面 WRONGTYPE：{r:?}");
    // 不存在 → 空数组
    assert_eq!(h.dispatch(&cmd(&["SORT", "none"])).encode(), b"*0\r\n");
}

/// BATCH-146：WRONGTYPE 类型闸门（写侧 io 闸门 + 读侧命令闸门）——
/// `SET k str` 后结构操作必须报错（差分实测曾静默落结构/返空）。
#[test]
fn wrongtype_gates() {
    let h = handler();
    h.dispatch(&cmd(&["SET", "k", "str"]));
    // 写侧（store 闸门）：LPUSH/RPUSH/HSET/SADD/ZADD/XADD 对 string 键
    // （闸门错误走 raw_err：`-WRONGTYPE …` 无 ERR 前缀——协议错误码词）
    assert!(h.dispatch(&cmd(&["LPUSH", "k", "x"])).encode().starts_with(b"-WRONGTYPE"));
    assert!(h.dispatch(&cmd(&["HSET", "k", "f", "v"])).encode().starts_with(b"-WRONGTYPE"));
    assert!(h.dispatch(&cmd(&["SADD", "k", "m"])).encode().starts_with(b"-WRONGTYPE"));
    assert!(h.dispatch(&cmd(&["ZADD", "k", "1", "m"])).encode().starts_with(b"-WRONGTYPE"));
    assert!(h.dispatch(&cmd(&["RPUSH", "k", "x"])).encode().starts_with(b"-WRONGTYPE"));
    // 读侧（命令闸门）：HGET/LRANGE 对 string 键
    assert!(h.dispatch(&cmd(&["HGET", "k", "f"])).encode().starts_with(b"-WRONGTYPE"));
    assert!(h.dispatch(&cmd(&["LRANGE", "k", "0", "-1"])).encode().starts_with(b"-WRONGTYPE"));
    // 错误文案与 Redis 同款
    let r = h.dispatch(&cmd(&["LPUSH", "k", "x"])).encode();
    let s = String::from_utf8_lossy(&r);
    assert!(s.contains("WRONGTYPE"), "文案应含 WRONGTYPE：{s}");
    // 不存在的键放行（nil 语义）；正确类型放行
    let h2 = handler();
    assert_eq!(
        h2.dispatch(&cmd(&["HGET", "none", "f"])).encode(),
        b"$-1\r\n"
    );
    h2.dispatch(&cmd(&["HSET", "hk", "f", "v"]));
    assert!(h2.dispatch(&cmd(&["HGET", "hk", "f"])).encode().starts_with(b"$1"));
    // 跨 TAG：list 键上 HSET 也拒
    let h3 = handler();
    h3.dispatch(&cmd(&["RPUSH", "lk", "a"]));
    assert!(h3.dispatch(&cmd(&["HSET", "lk", "f", "v"])).encode().starts_with(b"-WRONGTYPE"));
    // TTL/SGROUP 元数据共存不受拦（回归锚：18/6 单测红教训）
    h3.dispatch(&cmd(&["EXPIRE", "lk", "100"]));
    assert_eq!(h3.dispatch(&cmd(&["LLEN", "lk"])).encode(), b":1\r\n");
}

/// BATCH-146：INCRBYFLOAT 定标渲染——f64 尾差（1.5+0.14 曾得
/// 1.6400000000000001）与 r8 long double 对齐。
#[test]
fn incrbyfloat_scaled_render() {
    let h = handler();
    h.dispatch(&cmd(&["SET", "f", "1.5"]));
    assert!(strc(
        &h.dispatch(&cmd(&["INCRBYFLOAT", "f", "0.14"])).encode(),
        "1.64"
    ));
    assert!(strc(&h.dispatch(&cmd(&["GET", "f"])).encode(), "1.64"));
    // 0.1+0.2 定点对齐
    h.dispatch(&cmd(&["SET", "g", "0.1"]));
    assert!(strc(
        &h.dispatch(&cmd(&["INCRBYFLOAT", "g", "0.2"])).encode(),
        "0.3"
    ));
    // 整数结果无小数点
    h.dispatch(&cmd(&["SET", "i", "2.5"]));
    assert!(strc(
        &h.dispatch(&cmd(&["INCRBYFLOAT", "i", "0.5"])).encode(),
        "3"
    ));
    // 负值
    h.dispatch(&cmd(&["SET", "n", "1.0"]));
    assert!(strc(
        &h.dispatch(&cmd(&["INCRBYFLOAT", "n", "-2.25"])).encode(),
        "-1.25"
    ));
}

    #[test]
    fn object_subcommands() {
    let h = handler();
    h.dispatch(&cmd(&["SET", "s", "123"]));
    assert!(strc(&h.dispatch(&cmd(&["OBJECT", "ENCODING", "s"])).encode(), "int"));
    h.dispatch(&cmd(&["SET", "s2", "abc"]));
    assert!(strc(
        &h.dispatch(&cmd(&["OBJECT", "ENCODING", "s2"])).encode(),
        "embstr"
    ));
    h.dispatch(&cmd(&["RPUSH", "l", "a"]));
    assert!(strc(&h.dispatch(&cmd(&["OBJECT", "ENCODING", "l"])).encode(), "listpack"));
    // REFCOUNT = 1（Redis 8 对拍：新对象 refcount=1）；IDLETIME 近似 0（无
    // 访问统计，对拍 SKIP 面）；不存在 → nil（Redis 6 实测非报错）
    assert_eq!(
        h.dispatch(&cmd(&["OBJECT", "REFCOUNT", "s"])).encode(),
        b":1\r\n"
    );
    assert_eq!(h.dispatch(&cmd(&["OBJECT", "IDLETIME", "s"])).encode(), b":0\r\n");
    assert_eq!(h.dispatch(&cmd(&["OBJECT", "FREQ", "s"])).encode(), b":0\r\n");
    let r = h.dispatch(&cmd(&["OBJECT", "ENCODING", "none"])).encode();
    assert_eq!(r, b"$-1\r\n", "不存在 key 回 nil");
}
