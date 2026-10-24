//! BATCH-138：Stream 结构存取（plan70 Phase A）。
//!
//! # 编码与 ID（对齐 Redis 语义，可核验）
//!
//! entry = `(id: (ms, seq), fields: Vec<(Vec<u8>, Vec<u8>)>)`，按 id **严格
//! 递增**存储（XADD 追加语义的唯一形态——Redis Stream 不支持中间插入）。
//! ID 生成：`ms` 取当前毫秒；`seq` 规则（Redis 同款）——同毫秒内取上一条
//! `seq + 1`，新毫秒从 0 起；显式 ID 冲突（≤ 上一条）报
//! `ERR The ID specified in XADD is equal or smaller than the target stream top ID`。
//! `*` 全自动；`ms-*` 半自动（同 ms 取 seq+1，新 ms 取 0——Redis 语义）。
//!
//! # 存储
//!
//! 复用 shard 分片面（TAG_STREAM = 0x06 新 tag），entry 编解码在 codec.rs
//!（count + [id_ms(u64) id_seq(u64) n (len f len v)]*）。XDEL/XTRIM 惰性
//! 重写全量（与 list 同款策略——本实现量级下 O(N) 重写可接受，诚实边界：
//! 不做 Redis 的 radix-tree 节点级删除）。

use super::codec::{read_bytes, read_u32, write_bytes, write_u32};
use super::*;

/// 单条流事件：`(ms, seq)` 严格递增 + 字段对列表。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct StreamEntry {
    pub id_ms: u64,
    pub id_seq: u64,
    pub fields: Vec<(Vec<u8>, Vec<u8>)>,
}

impl StreamEntry {
    /// `"ms-seq"` 文本形（XADD 应答 / XRANGE 输出）。
    pub fn id_string(&self) -> String {
        format!("{}-{}", self.id_ms, self.id_seq)
    }

    /// 解析 `"ms-seq"` / `"ms-*"` / `"*"` 文本形。
    /// 返回 `(ms, seq)`；`*` 部分为 `None`。
    pub fn parse_id(s: &str) -> Option<(u64, Option<u64>)> {
        if s == "*" {
            return Some((0, None)); // 全自动标记：ms=0 + seq=None
        }
        let (ms_s, seq_s) = s.split_once('-')?;
        let ms: u64 = ms_s.parse().ok()?;
        if seq_s == "*" {
            Some((ms, None))
        } else {
            Some((ms, Some(seq_s.parse().ok()?)))
        }
    }
}

/// 当前毫秒（XADD id 生成用；独立 fn 便于测试注入）。
pub(crate) fn now_ms_u64() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// XADD 的 ID 生成/校验核心（纯函数，单测锚点）。
///
/// 输入：现有 entries（按 id 递增）、显式请求 `(ms, seq: Option)`、当前毫秒。
/// 追加规则（Redis 同款）：
/// - `seq = None`（`*` 或 `ms-*`）：同 ms 取 last.seq+1（`ms-*` 限定 ms 相同
///   才延续，新 ms 取 0）；全自动 `ms=0` 取当前毫秒；
/// - 显式 seq：必须 **严格大于** last（相等或更小 ⇒ None = 调用方报错）。
pub(crate) fn xadd_resolve_id(
    entries: &[StreamEntry],
    requested_ms: u64,
    requested_seq: Option<u64>,
    now_ms: u64,
) -> Option<(u64, u64)> {
    let last = entries.last();
    let (last_ms, last_seq) = last
        .map(|e| (e.id_ms, e.id_seq))
        .unwrap_or((0, 0));
    let _ = last_seq;
    match (requested_ms, requested_seq) {
        // 全自动 `*`：当前毫秒；同 last.ms ⇒ last.seq+1，新 ms ⇒ 0
        (0, None) => {
            let ms = now_ms.max(last_ms); // 时钟回拨兜底：不低于 last
            let seq = if ms == last_ms { last_ms_seq(entries) + 1 } else { 0 };
            Some((ms, seq))
        }
        // 半自动 `ms-*`：ms 必须 ≥ last.ms；同 ms 延续 seq+1，新 ms 取 0
        (ms, None) => {
            if ms < last_ms {
                return None;
            }
            let seq = if ms == last_ms { last_ms_seq(entries) + 1 } else { 0 };
            Some((ms, seq))
        }
        // 显式：严格递增（> last）
        (ms, Some(seq)) => {
            let (lms, lseq) = last.map(|e| (e.id_ms, e.id_seq)).unwrap_or((0, 0));
            // Redis：首条 ID 的 ms/seq 非零要求——ms==0 且 seq==0 拒绝
            if ms == 0 && seq == 0 {
                return None;
            }
            if (ms, seq) <= (lms, lseq) {
                return None;
            }
            Some((ms, seq))
        }
    }
}

