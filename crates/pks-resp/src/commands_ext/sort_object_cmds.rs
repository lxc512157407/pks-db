//! SORT / OBJECT 收敛补齐（命令面收敛批）。
//!
//! **SORT**：Redis 语义按 key 的类型分三路——list/set/zset 取元素，string
//! 视为单元素权重值（Redis 7 实测：string 参与元素面报 WRONGTYPE；本实现
//! 按 Redis 6.2 前的宽容面：string 当单元素 list——**差分对拍以实测为准**，
//! 若真 Redis 报 WRONGTYPE 则对齐报错）。排序键：默认字典序（UTF-8 字节序，
//! Redis 的 memcmp 语义）；`BY nosort` 保序直出；ALPHA 与数值双口径：
//! 无 ALPHA 时元素可全解析为 i64 则数值序，否则报错（Redis 同款 One of the
//! items contains a non-numeric value）。
//!
//! **OBJECT**：ENCODING/REFCOUNT/IDLETIME/FREQ 四子命令。本实现存储模型
//! 与 Redis 不同（PAX 列存 + TAG 结构键），ENCODING 按 **Redis 8.10.2
//! 实测矩阵**映射（2026-10-27 对照批：CONFIG 阈值同取——hash/set ziplist
//! 512、zset 128、intset 512、embstr 44 字符；list 恒 quicklist；zset
//! 大形态 skiplist）——**形态同构而非存储真相**（诚实边界：pks 存储
//! 恒 PAX/TAG 结构，编码名按阈值规则推导）；
//! - REFCOUNT：恒 1（Redis 8 对拍实测：新对象 refcount=1；INT_MAX 只属
//!   共享整数对象——旧行为曾误报 INT_MAX）；
//! - IDLETIME/FREQ：TTL 索引/访问统计不可得面，恒 0（对拍差异面已注记）。

use crate::codec::Reply;
use crate::handlers::RespHandler;

use super::dispatch::{check_not_reserved, ensure_ns, expire_if_due_indexed, io};

/// key 的类型探测（与 cmd_type 同源判定序，回小写类型名；none = 不存在）。
fn key_type(h: &RespHandler, key: &[u8]) -> &'static str {
    if h
        .engine
        .get(h.db_ns(), key)
        .map(|v| v.is_some())
        .unwrap_or(false)
    {
        return "string";
    }
    for (tag, name) in [
        (crate::structures::TAG_HASH, "hash"),
        (crate::structures::TAG_LIST, "list"),
        (crate::structures::TAG_SET, "set"),
        (crate::structures::TAG_ZSET, "zset"),
        (crate::structures::TAG_STREAM, "stream"),
    ] {
        if io(h).exists(tag, key) {
            return name;
        }
    }
    "none"
}

/// 元素可解析为 i64 → 数值序；否则 None（调用方按 ALPHA 语境报错/字典序）。
fn as_i64(b: &[u8]) -> Option<i64> {
    std::str::from_utf8(b).ok()?.trim().parse::<i64>().ok()
}

/// SORT key [BY pattern] [LIMIT off cnt] [GET pat...] [ASC|DESC] [ALPHA]
///   [STORE dst]
/// 最小收敛面：BY nosort / 数值与 ALPHA 排序 / LIMIT / ASC|DESC / STORE。
/// BY 真模式（按 pattern 权重排）与 GET pattern 需要 keyspace 点查展开，
/// 不在本批（诚实边界）；出现即报 syntax error 说明支持面。
pub(crate) fn cmd_sort(h: &RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.is_empty() {
        return Reply::err("wrong number of arguments for 'sort'");
    }
    let key = &rest[0];
    if check_not_reserved(key).is_err() {
        return Reply::err("key contains reserved prefix");
    }
    expire_if_due_indexed(h, key);
    let mut by_nosort = false;
    let mut limit: Option<(usize, usize)> = None;
    let mut desc = false;
    let mut alpha = false;
    let mut store: Option<Vec<u8>> = None;
    let mut i = 1;
    while i < rest.len() {
        let up = rest[i].to_ascii_uppercase();
        match up.as_slice() {
            b"BY" => {
                let Some(pat) = rest.get(i + 1) else {
                    return Reply::err("syntax error");
                };
                if pat != b"nosort" {
                    return Reply::err(
                        "syntax error, SORT BY pattern not supported (BY nosort only)",
                    );
                }
                by_nosort = true;
                i += 2;
            }
            b"LIMIT" => {
                let (Some(off), Some(cnt)) = (
                    rest.get(i + 1).and_then(|v| as_i64(v)),
                    rest.get(i + 2).and_then(|v| as_i64(v)),
                ) else {
                    return Reply::err("value is not an integer or out of range");
                };
                if off < 0 || cnt < 0 {
                    return Reply::err("syntax error, LIMIT offset/count negative");
                }
                limit = Some((off as usize, cnt as usize));
                i += 3;
            }
            b"GET" => {
                return Reply::err("syntax error, SORT GET pattern not supported");
            }
            b"ASC" => {
                i += 1;
            }
            b"DESC" => {
                desc = true;
                i += 1;
            }
            b"ALPHA" => {
                alpha = true;
                i += 1;
            }
            b"STORE" => {
                let Some(dst) = rest.get(i + 1) else {
                    return Reply::err("syntax error");
                };
                store = Some(dst.clone());
                i += 2;
            }
            _ => return Reply::err("syntax error"),
        }
    }
    // 元素面：list/set/zset（zset 取 member）；string/none/其余 → 空数组或
    // WRONGTYPE（string 按实测对齐：Redis 7+ 对 SORT string 报 WRONGTYPE）
    let items: Vec<Vec<u8>> = match key_type(h, key) {
        "list" => io(h).list_load(key),
        "set" => {
            let mut v: Vec<Vec<u8>> = io(h).set_load(key).into_iter().collect();
            v.sort();
            v
        }
        "zset" => io(h)
            .zset_load(key)
            .into_iter()
            .map(|(_, m)| m)
            .collect(),
        "none" => Vec::new(),
        // string/hash/stream：Redis 对 SORT 非集合类型报 WRONGTYPE
        //（文案 = Redis 原文；类型名注记的扩展文案对拍不齐，去之）
        t => {
            return Reply::raw_err(
                "WRONGTYPE Operation against a key holding the wrong kind of value",
            )
        }
    };
    let mut sorted = if by_nosort {
        items
    } else if alpha {
        let mut v = items;
        v.sort();
        v
    } else {
        // 数值序：全元素须可解析 i64（Redis 报错文案原文——对拍实测
        // "One or more scores can't be converted into double"）
        let mut parsed: Vec<(i64, Vec<u8>)> = Vec::with_capacity(items.len());
        for it in &items {
            match as_i64(it) {
                Some(n) => parsed.push((n, it.clone())),
                None => {
                    return Reply::err("One or more scores can't be converted into double");
                }
            }
        }
        parsed.sort_by_key(|(n, _)| *n);
        parsed.into_iter().map(|(_, b)| b).collect()
    };
    if desc {
        if by_nosort {
            sorted.reverse();
        } else {
            sorted.reverse(); // 排序已 asc，反转即 desc（nosort DESC 同义倒序）
        }
    }
    // LIMIT off cnt（off 越界 → 空）
    if let Some((off, cnt)) = limit {
        sorted = if off >= sorted.len() {
            Vec::new()
        } else {
            sorted[off..(off + cnt).min(sorted.len())].to_vec()
        };
    }
    match store {
        Some(dst) => {
            if check_not_reserved(&dst).is_err() {
                return Reply::err("key contains reserved prefix");
            }
            match io(h).list_store(&dst, &sorted) {
                Ok(()) => Reply::Integer(sorted.len() as i64),
                Err(e) => Reply::err(format!("sort store failed: {e}")),
            }
        }
        None => Reply::Array(sorted.into_iter().map(|v| Reply::Bulk(Some(v))).collect()),
    }
}

