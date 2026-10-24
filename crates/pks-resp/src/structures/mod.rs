//! RESP 数据结构（Hash/List/Set/ZSet）的编码与底层读写。
//!
//! 设计（P2，单键整存整取）：
//! - 每个结构存一个 KV：键 = `<TAG><user_key>`，值 = TLV 序列化的整个结构体
//! - TAG 用控制字节 0x01-0x04（string 键空间不使用控制字节前缀——用户键以
//!   控制字节开头的边缘冲突 P2 接受，见 lib.rs 边界）
//! - 读-改-写整结构：ephemeral 全内存下 1K field 规模序列化 ~µs 级；
//!   大结构优化（逐 field 子键 + 前缀扫描）留 P3
//! - TTL 元键：`0x05<key>` → 8 字节 BE 毫秒绝对时间戳；惰性过期（读时查）

use pks_bitcask::bitcask::engine::PksEngine;
use std::collections::HashMap;

/// 结构类型标记字节（也是内部键前缀）
pub(crate) const TAG_HASH: u8 = 0x01;
pub(crate) const TAG_LIST: u8 = 0x02;
pub(crate) const TAG_SET: u8 = 0x03;
pub(crate) const TAG_ZSET: u8 = 0x04;
pub(crate) const TAG_TTL: u8 = 0x05;
/// BATCH-138：Stream 结构 tag（plan70 Phase A）。
pub(crate) const TAG_STREAM: u8 = 0x06;
/// BATCH-139：消费者组元数据键前缀（key = stream 名，值 = StreamGroups）
pub(crate) const TAG_SGROUP: u8 = 0x07;

/// 内部键构造：TAG + user_key
pub(crate) fn internal_key(tag: u8, key: &[u8]) -> Vec<u8> {
    let mut k = Vec::with_capacity(1 + key.len());
    k.push(tag);
    k.extend_from_slice(key);
    k
}

/// 用户键是否以保留控制字节开头（禁止——防伪造内部键）
pub(crate) fn is_reserved_key(key: &[u8]) -> bool {
    key.first().is_some_and(|b| (0x01..=0x07).contains(b))
}

// ============ TLV 编解码 ============

/// 读 u32（BE）
/// field/member 的引擎 key：`<TAG><user_key><RS><suffix><payload>`
fn member_key(tag: u8, key: &[u8], suffix: u8, member: &[u8]) -> Vec<u8> {
    let mut k = internal_key(tag, key);
    k.push(MEMBER_SEP);
    k.push(suffix);
    k.extend_from_slice(member);
    k
}

/// 崩溃契约②残留收敛（view 慢路径专用，计数器门控后才走到）：注册表
/// 重复 field/member 去重——首现序 + 末值胜。成员唯一性是结构语义，
/// 去重恒安全。正常路径（条目数==计数）不进此函数（对拍实测 HashSet
/// 无条件去重把干净态 ZRANGE 从 736K ops/s 压到 40K——计数门控是性能前提）。
fn dedup_pairs_keep_last(items: Vec<(Vec<u8>, Vec<u8>)>) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut pos: std::collections::HashMap<Vec<u8>, usize> =
        std::collections::HashMap::with_capacity(items.len());
    let mut out: Vec<(Vec<u8>, Vec<u8>)> = Vec::with_capacity(items.len());
    for (f, v) in items {
        match pos.entry(f.clone()) {
            std::collections::hash_map::Entry::Occupied(e) => out[*e.get()].1 = v,
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(out.len());
                out.push((f, v));
            }
        }
    }
    out
}

/// 同上，ZSet 形态：(score, member) 按 member 去重，末值（score）胜。
fn dedup_score_members_keep_last(items: Vec<(f64, Vec<u8>)>) -> Vec<(f64, Vec<u8>)> {
    let mut pos: std::collections::HashMap<Vec<u8>, usize> =
        std::collections::HashMap::with_capacity(items.len());
    let mut out: Vec<(f64, Vec<u8>)> = Vec::with_capacity(items.len());
    for (s, m) in items {
        match pos.entry(m.clone()) {
            std::collections::hash_map::Entry::Occupied(e) => out[*e.get()].0 = s,
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(out.len());
                out.push((s, m));
            }
        }
    }
    out
}

/// 结构读写 trait 面向 handlers 收口：读整结构 / 写整结构 / 结构存在性。
/// ns 随构造传入（A.19 SELECT 多库——结构键与主键同库隔离）
/// plan47 W3：pub(doc-hidden) 供 example 基准消费，非稳定 API。
/// 当前毫秒时间戳（Unix epoch）
pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}


// ===== 模块拆分（2026-09-26，自原 3417 行单文件按层拆出）=====
// TLV 编解码与 chunk 常量
mod codec;
mod chunking;
// ZSet 分片树（ZsetTree/TreeShard/peek）
mod zset_tree;
// PAX 表持久化通道
mod pax_persist;
pub use pax_persist::PAX_DIR_OVERRIDE;
// StructureIo：底层分片读写 + 各结构 IO 族（多 impl 块跨文件）
mod io_core;
mod hash_io;
mod io_registry;
mod zset_io;
mod key_ops;
// BATCH-138：Stream 结构存取（plan70 Phase A）
mod stream_io;
mod sgroup_io;

pub(crate) use codec::*;
pub(crate) use chunking::*;
pub(crate) use hash_io::*;
pub(crate) use io_core::*;
pub(crate) use io_registry::*;
pub(crate) use key_ops::*;
pub(crate) use stream_io::*;
pub(crate) use sgroup_io::*;
pub(crate) use pax_persist::*;
pub(crate) use zset_io::*;
pub(crate) use zset_tree::*;

// 定向公开出口：文件拆分（50bfddce）后 io_core/zset_tree 转私有模块，
// examples/l2_cold_bench.rs（plan56 L2 冷路径微基准）经此引用这三项；
// 其余内部项维持 pub(crate) 不外泄。
pub use io_core::StructureIo;
pub use zset_tree::zset_tree_drop_keep_pax_pub;
pub use zset_tree::zset_tree_invalidate_pub;

#[cfg(test)]
mod tests;
