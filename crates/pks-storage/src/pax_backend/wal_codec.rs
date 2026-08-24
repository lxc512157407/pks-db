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

fn encode_fields(buf: &mut Vec<u8>, fields: &HashMap<String, serde_json::Value>) {
    // STORAGE-009 修复：字段数超过 u16::MAX 会静默截断导致后续 name/value 偏移错位。
    if fields.len() > u16::MAX as usize {
        tracing::error!(
            field_count = fields.len(),
            "field count {} exceeds u16::MAX (65535); only the first 65535 fields are encoded (STORAGE-009)",
            fields.len()
        );
    }
    let count = fields.len().min(u16::MAX as usize);
    buf.extend_from_slice(&(count as u16).to_le_bytes());
    for (name, value) in fields.iter().take(count) {
        let nb = name.as_bytes();
        buf.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        buf.extend_from_slice(nb);
        encode_value(buf, value);
    }
}

fn decode_fields(data: &[u8], pos: &mut usize) -> io::Result<HashMap<String, serde_json::Value>> {
    if *pos + 2 > data.len() {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "nfields"));
    }
    let num = u16::from_le_bytes([data[*pos], data[*pos + 1]]) as usize;
    *pos += 2;
    let mut fields = HashMap::with_capacity(num);
    for _ in 0..num {
        if *pos + 2 > data.len() {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "nlen"));
        }
        let nlen = u16::from_le_bytes([data[*pos], data[*pos + 1]]) as usize;
        *pos += 2;
        if *pos + nlen > data.len() {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "name"));
        }
        let name = String::from_utf8_lossy(&data[*pos..*pos + nlen]).to_string();
        *pos += nlen;
        let value = decode_value(data, pos)?;
        fields.insert(name, value);
    }
    Ok(fields)
}

fn encode_value(buf: &mut Vec<u8>, v: &serde_json::Value) {
    match v {
        serde_json::Value::Null => buf.push(TAG_NULL),
        serde_json::Value::Bool(b) => {
            buf.push(TAG_BOOL);
            buf.push(if *b { 1 } else { 0 });
        }
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                buf.push(TAG_I64);
                buf.extend_from_slice(&i.to_le_bytes());
            } else if let Some(f) = n.as_f64() {
                buf.push(TAG_F64);
                buf.extend_from_slice(&f.to_le_bytes());
            } else {
                buf.push(TAG_NULL);
            }
        }
        serde_json::Value::String(s) => {
            buf.push(TAG_STRING);
            let sb = s.as_bytes();
            // B77: u32 存储字符串长度，避免 >65535 字节截断
            buf.extend_from_slice(&(sb.len() as u32).to_le_bytes());
            buf.extend_from_slice(sb);
        }
        // H110 修复：Array/Object 专用 tag，编码为 JSON 字符串体。
        array_or_object => {
            let tag = match array_or_object {
                serde_json::Value::Array(_) => TAG_ARRAY,
                _ => TAG_OBJECT,
            };
            buf.push(tag);
            let json_str = array_or_object.to_string();
            let jb = json_str.as_bytes();
            buf.extend_from_slice(&(jb.len() as u32).to_le_bytes());
            buf.extend_from_slice(jb);
        }
    }
}

fn decode_value(data: &[u8], pos: &mut usize) -> io::Result<serde_json::Value> {
    if *pos >= data.len() {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "tag"));
    }
    let tag = data[*pos];
    *pos += 1;
    match tag {
        TAG_NULL => Ok(serde_json::Value::Null),
        TAG_BOOL => {
            if *pos >= data.len() {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "bool"));
            }
            let b = data[*pos] != 0;
            *pos += 1;
            Ok(serde_json::Value::Bool(b))
        }
        TAG_I64 => {
            if *pos + 8 > data.len() {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "i64"));
            }
            let v = i64::from_le_bytes([
                data[*pos],
                data[*pos + 1],
                data[*pos + 2],
                data[*pos + 3],
                data[*pos + 4],
                data[*pos + 5],
                data[*pos + 6],
                data[*pos + 7],
            ]);
            *pos += 8;
            Ok(serde_json::Value::Number(v.into()))
        }
        TAG_F64 => {
            if *pos + 8 > data.len() {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "f64"));
            }
            let v = f64::from_le_bytes([
                data[*pos],
                data[*pos + 1],
                data[*pos + 2],
                data[*pos + 3],
                data[*pos + 4],
                data[*pos + 5],
                data[*pos + 6],
                data[*pos + 7],
            ]);
            *pos += 8;
            Ok(serde_json::Number::from_f64(v)
                .map(serde_json::Value::Number)
                .unwrap_or(serde_json::Value::Null))
        }
        TAG_STRING => {
            if *pos + 4 > data.len() {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "len"));
            }
            let len =
                u32::from_le_bytes([data[*pos], data[*pos + 1], data[*pos + 2], data[*pos + 3]])
                    as usize;
            *pos += 4;
            if *pos + len > data.len() {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "str"));
            }
            let s = String::from_utf8_lossy(&data[*pos..*pos + len]).to_string();
            *pos += len;
            Ok(serde_json::Value::String(s))
        }
        TAG_ARRAY | TAG_OBJECT => {
            if *pos + 4 > data.len() {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "len"));
            }
            let len =
                u32::from_le_bytes([data[*pos], data[*pos + 1], data[*pos + 2], data[*pos + 3]])
                    as usize;
            *pos += 4;
            if *pos + len > data.len() {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "json"));
            }
            let s = std::str::from_utf8(&data[*pos..*pos + len])
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "json utf8"))?;
            *pos += len;
            serde_json::from_str::<serde_json::Value>(s).map_err(|e| {
                io::Error::new(io::ErrorKind::InvalidData, format!("json decode: {e}"))
            })
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("bad tag {}", tag),
        )),
    }
}