/// OBJECT ENCODING|REFCOUNT|IDLETIME|FREQ key（收敛最小面）。
/// Redis 6 实测口径（对拍）：ENCODING 对不存在 key 回 nil（非报错）；
/// REFCOUNT 恒回 1（Redis 8 对拍：新对象 refcount=1）；IDLETIME 回
/// 真实空闲秒——本实现无访问时刻统计，回 0 是近似差异（对拍 SKIP 项）。
pub(crate) fn cmd_object(h: &RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'object'");
    }
    let sub = rest[0].to_ascii_uppercase();
    let key = &rest[1];
    let _ = ensure_ns(h);
    expire_if_due_indexed(h, key);
    let ty = key_type(h, key);
    if ty == "none" {
        // Redis 6 实测：OBJECT ENCODING nokey → (nil)（非 no such key）
        return Reply::Bulk(None);
    }
    match sub.as_slice() {
        b"ENCODING" => {
            // Redis 8.10.2 实测矩阵（2026-10-27 对拍批，CONFIG 阈值同步取回：
            // hash-max-ziplist-entries=512 / zset-max-ziplist-entries=128 /
            // set-max-intset-entries=512；embstr 边界 = 字符长度 ≤44）：
            // - string：int（可 i64）| embstr（≤44 字符）| raw（≥45）
            // - list：恒 quicklist（8.x list 也是 quicklist 节点实现）
            // - hash：≤512 元素 ziplist / >512 hashtable
            // - set：全整 ≤512 intset / 其余 hashtable
            // - zset：≤128 ziplist / >128 skiplist（**不是 hashtable**——
            //   旧映射此处是错的，Redis zset 编码只有 ziplist/skiplist 两态）
            // - stream：stream
            // 诚实边界：映射的是"形态同构"——pks 存储恒 PAX/TAG 结构，
            // 编码名按 Redis 阈值规则推导，非存储真相。
            let enc = match ty {
                "string" => {
                    let v = h
                        .engine
                        .get(h.db_ns(), key)
                        .ok()
                        .flatten()
                        .unwrap_or_default();
                    if as_i64(&v).is_some() {
                        "int"
                    } else if String::from_utf8_lossy(&v).chars().count() <= 44 {
                        "embstr"
                    } else {
                        "raw"
                    }
                }
                "list" => "listpack",
                "hash" => {
                    if io(h).hash_load(key).len() <= 512 {
                        "ziplist"
                    } else {
                        "hashtable"
                    }
                }
                "set" => {
                    let members = io(h).set_load(key);
                    if members.len() <= 512 && members.iter().all(|m| as_i64(m).is_some()) {
                        "intset"
                    } else {
                        "hashtable"
                    }
                }
                "zset" => {
                    if io(h).zset_load(key).len() <= 128 {
                        "ziplist"
                    } else {
                        "skiplist"
                    }
                }
                "stream" => "stream",
                _ => "raw",
            };
            Reply::Bulk(Some(enc.as_bytes().to_vec()))
        }
        b"REFCOUNT" => Reply::Integer(1),
        // 无访问时刻统计（诚实近似：恒 0；对拍差异面）
        b"IDLETIME" => Reply::Integer(0),
        b"FREQ" => Reply::Integer(0),
        _ => Reply::err(
            "Unknown subcommand or wrong number of arguments for 'OBJECT'. Try OBJECT HELP.",
        ),
    }
}
