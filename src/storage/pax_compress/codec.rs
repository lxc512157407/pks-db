//! 列级数据序列化与反序列化
//!
//! 将 ColumnBlock 序列化为紧凑二进制格式，用于压缩前后。
//! 布局：[tag:1][data...] 紧凑二进制
//!   - Null: [0x00]
//!   - Int64: [0x01][8 bytes LE]
//!   - Float64: [0x02][8 bytes LE]
//!   - String: [0x03][len:4][bytes]
//!   - Bool: [0x04][1 byte]

use crate::storage::columnar_store::{ColumnBlock, ColumnValue};
use std::io;

/// 将 ColumnBlock 序列化为字节（用于压缩前）
pub fn serialize_column(column: &ColumnBlock) -> Vec<u8> {
    let estimated_size = column.data.len() * 12;
    let mut buf = Vec::with_capacity(estimated_size);

    for cv in &column.data {
        match cv {
            ColumnValue::Null => buf.push(0x00),
            ColumnValue::Int64(v) => {
                buf.push(0x01);
                buf.extend_from_slice(&v.to_le_bytes());
            }
            ColumnValue::Float64(v) => {
                buf.push(0x02);
                buf.extend_from_slice(&v.to_le_bytes());
            }
            ColumnValue::String(s) => {
                buf.push(0x03);
                let sb = s.as_bytes();
                // B77: 使用 u32 存储字符串长度，避免 >65535 字节截断
                let len = sb.len() as u32;
                buf.extend_from_slice(&len.to_le_bytes());
                buf.extend_from_slice(sb);
            }
            ColumnValue::Bool(b) => {
                buf.push(0x04);
                buf.push(if *b { 1 } else { 0 });
            }
        }
    }

    buf
}

/// 从字节反序列化 ColumnValue Vec
pub fn deserialize_column(data: &[u8]) -> io::Result<Vec<ColumnValue>> {
    let mut values = Vec::new();
    let mut pos = 0;

    while pos < data.len() {
        let tag = data[pos];
        pos += 1;

        match tag {
            0x00 => values.push(ColumnValue::Null),
            0x01 => {
                if pos + 8 > data.len() {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Int64"));
                }
                let v = i64::from_le_bytes(data[pos..pos + 8].try_into().unwrap());
                values.push(ColumnValue::Int64(v));
                pos += 8;
            }
            0x02 => {
                if pos + 8 > data.len() {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Float64"));
                }
                let v = f64::from_le_bytes(data[pos..pos + 8].try_into().unwrap());
                values.push(ColumnValue::Float64(v));
                pos += 8;
            }
            0x03 => {
                // B77: 读取 u32 长度（4 字节），支持 >65535 字节的字符串
                if pos + 4 > data.len() {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "String len"));
                }
                let len = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
                pos += 4;
                if pos + len > data.len() {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "String data"));
                }
                let s = String::from_utf8_lossy(&data[pos..pos + len]).to_string();
                values.push(ColumnValue::String(s));
                pos += len;
            }
            0x04 => {
                if pos >= data.len() {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Bool"));
                }
                values.push(ColumnValue::Bool(data[pos] != 0));
                pos += 1;
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Unknown column value tag: {}", tag),
                ));
            }
        }
    }

    Ok(values)
}
