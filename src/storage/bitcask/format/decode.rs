//! 记录类型定义与 payload 解码
//!
//! 从 payload 切片解码出 Record 枚举，
//! 包含底层字节读取辅助函数。

use std::io;

use super::constants::*;

// ── 记录类型 ────────────────────────────────────────────────────────────

/// 记录类型
#[derive(Debug, Clone)]
pub enum Record<'a> {
    Insert {
        ns_id: u16,
        key: &'a [u8],
        value: &'a [u8],
        expires_at: u64,
        encrypted: bool,
    },
    /// VLog 分离 Insert：大 value 存在 vLog segment 中
    VLogInsert {
        ns_id: u16,
        key: &'a [u8],
        vlog_segment: u16,
        vlog_offset: u32,
        vlog_value_len: u32,
        expires_at: u64,
    },
    Remove {
        ns_id: u16,
        key: &'a [u8],
    },
    Namespace {
        ns_id: u16,
        name: &'a [u8],
        indexed_fields: Vec<String>,
    },
}

// ── 解码 ────────────────────────────────────────────────────────────────

/// 从 payload 切片解码一条记录
pub fn decode_record(payload: &[u8]) -> io::Result<Record<'_>> {
    if payload.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "empty payload"));
    }
    let tag = payload[0];
    let encrypted = crate::storage::secure_record::provider_utils::is_encrypted(tag);
    let record_type = crate::storage::secure_record::provider_utils::clear_encrypted_tag(tag);
    let mut pos = 1;

    match record_type {
        TAG_INSERT => {
            let ns_id = read_u16(payload, &mut pos)?;
            let key_len = read_u16(payload, &mut pos)? as usize;
            let key = read_bytes(payload, &mut pos, key_len)?;
            let value_len = read_u32(payload, &mut pos)? as usize;
            let value = read_bytes(payload, &mut pos, value_len)?;
            let expires_at = read_u64(payload, &mut pos)?;
            Ok(Record::Insert {
                ns_id,
                key,
                value,
                expires_at,
                encrypted,
            })
        }
        TAG_REMOVE => {
            let ns_id = read_u16(payload, &mut pos)?;
            let key_len = read_u16(payload, &mut pos)? as usize;
            let key = read_bytes(payload, &mut pos, key_len)?;
            Ok(Record::Remove { ns_id, key })
        }
        TAG_VLOG_INSERT => {
            let ns_id = read_u16(payload, &mut pos)?;
            let key_len = read_u16(payload, &mut pos)? as usize;
            let key = read_bytes(payload, &mut pos, key_len)?;
            let vlog_segment = read_u16(payload, &mut pos)?;
            let vlog_offset = read_u32(payload, &mut pos)?;
            let vlog_value_len = read_u32(payload, &mut pos)?;
            let expires_at = read_u64(payload, &mut pos)?;
            Ok(Record::VLogInsert {
                ns_id,
                key,
                vlog_segment,
                vlog_offset,
                vlog_value_len,
                expires_at,
            })
        }
        TAG_NAMESPACE => {
            let ns_id = read_u16(payload, &mut pos)?;
            let name_len = read_u16(payload, &mut pos)? as usize;
            let name = read_bytes(payload, &mut pos, name_len)?;
            let indexed_fields = if pos + 2 <= payload.len() {
                let meta_len = read_u16(payload, &mut pos)? as usize;
                if meta_len > 0 && pos + meta_len <= payload.len() {
                    serde_json::from_slice(&payload[pos..pos + meta_len]).unwrap_or_else(|e| {
                        eprintln!("[pks-db] failed to deserialize indexed_fields: {}", e);
                        Vec::new()
                    })
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            };
            Ok(Record::Namespace {
                ns_id,
                name,
                indexed_fields,
            })
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unknown tag: {:#x}", record_type),
        )),
    }
}

// ── 辅助读取函数 ────────────────────────────────────────────────────────

#[inline]
fn read_u16(buf: &[u8], pos: &mut usize) -> io::Result<u16> {
    if *pos + 2 > buf.len() {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "u16"));
    }
    let v = u16::from_le_bytes([buf[*pos], buf[*pos + 1]]);
    *pos += 2;
    Ok(v)
}

#[inline]
fn read_u32(buf: &[u8], pos: &mut usize) -> io::Result<u32> {
    if *pos + 4 > buf.len() {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "u32"));
    }
    let v = u32::from_le_bytes([buf[*pos], buf[*pos + 1], buf[*pos + 2], buf[*pos + 3]]);
    *pos += 4;
    Ok(v)
}

#[inline]
fn read_u64(buf: &[u8], pos: &mut usize) -> io::Result<u64> {
    if *pos + 8 > buf.len() {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "u64"));
    }
    let v = u64::from_le_bytes([
        buf[*pos],
        buf[*pos + 1],
        buf[*pos + 2],
        buf[*pos + 3],
        buf[*pos + 4],
        buf[*pos + 5],
        buf[*pos + 6],
        buf[*pos + 7],
    ]);
    *pos += 8;
    Ok(v)
}

#[inline]
fn read_bytes<'a>(buf: &'a [u8], pos: &mut usize, len: usize) -> io::Result<&'a [u8]> {
    if *pos + len > buf.len() {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            format!("bytes len={}", len),
        ));
    }
    let slice = &buf[*pos..*pos + len];
    *pos += len;
    Ok(slice)
}
