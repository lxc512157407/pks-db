/// 帧格式与记录编解码
///
/// 改进自 emdb format.rs：
/// - ns_id 从 u32 缩减到 u16（65535 命名空间足够）
/// - key_len 从 u32 缩减到 u16（64KB key 足够）
/// - 每条 Insert 记录节省 4 字节
/// - 加密记录预留 nonce+tag 空间
///
/// 帧布局：
///   [magic:4][payload_len:4][payload:N][crc32:4]
///   总开销 = 12 字节/帧
///
/// Payload 布局（按 tag）：
///   Insert:    [tag:1][ns_id:2][key_len:2][key][value_len:4][value][expires_at:8]
///   Remove:    [tag:1][ns_id:2][key_len:2][key]
///   Namespace: [tag:1][ns_id:2][name_len:2][name]
use std::io::{self, Read};

// ── 帧常量 ──────────────────────────────────────────────────────────────

/// 魔数 "PKS\x01"，区分 emdb 的 0x46535901
pub const MAGIC: u32 = 0x504B5301;

/// 帧头大小 = magic(4) + payload_len(4)
pub const FRAME_HEADER_SIZE: usize = 8;

/// 帧尾大小 = crc32(4)
pub const FRAME_CRC_SIZE: usize = 4;

/// 每帧固定开销
pub const FRAME_OVERHEAD: usize = FRAME_HEADER_SIZE + FRAME_CRC_SIZE; // 12

// ── Tag 常量 ────────────────────────────────────────────────────────────

pub const TAG_INSERT: u8 = 0x00;
pub const TAG_REMOVE: u8 = 0x01;
pub const TAG_NAMESPACE: u8 = 0x02;
/// Insert with vLog ref：value 被分离到 vLog segment
pub const TAG_VLOG_INSERT: u8 = 0x03;
/// bit 7 = 加密标志
pub const TAG_ENCRYPTED_BIT: u8 = 0x80;

/// payload 起始偏移（帧头之后）
pub const PAYLOAD_OFFSET: u64 = FRAME_HEADER_SIZE as u64;

// ── 编码 ────────────────────────────────────────────────────────────────

/// 将完整帧写入 buf，返回写入的字节数
pub fn encode_frame(buf: &mut Vec<u8>, payload: &[u8]) {
    let start = buf.len();
    buf.extend_from_slice(&MAGIC.to_le_bytes());
    buf.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    buf.extend_from_slice(payload);
    let crc = crc32fast::hash(&buf[start..]);
    buf.extend_from_slice(&crc.to_le_bytes());
}

/// 编码 Insert payload
pub fn encode_insert_payload(
    ns_id: u16,
    key: &[u8],
    value: &[u8],
    expires_at: u64,
    encrypted: bool,
) -> Vec<u8> {
    let tag = if encrypted {
        TAG_INSERT | TAG_ENCRYPTED_BIT
    } else {
        TAG_INSERT
    };
    let mut buf = Vec::with_capacity(1 + 2 + 2 + key.len() + 4 + value.len() + 8);
    buf.push(tag);
    buf.extend_from_slice(&ns_id.to_le_bytes());
    buf.extend_from_slice(&(key.len() as u16).to_le_bytes());
    buf.extend_from_slice(key);
    buf.extend_from_slice(&(value.len() as u32).to_le_bytes());
    buf.extend_from_slice(value);
    buf.extend_from_slice(&expires_at.to_le_bytes());
    buf
}

/// 编码 Remove payload
pub fn encode_remove_payload(ns_id: u16, key: &[u8]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(1 + 2 + 2 + key.len());
    buf.push(TAG_REMOVE);
    buf.extend_from_slice(&ns_id.to_le_bytes());
    buf.extend_from_slice(&(key.len() as u16).to_le_bytes());
    buf.extend_from_slice(key);
    buf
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
) -> Vec<u8> {
    let mut buf = Vec::with_capacity(1 + 2 + 2 + key.len() + 2 + 4 + 4 + 8);
    buf.push(TAG_VLOG_INSERT);
    buf.extend_from_slice(&ns_id.to_le_bytes());
    buf.extend_from_slice(&(key.len() as u16).to_le_bytes());
    buf.extend_from_slice(key);
    buf.extend_from_slice(&vlog_segment.to_le_bytes());
    buf.extend_from_slice(&vlog_offset.to_le_bytes());
    buf.extend_from_slice(&vlog_value_len.to_le_bytes());
    buf.extend_from_slice(&expires_at.to_le_bytes());
    buf
}

/// 编码 Namespace payload
///
/// name 之后可选地追加 indexed_fields 信息：
///   [index_meta_len:2][index_meta_bytes]
/// 其中 index_meta_bytes 是 JSON 编码的 Vec<String>
pub fn encode_namespace_payload(ns_id: u16, name: &[u8], indexed_fields: &[String]) -> Vec<u8> {
    let index_meta = if indexed_fields.is_empty() {
        Vec::new()
    } else {
        serde_json::to_vec(indexed_fields).unwrap_or_default()
    };
    let mut buf = Vec::with_capacity(1 + 2 + 2 + name.len() + 2 + index_meta.len());
    buf.push(TAG_NAMESPACE);
    buf.extend_from_slice(&ns_id.to_le_bytes());
    buf.extend_from_slice(&(name.len() as u16).to_le_bytes());
    buf.extend_from_slice(name);
    // 追加 indexed_fields 元数据
    buf.extend_from_slice(&(index_meta.len() as u16).to_le_bytes());
    buf.extend_from_slice(&index_meta);
    buf
}