/// 同毫秒内的最大 seq（尾条即最大——严格递增不变量）。
fn last_ms_seq(entries: &[StreamEntry]) -> u64 {
    match entries.last() {
        Some(e) => e.id_seq,
        None => 0,
    }
}

/// 解析 ID 边界参数：`-` = (0,0)、`+` = (u64::MAX, u64::MAX)、否则 `ms-seq`
///（seq 缺省：start 补 0、end 补 u64::MAX——Redis 同款）。
pub(crate) fn parse_bound(arg: &[u8], is_start: bool) -> Option<(u64, u64)> {
    match arg {
        b"-" => Some((0, 0)),
        b"+" => Some((u64::MAX, u64::MAX)),
        _ => {
            let s = String::from_utf8_lossy(arg);
            match s.split_once('-') {
                Some((ms_s, seq_s)) => {
                    let ms: u64 = ms_s.parse().ok()?;
                    let seq: u64 = seq_s.parse().ok()?;
                    Some((ms, seq))
                }
                None => {
                    let ms: u64 = s.parse().ok()?;
                    Some((ms, if is_start { 0 } else { u64::MAX }))
                }
            }
        }
    }
}

// ── StructureIo 存取（TAG_STREAM + shard 分片 + 计数器）──────────────

impl StructureIo<'_> {
    /// 整流加载（XADD 追加/读命令共用）。
    pub(crate) fn stream_load(&self, key: &[u8]) -> Vec<StreamEntry> {
        self.shard_load(TAG_STREAM, key, stream_decode)
            .unwrap_or_default()
    }

    /// 整流落库（追加/删除/裁剪统一走全量重写；空 ⇒ 删键 + 清计数器）。
    pub(crate) fn stream_store(&self, key: &[u8], entries: &[StreamEntry]) -> Result<(), String> {
        let r = if entries.is_empty() {
            self.shard_remove(TAG_STREAM, key)
        } else {
            self.shard_store(TAG_STREAM, key, entries, stream_encode)
        };
        if r.is_err() {
            return r;
        }
        if entries.is_empty() {
            self.clear_counter(TAG_STREAM, key);
        } else {
            self.counter_set(TAG_STREAM, key, entries.len() as u64)?;
        }
        Ok(())
    }

    /// MKSTREAM 语义：确保空流键存在（0 条 entry 的头键——exists()=true，
    /// stream_len=0）。区别于 store(&[])：那是删键。
    pub(crate) fn stream_ensure_empty(&self, key: &[u8]) -> Result<(), String> {
        if self.exists(TAG_STREAM, key) {
            return Ok(());
        }
        self.shard_store(TAG_STREAM, key, &[], stream_encode)
    }

    pub(crate) fn stream_len(&self, key: &[u8]) -> u64 {
        self.counter_get(TAG_STREAM, key)
    }
}

// ── 编解码（codec.rs 同款风格：count + 定长头 + len-prefixed 体）──────

pub(crate) fn write_u64_be(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_be_bytes());
}

pub(crate) fn read_u64_be(buf: &[u8], pos: &mut usize) -> Option<u64> {
    if *pos + 8 > buf.len() {
        return None;
    }
    let v = u64::from_be_bytes(buf[*pos..*pos + 8].try_into().unwrap());
    *pos += 8;
    Some(v)
}

pub(crate) fn stream_encode(entries: &[StreamEntry]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + entries.len() * 24);
    write_u32(&mut out, entries.len() as u32);
    for e in entries {
        write_u64_be(&mut out, e.id_ms);
        write_u64_be(&mut out, e.id_seq);
        write_u32(&mut out, e.fields.len() as u32);
        for (f, v) in &e.fields {
            write_bytes(&mut out, f);
            write_bytes(&mut out, v);
        }
    }
    out
}

pub(crate) fn stream_decode(buf: &[u8]) -> Option<Vec<StreamEntry>> {
    let mut pos = 0;
    let count = read_u32(buf, &mut pos)? as usize;
    let mut out = Vec::with_capacity(count.min(1024));
    for _ in 0..count {
        let id_ms = read_u64_be(buf, &mut pos)?;
        let id_seq = read_u64_be(buf, &mut pos)?;
        let n = read_u32(buf, &mut pos)? as usize;
        let mut fields = Vec::with_capacity(n.min(64));
        for _ in 0..n {
            let f = read_bytes(buf, &mut pos)?;
            let v = read_bytes(buf, &mut pos)?;
            fields.push((f, v));
        }
        out.push(StreamEntry { id_ms, id_seq, fields });
    }
    Some(out)
}
