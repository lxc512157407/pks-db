//! PaxBackend WAL entry 编解码（纯二进制，零 JSON 序列化）
//!
//! ## 背景
//!
//! 此模块是原 `pax_wal` 模块的编解码部分，在删除 `PaxWalManager`（引擎层 WAL
//! 管理器）后保留为纯编解码工具。
//!
//! **架构变化**：原 `PaxWalManager` 是 `GroupCommitWal` 之上的薄包装层，自身不做
//! 攒批（攒批由 `GroupCommitWal` 的 1ms 窗口完成，可配 `max_batch_wait`）。它只做 `PaxWalOp → WalEntry`
//! 的编码转换。删除后，`PaxBackend` 直接持有 `Option<Arc<GroupCommitWal>>`，DML 路径
//! 用此模块的编解码函数构造 `WalEntry` 后直接调 `GroupCommitWal::write()`。
//!
//! 单机模式和分布式模式走同一套 WAL 逻辑：入口处 `GroupCommitWal` 统一攒批 + fsync。
//!
//! ## 编码格式
//!
//! ```text
//! PaxWalEntry:
//!   [table_len:u16][table_bytes][key:i64 LE][op_tag:u8][op_data...]
//! PaxWalOp::Insert/Update:
//!   [tag:0x01/0x02][num_fields:u16]([name_len:u16][name_bytes][value_tag+value_data]...)
//! PaxWalOp::Delete:
//!   [tag:0x03]
//! Value 编码:
//!   Null→[0x00] Bool→[0x01][0|1] I64→[0x02][8B] F64→[0x03][8B]
//!   String→[0x04][len:u32][bytes] Array→[0x05][len:u32][json_bytes] Object→[0x06][len:u32][json_bytes]
//! ```

use std::collections::HashMap;
use std::io;

use pks_common::binary_codec::decoding::decode_value_from_bytes;
use pks_common::value::CompactValue;

// ─── 操作标签 ───────────────────────────────────────────────────
pub const OP_INSERT: u8 = 0x01;
pub const OP_UPDATE: u8 = 0x02;
pub const OP_DELETE: u8 = 0x03;

// ─── 值类型标签 ─────────────────────────────────────────────────
const TAG_NULL: u8 = 0x00;
const TAG_BOOL: u8 = 0x01;
const TAG_I64: u8 = 0x02;
const TAG_F64: u8 = 0x03;
const TAG_STRING: u8 = 0x04;
// H110 修复：Array/Object 专用 tag，避免字符串启发式误解析。
const TAG_ARRAY: u8 = 0x05;
const TAG_OBJECT: u8 = 0x06;
// BATCH-42-🟠-3：Array/Object 二进制化——**复用 pks-common binary_codec 现成的
// Json 递归编码**（`encode_value_to_bytes(&CompactValue::Json(v))`，含
// MAX_RECURSION_DEPTH 防递归爆栈 + decode 侧 count 防 OOM 校验），不重复造轮子。
// 帧格式：[0x07][payload_len:u32][binary_codec Json 编码产物（自带 0x06/0x07 tag）]。
// 写侧全走 0x07；读侧保留 0x05/0x06 旧 JSON 体解析（磁盘上可能有旧 WAL 帧，
// 崩溃恢复必须可读）。语义差异注意：旧 0x05/0x06 时代 1 与 1.0 经 JSON 文本归一，
// 新 payload 保 Number 原始形态（i64/f64 分 tag）——严格更保真。
const TAG_JSON_BIN: u8 = 0x07;

/// WAL 操作条目（对应一条 `WalEntry.data` 的解码结果）
#[derive(Debug, Clone)]
pub struct PaxWalEntry {
    pub table: String,
    pub key: i64,
    pub op: PaxWalOp,
}

/// WAL 操作类型
///
/// - `Insert`/`Update` 携带完整字段名+值的 HashMap（支持部分列更新）
/// - `Delete` 无负载
#[derive(Debug, Clone)]
pub enum PaxWalOp {
    Insert(HashMap<String, serde_json::Value>),
    Update(HashMap<String, serde_json::Value>),
    Delete,
}

impl PaxWalEntry {
    /// 编码为二进制（存入 `WalEntry.data`）
    pub fn encode(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(128);
        let tb = self.table.as_bytes();
        buf.extend_from_slice(&(tb.len() as u16).to_le_bytes());
        buf.extend_from_slice(tb);
        buf.extend_from_slice(&self.key.to_le_bytes());
        match &self.op {
            PaxWalOp::Insert(f) => {
                buf.push(OP_INSERT);
                encode_fields(&mut buf, f);
            }
            PaxWalOp::Update(f) => {
                buf.push(OP_UPDATE);
                encode_fields(&mut buf, f);
            }
            PaxWalOp::Delete => buf.push(OP_DELETE),
        }
        buf
    }

    /// 从二进制解码（读 `WalEntry.data` 时调用）
    pub fn decode(data: &[u8]) -> io::Result<Self> {
        let mut pos = 0;
        if data.len() < 2 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "tlen"));
        }
        let tlen = match data[pos..pos + 2].try_into() {
            Ok(b) => u16::from_le_bytes(b) as usize,
            Err(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "tlen try_into",
                ));
            }
        };
        pos += 2;
        if pos + tlen > data.len() {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "tbl"));
        }
        let table = String::from_utf8_lossy(&data[pos..pos + tlen]).to_string();
        pos += tlen;
        if pos + 8 > data.len() {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "key"));
        }
        let key = match data[pos..pos + 8].try_into() {
            Ok(b) => i64::from_le_bytes(b),
            Err(_) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "key try_into")),
        };
        pos += 8;
        if pos >= data.len() {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "op"));
        }
        let op_tag = data[pos];
        pos += 1;
        let op = match op_tag {
            OP_INSERT => PaxWalOp::Insert(decode_fields(data, &mut pos)?),
            OP_UPDATE => PaxWalOp::Update(decode_fields(data, &mut pos)?),
            OP_DELETE => PaxWalOp::Delete,
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("bad op {}", op_tag),
                ));
            }
        };
        Ok(PaxWalEntry { table, key, op })
    }
}

// ─── 字段编解码 ─────────────────────────────────────────────────

// ===== 模块拆分（2026-09-26，自原 889 行单文件按层拆出）=====
// entries/ops/tag 常量与 PaxWalEntry impl（encode/decode 编排）
// 值编码族（encode_value/decode_value/encode_fields/decode_fields）
mod value_codec;

pub(crate) use value_codec::*;

#[cfg(test)]
mod wal_codec_deep_tests;