// ── 解码 ────────────────────────────────────────────────────────────────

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

/// 从 payload 切片解码一条记录
pub fn decode_record(payload: &[u8]) -> io::Result<Record<'_>> {
    if payload.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "empty payload"));
    }
    let tag = payload[0];
    let encrypted = (tag & TAG_ENCRYPTED_BIT) != 0;
    let record_type = tag & !TAG_ENCRYPTED_BIT;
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
            // 读取可选的 indexed_fields
            let indexed_fields = if pos + 2 <= payload.len() {
                let meta_len = read_u16(payload, &mut pos)? as usize;
                if meta_len > 0 && pos + meta_len <= payload.len() {
                    serde_json::from_slice(&payload[pos..pos + meta_len]).unwrap_or_default()
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            };
            Ok(Record::Namespace { ns_id, name, indexed_fields })
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unknown tag: {:#x}", record_type),
        )),
    }
}

// ── 帧读取（从文件/mmap 流式读取） ─────────────────────────────────────

/// 从 reader 读取一帧，返回 (payload, payload_offset_in_file)
/// payload_offset 是 payload 在文件中的起始位置（不含帧头）
pub fn read_frame<R: Read>(
    reader: &mut R,
    file_offset: &mut u64,
) -> io::Result<Option<(Vec<u8>, u64)>> {
    // 读 magic
    let mut header = [0u8; FRAME_HEADER_SIZE];
    match reader.read_exact(&mut header) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    *file_offset += FRAME_HEADER_SIZE as u64;

    let magic = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
    if magic != MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("bad magic: {:#x}", magic),
        ));
    }

    let payload_len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
    let payload_offset = *file_offset;

    // 读 payload
    let mut payload = vec![0u8; payload_len];
    reader.read_exact(&mut payload)?;
    *file_offset += payload_len as u64;

    // 读 CRC
    let mut crc_buf = [0u8; 4];
    reader.read_exact(&mut crc_buf)?;
    *file_offset += 4;

    let expected_crc = u32::from_le_bytes(crc_buf);
    // header + payload 一起算 CRC
    let full_crc = crc32fast::hash(&[&header[..], &payload[..]].concat());
    if full_crc != expected_crc {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "crc mismatch at offset {}: expected {:#x}, got {:#x}",
                payload_offset, expected_crc, full_crc
            ),
        ));
    }

    Ok(Some((payload, payload_offset)))
}

// ── 辅助 ────────────────────────────────────────────────────────────────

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_insert_roundtrip() {
        let payload = encode_insert_payload(1, b"hello", b"world", 0, false);
        let record = decode_record(&payload).unwrap();
        match record {
            Record::Insert {
                ns_id,
                key,
                value,
                expires_at,
                encrypted,
            } => {
                assert_eq!(ns_id, 1);
                assert_eq!(key, b"hello");
                assert_eq!(value, b"world");
                assert_eq!(expires_at, 0);
                assert!(!encrypted);
            }
            _ => panic!("expected Insert"),
        }
    }

    #[test]
    fn test_frame_roundtrip() {
        let payload = encode_insert_payload(42, b"key", b"value", 12345, false);
        let mut buf = Vec::new();
        encode_frame(&mut buf, &payload);

        let mut offset = 0u64;
        let mut cursor = std::io::Cursor::new(&buf);
        let (decoded_payload, payload_offset) =
            read_frame(&mut cursor, &mut offset).unwrap().unwrap();

        assert_eq!(payload_offset, FRAME_HEADER_SIZE as u64);
        assert_eq!(decoded_payload, payload);

        let record = decode_record(&decoded_payload).unwrap();
        match record {
            Record::Insert {
                ns_id,
                key,
                value,
                expires_at,
                ..
            } => {
                assert_eq!(ns_id, 42);
                assert_eq!(key, b"key");
                assert_eq!(value, b"value");
                assert_eq!(expires_at, 12345);
            }
            _ => panic!("expected Insert"),
        }
    }

    #[test]
    fn test_remove_roundtrip() {
        let payload = encode_remove_payload(5, b"del_key");
        let record = decode_record(&payload).unwrap();
        match record {
            Record::Remove { ns_id, key } => {
                assert_eq!(ns_id, 5);
                assert_eq!(key, b"del_key");
            }
            _ => panic!("expected Remove"),
        }
    }

    #[test]
    fn test_namespace_roundtrip() {
        let payload = encode_namespace_payload(100, b"users", &[]);
        let record = decode_record(&payload).unwrap();
        match record {
            Record::Namespace { ns_id, name, indexed_fields } => {
                assert_eq!(ns_id, 100);
                assert_eq!(name, b"users");
                assert!(indexed_fields.is_empty());
            }
            _ => panic!("expected Namespace"),
        }
    }

    #[test]
    fn test_namespace_with_indexed_fields_roundtrip() {
        let fields = vec!["status".to_string(), "city".to_string()];
        let payload = encode_namespace_payload(1, b"users", &fields);
        let record = decode_record(&payload).unwrap();
        match record {
            Record::Namespace { ns_id, name, indexed_fields } => {
                assert_eq!(ns_id, 1);
                assert_eq!(name, b"users");
                assert_eq!(indexed_fields, vec!["status", "city"]);
            }
            _ => panic!("expected Namespace"),
        }
    }

    #[test]
    fn test_space_savings() {
        // 相比 emdb 的 Insert 最小 21 字节，我们最小 17 字节
        let payload = encode_insert_payload(0, b"", b"", 0, false);
        assert_eq!(payload.len(), 17); // 1+2+2+0+4+0+8 = 17
    }
}
