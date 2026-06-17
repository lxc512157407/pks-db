//! PAX WAL 二进制编解码
//!
//! 纯二进制编码格式（零 JSON 序列化）：
//!   PaxWalEntry:
//!     [table_len:u16][table_bytes][key:i64][op_tag:u8][op_data...]
//!   PaxWalOp::Insert/Update:
//!     [tag:0x01/0x02][num_fields:u16]([name_len:u16][name_bytes][value_tag+value_data]...)
//!   PaxWalOp::Delete:
//!     [tag:0x03]
//!   Value 编码:
//!     Null→[0x00] Bool→[0x01][0|1] I64→[0x02][8B] F64→[0x03][8B] String→[0x04][len:u16][bytes]

use std::collections::HashMap;
use std::io;

// ========================================================================
// 二进制编解码常量与辅助函数
// ========================================================================

const TAG_NULL: u8 = 0x00;
const TAG_BOOL: u8 = 0x01;
const TAG_I64: u8 = 0x02;
const TAG_F64: u8 = 0x03;
const TAG_STRING: u8 = 0x04;
pub const OP_INSERT: u8 = 0x01;
pub const OP_UPDATE: u8 = 0x02;
pub const OP_DELETE: u8 = 0x03;

pub fn encode_value(buf: &mut Vec<u8>, v: &serde_json::Value) {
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
            // B77: 使用 u32 存储字符串长度，避免 >65535 字节截断
            buf.extend_from_slice(&(sb.len() as u32).to_le_bytes());
            buf.extend_from_slice(sb);
        }
        other => {
            buf.push(TAG_STRING);
            let json_str = other.to_string();
            let jb = json_str.as_bytes();
            // B77: 使用 u32 存储字符串长度
            buf.extend_from_slice(&(jb.len() as u32).to_le_bytes());
            buf.extend_from_slice(jb);
        }
    }
}

pub fn decode_value(data: &[u8], pos: &mut usize) -> io::Result<serde_json::Value> {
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
            let v = i64::from_le_bytes(data[*pos..*pos + 8].try_into().unwrap());
            *pos += 8;
            Ok(serde_json::Value::Number(v.into()))
        }
        TAG_F64 => {
            if *pos + 8 > data.len() {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "f64"));
            }
            let v = f64::from_le_bytes(data[*pos..*pos + 8].try_into().unwrap());
            *pos += 8;
            Ok(serde_json::Number::from_f64(v)
                .map(serde_json::Value::Number)
                .unwrap_or(serde_json::Value::Null))
        }
        TAG_STRING => {
            // B77: 使用 u32 存储字符串长度，与编码端一致
            if *pos + 4 > data.len() {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "len"));
            }
            let len = u32::from_le_bytes(data[*pos..*pos + 4].try_into().unwrap()) as usize;
            *pos += 4;
            if *pos + len > data.len() {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "str"));
            }
            let s = String::from_utf8_lossy(&data[*pos..*pos + len]).to_string();
            *pos += len;
            if s.starts_with('{') || s.starts_with('[') {
                if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&s) {
                    return Ok(parsed);
                }
            }
            Ok(serde_json::Value::String(s))
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("bad tag {}", tag),
        )),
    }
}

pub fn encode_fields(buf: &mut Vec<u8>, fields: &HashMap<String, serde_json::Value>) {
    buf.extend_from_slice(&(fields.len() as u16).to_le_bytes());
    for (name, value) in fields {
        let nb = name.as_bytes();
        buf.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        buf.extend_from_slice(nb);
        encode_value(buf, value);
    }
}

pub fn decode_fields(
    data: &[u8],
    pos: &mut usize,
) -> io::Result<HashMap<String, serde_json::Value>> {
    if *pos + 2 > data.len() {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "nfields"));
    }
    let num = u16::from_le_bytes(data[*pos..*pos + 2].try_into().unwrap()) as usize;
    *pos += 2;
    let mut fields = HashMap::with_capacity(num);
    for _ in 0..num {
        if *pos + 2 > data.len() {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "nlen"));
        }
        let nlen = u16::from_le_bytes(data[*pos..*pos + 2].try_into().unwrap()) as usize;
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
