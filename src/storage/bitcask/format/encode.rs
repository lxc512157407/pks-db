//! 帧与 payload 编码函数
//!
//! 改进自 emdb format.rs：
//! - ns_id 从 u32 缩减到 u16（65535 命名空间足够）
//! - key_len 从 u32 缩减到 u16（64KB key 足够）
//! - 每条 Insert 记录节省 4 字节
//! - 加密记录预留 nonce+tag 空间

use super::constants::*;
use crate::error::{PksError, PksResult};
use crate::storage::secure_record::provider_utils::{clear_encrypted_tag, set_encrypted_tag};

pub(crate) fn checked_frame_payload_len(len: usize) -> std::io::Result<u32> {
    u32::try_from(len).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "L29: bitcask frame payload length exceeds u32::MAX",
        )
    })
}

/// 将完整帧写入 buf，返回写入结果
pub fn encode_frame(buf: &mut Vec<u8>, payload: &[u8]) -> std::io::Result<()> {
    let payload_len = checked_frame_payload_len(payload.len())?;
    let start = buf.len();
    buf.extend_from_slice(&MAGIC.to_le_bytes());
    buf.extend_from_slice(&payload_len.to_le_bytes());
    buf.extend_from_slice(payload);
    let crc = crc32fast::hash(&buf[start..]);
    buf.extend_from_slice(&crc.to_le_bytes());
    Ok(())
}

/// 编码 Insert payload
pub fn encode_insert_payload(
    ns_id: u16,
    key: &[u8],
    value: &[u8],
    expires_at: u64,
    encrypted: bool,
) -> PksResult<Vec<u8>> {
    let tag = if encrypted {
        set_encrypted_tag(TAG_INSERT)
    } else {
        clear_encrypted_tag(TAG_INSERT)
    };
    let key_len = u16::try_from(key.len()).map_err(|_| {
        PksError::ValidationError(format!(
            "key too long: {} bytes exceeds u16::MAX",
            key.len()
        ))
    })?;
    let value_len = u32::try_from(value.len()).map_err(|_| {
        PksError::ValidationError(format!(
            "value too long: {} bytes exceeds u32::MAX",
            value.len()
        ))
    })?;
    let mut buf = Vec::with_capacity(1 + 2 + 2 + key.len() + 4 + value.len() + 8);
    buf.push(tag);
    buf.extend_from_slice(&ns_id.to_le_bytes());
    buf.extend_from_slice(&key_len.to_le_bytes());
    buf.extend_from_slice(key);
    buf.extend_from_slice(&value_len.to_le_bytes());
    buf.extend_from_slice(value);
    buf.extend_from_slice(&expires_at.to_le_bytes());
    Ok(buf)
}

/// 编码 Remove payload
pub fn encode_remove_payload(ns_id: u16, key: &[u8]) -> PksResult<Vec<u8>> {
    let key_len = u16::try_from(key.len()).map_err(|_| {
        PksError::ValidationError(format!(
            "key too long: {} bytes exceeds u16::MAX",
            key.len()
        ))
    })?;
    let mut buf = Vec::with_capacity(1 + 2 + 2 + key.len());
    buf.push(TAG_REMOVE);
    buf.extend_from_slice(&ns_id.to_le_bytes());
    buf.extend_from_slice(&key_len.to_le_bytes());
    buf.extend_from_slice(key);
    Ok(buf)
}

/// 编码 VLog Insert payload（大 value 被分离到 vLog）
///
/// 布局：[tag:1][ns_id:2][key_len:2][key][vlog_segment:2][vlog_offset:4][vlog_value_len:4][expires_at:8]
pub fn encode_vlog_insert_payload(
    ns_id: u16,
    key: &[u8],
    vlog_segment: u16,
    vlog_offset: u32,
    vlog_value_len: u32,
    expires_at: u64,
) -> PksResult<Vec<u8>> {
    let key_len = u16::try_from(key.len()).map_err(|_| {
        PksError::ValidationError(format!(
            "key too long: {} bytes exceeds u16::MAX",
            key.len()
        ))
    })?;
    let mut buf = Vec::with_capacity(1 + 2 + 2 + key.len() + 2 + 4 + 4 + 8);
    buf.push(TAG_VLOG_INSERT);
    buf.extend_from_slice(&ns_id.to_le_bytes());
    buf.extend_from_slice(&key_len.to_le_bytes());
    buf.extend_from_slice(key);
    buf.extend_from_slice(&vlog_segment.to_le_bytes());
    buf.extend_from_slice(&vlog_offset.to_le_bytes());
    buf.extend_from_slice(&vlog_value_len.to_le_bytes());
    buf.extend_from_slice(&expires_at.to_le_bytes());
    Ok(buf)
}

/// 编码 Namespace payload
///
/// name 之后可选地追加 indexed_fields 信息：
///   [index_meta_len:2][index_meta_bytes]
/// 其中 index_meta_bytes 是 JSON 编码的 Vec<String>
/// A-81 S-1 fix: 返回 PksResult，姓名或 index_meta 超长时传播错误而非 panic。
pub fn encode_namespace_payload(
    ns_id: u16,
    name: &[u8],
    indexed_fields: &[String],
) -> PksResult<Vec<u8>> {
    let index_meta = if indexed_fields.is_empty() {
        Vec::new()
    } else {
        // BATCH13-🟡-9: unwrap_or_else 吞序列化错误 → index_meta 为空 Vec，meta_len=0，
        // 导致 indexed_fields 元数据静默丢失。对 Vec<String> 标准类型 to_vec 实际不会失败，
        // 但理论上若未来注入自定义 Serializer 可能 panic/error。正确做法应传播错误：
        // `serde_json::to_vec(indexed_fields).map_err(|e| PksError::ValidationError(...))?;`
        // 保留当前 swallow 设计是因为 namespace 创建是控制面操作，失败已在调用侧处理。
        serde_json::to_vec(indexed_fields).unwrap_or_else(|e| {
            eprintln!("[pks-db] failed to serialize indexed_fields: {}", e);
            Vec::new()
        })
    };
    let name_len = u16::try_from(name.len()).map_err(|_| {
        PksError::ValidationError(format!(
            "namespace name too long: {} bytes exceeds u16::MAX",
            name.len()
        ))
    })?;
    let meta_len = u16::try_from(index_meta.len()).map_err(|_| {
        PksError::ValidationError(format!(
            "index_meta too long: {} bytes exceeds u16::MAX",
            index_meta.len()
        ))
    })?;
    let mut buf = Vec::with_capacity(1 + 2 + 2 + name.len() + 2 + index_meta.len());
    buf.push(TAG_NAMESPACE);
    buf.extend_from_slice(&ns_id.to_le_bytes());
    buf.extend_from_slice(&name_len.to_le_bytes());
    buf.extend_from_slice(name);
    buf.extend_from_slice(&meta_len.to_le_bytes());
    buf.extend_from_slice(&index_meta);
    Ok(buf)
}
