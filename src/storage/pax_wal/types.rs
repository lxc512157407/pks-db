//! PAX WAL 数据类型定义
//!
//! 包含 PaxWalEntry、PaxWalOp、ChangeNotification 和 ChangeSubscriber trait。

use super::codec::{OP_DELETE, OP_INSERT, OP_UPDATE, decode_fields, encode_fields};
use std::collections::HashMap;
use std::io;

/// WAL 操作条目
#[derive(Debug, Clone)]
pub struct PaxWalEntry {
    pub table: String,
    pub key: i64,
    pub op: PaxWalOp,
}

/// WAL 操作类型
#[derive(Debug, Clone)]
pub enum PaxWalOp {
    Insert(HashMap<String, serde_json::Value>),
    Update(HashMap<String, serde_json::Value>),
    Delete,
}

impl PaxWalEntry {
    /// 编码为二进制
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

    /// 从二进制解码
    pub fn decode(data: &[u8]) -> io::Result<Self> {
        let mut pos = 0;
        if data.len() < 2 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "tlen"));
        }
        // BugHunt-R2 FIX (BUG-20): 使用 try_into 的安全版本，避免 unwrap() panic
        let tlen = u16::from_le_bytes(data[pos..pos + 2].try_into().unwrap_or([0u8; 2])) as usize;
        pos += 2;
        if pos + tlen > data.len() {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "tbl"));
        }
        let table = String::from_utf8_lossy(&data[pos..pos + tlen]).to_string();
        pos += tlen;
        if pos + 8 > data.len() {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "key"));
        }
        // BugHunt-R2 FIX (BUG-20): 同上
        let key = i64::from_le_bytes(data[pos..pos + 8].try_into().unwrap_or([0u8; 8]));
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

/// 变更通知事件
#[derive(Debug, Clone)]
pub struct ChangeNotification {
    pub table: String,
    pub key: i64,
    pub op: PaxWalOp,
    pub lsn: u64,
}

/// 变更订阅者 trait
pub trait ChangeSubscriber: Send + Sync {
    fn on_change(&self, event: &ChangeNotification);
}
