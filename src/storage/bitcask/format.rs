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

/// Value 格式标记：bincode 序列化（存于 value 第 1 字节）
pub const FORMAT_BINCODE: u8 = 0x01;
/// Value 格式标记：V2 紧凑格式（无字段名 + bitmap，存于 value 第 1 字节）
pub const FORMAT_V2: u8 = 0x02;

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

    // ── 新增测试 ──────────────────────────────────────────────────────

    #[test]
    fn test_encrypted_insert_roundtrip() {
        let payload = encode_insert_payload(7, b"secret_key", b"secret_val", 99999, true);
        // 验证 TAG_ENCRYPTED_BIT 被设置
        assert_ne!(payload[0] & TAG_ENCRYPTED_BIT, 0);
        assert_eq!(payload[0], TAG_INSERT | TAG_ENCRYPTED_BIT);

        let record = decode_record(&payload).unwrap();
        match record {
            Record::Insert {
                ns_id,
                key,
                value,
                expires_at,
                encrypted,
            } => {
                assert_eq!(ns_id, 7);
                assert_eq!(key, b"secret_key");
                assert_eq!(value, b"secret_val");
                assert_eq!(expires_at, 99999);
                assert!(encrypted);
            }
            _ => panic!("expected encrypted Insert"),
        }
    }

    #[test]
    fn test_vlog_insert_roundtrip() {
        let payload = encode_vlog_insert_payload(10, b"big_key", 42, 1024, 65536, 50000);
        let record = decode_record(&payload).unwrap();
        match record {
            Record::VLogInsert {
                ns_id,
                key,
                vlog_segment,
                vlog_offset,
                vlog_value_len,
                expires_at,
            } => {
                assert_eq!(ns_id, 10);
                assert_eq!(key, b"big_key");
                assert_eq!(vlog_segment, 42);
                assert_eq!(vlog_offset, 1024);
                assert_eq!(vlog_value_len, 65536);
                assert_eq!(expires_at, 50000);
            }
            _ => panic!("expected VLogInsert"),
        }
    }

    #[test]
    fn test_empty_payload_decode_returns_error() {
        let result = decode_record(&[]);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("empty payload"));
    }

    #[test]
    fn test_unknown_tag_returns_error() {
        let payload = vec![0xFE]; // 未知 tag (0xFE 不是 Insert/Remove/Namespace/VLogInsert)
        let result = decode_record(&payload);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("unknown tag"));
    }

    #[test]
    fn test_multiple_frames_roundtrip() {
        let mut buf = Vec::new();
        let payload1 = encode_insert_payload(1, b"k1", b"v1", 100, false);
        let payload2 = encode_remove_payload(2, b"k2");
        let payload3 = encode_namespace_payload(3, b"ns3", &[]);
        encode_frame(&mut buf, &payload1);
        encode_frame(&mut buf, &payload2);
        encode_frame(&mut buf, &payload3);

        let mut offset = 0u64;
        let mut cursor = std::io::Cursor::new(&buf);

        // 读取第 1 帧
        let (dec1, off1) = read_frame(&mut cursor, &mut offset).unwrap().unwrap();
        assert_eq!(off1, FRAME_HEADER_SIZE as u64);
        assert_eq!(dec1, payload1);

        // 读取第 2 帧
        let expected_off2 =
            (FRAME_HEADER_SIZE + payload1.len() + FRAME_CRC_SIZE + FRAME_HEADER_SIZE) as u64;
        let (dec2, off2) = read_frame(&mut cursor, &mut offset).unwrap().unwrap();
        assert_eq!(off2, expected_off2);
        assert_eq!(dec2, payload2);

        // 读取第 3 帧
        let expected_off3 = expected_off2 + payload2.len() as u64 + FRAME_CRC_SIZE as u64
            + FRAME_HEADER_SIZE as u64;
        let (dec3, off3) = read_frame(&mut cursor, &mut offset).unwrap().unwrap();
        assert_eq!(off3, expected_off3);
        assert_eq!(dec3, payload3);

        // 再读应返回 None
        assert!(read_frame(&mut cursor, &mut offset).unwrap().is_none());
    }

    #[test]
    fn test_crc_corruption_detected() {
        let payload = encode_insert_payload(1, b"key", b"val", 0, false);
        let mut buf = Vec::new();
        encode_frame(&mut buf, &payload);

        // 篡改 payload 区域的 1 个字节
        let payload_start = FRAME_HEADER_SIZE;
        buf[payload_start] ^= 0xFF;

        let mut offset = 0u64;
        let mut cursor = std::io::Cursor::new(&buf);
        let result = read_frame(&mut cursor, &mut offset);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("crc mismatch"));
    }

    #[test]
    fn test_truncated_frame_returns_eof() {
        // 只写帧头，不含 payload 和 CRC
        let payload = encode_insert_payload(1, b"key", b"val", 0, false);
        let mut buf = Vec::new();
        encode_frame(&mut buf, &payload);
        // 截断：只保留帧头 + 部分 payload
        buf.truncate(FRAME_HEADER_SIZE + 2);

        let mut offset = 0u64;
        let mut cursor = std::io::Cursor::new(&buf);
        let result = read_frame(&mut cursor, &mut offset);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn test_large_key_value_roundtrip() {
        // key_len 使用 u16 存储，最大 65535 字节
        let key = vec![0xABu8; u16::MAX as usize]; // 65535 bytes
        let value = vec![0xCDu8; 64 * 1024]; // 64KB value
        let payload = encode_insert_payload(99, &key, &value, 123456, false);
        let record = decode_record(&payload).unwrap();
        match record {
            Record::Insert {
                ns_id,
                key: k,
                value: v,
                expires_at,
                encrypted,
            } => {
                assert_eq!(ns_id, 99);
                assert_eq!(k.len(), u16::MAX as usize);
                assert!(k.iter().all(|&b| b == 0xAB));
                assert_eq!(v.len(), 64 * 1024);
                assert!(v.iter().all(|&b| b == 0xCD));
                assert_eq!(expires_at, 123456);
                assert!(!encrypted);
            }
            _ => panic!("expected Insert"),
        }

        // 验证大 payload 也能正确帧封装
        let mut buf = Vec::new();
        encode_frame(&mut buf, &payload);
        let mut offset = 0u64;
        let mut cursor = std::io::Cursor::new(&buf);
        let (dec, _) = read_frame(&mut cursor, &mut offset).unwrap().unwrap();
        assert_eq!(dec, payload);
    }

    #[test]
    fn test_namespace_with_empty_name() {
        let payload = encode_namespace_payload(0, b"", &[]);
        let record = decode_record(&payload).unwrap();
        match record {
            Record::Namespace {
                ns_id,
                name,
                indexed_fields,
            } => {
                assert_eq!(ns_id, 0);
                assert_eq!(name, b"");
                assert!(indexed_fields.is_empty());
            }
            _ => panic!("expected Namespace"),
        }
    }

    #[test]
    fn test_vlog_insert_max_values() {
        let payload =
            encode_vlog_insert_payload(u16::MAX, b"max", u16::MAX, u32::MAX, u32::MAX, 0);
        let record = decode_record(&payload).unwrap();
        match record {
            Record::VLogInsert {
                ns_id,
                key,
                vlog_segment,
                vlog_offset,
                vlog_value_len,
                expires_at,
            } => {
                assert_eq!(ns_id, u16::MAX);
                assert_eq!(key, b"max");
                assert_eq!(vlog_segment, u16::MAX);
                assert_eq!(vlog_offset, u32::MAX);
                assert_eq!(vlog_value_len, u32::MAX);
                assert_eq!(expires_at, 0);
            }
            _ => panic!("expected VLogInsert"),
        }
    }

    #[test]
    fn test_insert_max_expires_at() {
        let payload = encode_insert_payload(0, b"k", b"v", u64::MAX, false);
        let record = decode_record(&payload).unwrap();
        match record {
            Record::Insert { expires_at, .. } => {
                assert_eq!(expires_at, u64::MAX);
            }
            _ => panic!("expected Insert"),
        }
    }

    #[test]
    fn test_frame_offset_tracking() {
        let mut buf = Vec::new();
        let p1 = encode_insert_payload(1, b"a", b"b", 0, false);
        let p2 = encode_remove_payload(2, b"c");
        encode_frame(&mut buf, &p1);
        encode_frame(&mut buf, &p2);

        let mut file_offset = 0u64;
        let mut cursor = std::io::Cursor::new(&buf);

        // 第 1 帧
        let (_, payload_off1) = read_frame(&mut cursor, &mut file_offset).unwrap().unwrap();
        let frame1_size = FRAME_HEADER_SIZE + p1.len() + FRAME_CRC_SIZE;
        assert_eq!(payload_off1, FRAME_HEADER_SIZE as u64);
        assert_eq!(file_offset, frame1_size as u64);

        // 第 2 帧
        let (_, payload_off2) = read_frame(&mut cursor, &mut file_offset).unwrap().unwrap();
        let frame2_size = FRAME_HEADER_SIZE + p2.len() + FRAME_CRC_SIZE;
        assert_eq!(payload_off2, frame1_size as u64 + FRAME_HEADER_SIZE as u64);
        assert_eq!(file_offset, (frame1_size + frame2_size) as u64);
    }

    // ── 新增扩展测试 ────────────────────────────────────────────────────

    #[test]
    fn test_insert_empty_value_roundtrip() {
        let payload = encode_insert_payload(1, b"key", b"", 100, false);
        let record = decode_record(&payload).unwrap();
        match record {
            Record::Insert { ns_id, key, value, expires_at, encrypted } => {
                assert_eq!(ns_id, 1);
                assert_eq!(key, b"key");
                assert_eq!(value, b"");
                assert_eq!(expires_at, 100);
                assert!(!encrypted);
            }
            _ => panic!("expected Insert"),
        }
    }

    #[test]
    fn test_insert_empty_key_roundtrip() {
        let payload = encode_insert_payload(0, b"", b"some_value", 0, false);
        let record = decode_record(&payload).unwrap();
        match record {
            Record::Insert { ns_id, key, value, .. } => {
                assert_eq!(ns_id, 0);
                assert_eq!(key, b"");
                assert_eq!(value, b"some_value");
            }
            _ => panic!("expected Insert"),
        }
    }

    #[test]
    fn test_insert_special_chars_in_key_and_value() {
        // 包含换行、制表符、null 字节、引号等特殊字符
        let key = b"key\nwith\ttabs\0and\"quotes";
        let value = b"value\x01\x02\x03\xff\xfe";
        let payload = encode_insert_payload(10, key, value, 999, false);
        let record = decode_record(&payload).unwrap();
        match record {
            Record::Insert { ns_id, key: k, value: v, expires_at, .. } => {
                assert_eq!(ns_id, 10);
                assert_eq!(k, key);
                assert_eq!(v, value);
                assert_eq!(expires_at, 999);
            }
            _ => panic!("expected Insert"),
        }
    }

    #[test]
    fn test_insert_unicode_key_value_roundtrip() {
        // 中文 + emoji + 日文 + 韩文 + 阿拉伯文
        let key = "键名🔑".as_bytes();
        let value = "值：こんにちは🌍مرحبا한글".as_bytes();
        let payload = encode_insert_payload(42, key, value, 0, false);
        let record = decode_record(&payload).unwrap();
        match record {
            Record::Insert { ns_id, key: k, value: v, .. } => {
                assert_eq!(ns_id, 42);
                assert_eq!(k, key);
                assert_eq!(v, value);
            }
            _ => panic!("expected Insert"),
        }
    }

    #[test]
    fn test_insert_binary_data_roundtrip() {
        // 全范围二进制数据 0x00..=0xFF
        let binary_value: Vec<u8> = (0u8..=255).collect();
        let payload = encode_insert_payload(5, b"bin_key", &binary_value, 42, false);
        let record = decode_record(&payload).unwrap();
        match record {
            Record::Insert { key, value, .. } => {
                assert_eq!(key, b"bin_key");
                assert_eq!(value.len(), 256);
                assert_eq!(value, binary_value.as_slice());
            }
            _ => panic!("expected Insert"),
        }
    }

    #[test]
    fn test_insert_max_u16_key_length_boundary() {
        // key_len 恰好为 u16::MAX
        let key = vec![0xAAu8; u16::MAX as usize];
        let value = b"v";
        let payload = encode_insert_payload(1, &key, value, 0, false);
        let record = decode_record(&payload).unwrap();
        match record {
            Record::Insert { key: k, value: v, .. } => {
                assert_eq!(k.len(), u16::MAX as usize);
                assert!(k.iter().all(|&b| b == 0xAA));
                assert_eq!(v, b"v");
            }
            _ => panic!("expected Insert"),
        }
    }

    #[test]
    fn test_remove_with_special_chars_key() {
        let key = b"path/to/file\0.json\x0a";
        let payload = encode_remove_payload(255, key);
        let record = decode_record(&payload).unwrap();
        match record {
            Record::Remove { ns_id, key: k } => {
                assert_eq!(ns_id, 255);
                assert_eq!(k, key);
            }
            _ => panic!("expected Remove"),
        }
    }

    #[test]
    fn test_namespace_many_indexed_fields_roundtrip() {
        // 大量索引字段
        let fields: Vec<String> = (0..50).map(|i| format!("field_{:04}", i)).collect();
        let payload = encode_namespace_payload(200, b"large_ns", &fields);
        let record = decode_record(&payload).unwrap();
        match record {
            Record::Namespace { ns_id, name, indexed_fields } => {
                assert_eq!(ns_id, 200);
                assert_eq!(name, b"large_ns");
                assert_eq!(indexed_fields.len(), 50);
                assert_eq!(indexed_fields[0], "field_0000");
                assert_eq!(indexed_fields[49], "field_0049");
            }
            _ => panic!("expected Namespace"),
        }
    }

    #[test]
    fn test_namespace_unicode_name_roundtrip() {
        let name = "用户集合".as_bytes();
        let fields = vec!["邮箱".to_string(), "手机号".to_string()];
        let payload = encode_namespace_payload(10, name, &fields);
        let record = decode_record(&payload).unwrap();
        match record {
            Record::Namespace { ns_id, name: n, indexed_fields } => {
                assert_eq!(ns_id, 10);
                assert_eq!(n, name);
                assert_eq!(indexed_fields, vec!["邮箱", "手机号"]);
            }
            _ => panic!("expected Namespace"),
        }
    }

    #[test]
    fn test_roundtrip_stress_many_records() {
        // 序列化/反序列化往返压力测试：1000 条混合记录
        let mut buf = Vec::new();
        for i in 0u16..1000 {
            let key = format!("stress_key_{}", i);
            let value = format!("value_{}", i);
            let payload = encode_insert_payload(i, key.as_bytes(), value.as_bytes(), i as u64, i % 2 == 0);
            encode_frame(&mut buf, &payload);
        }

        let mut offset = 0u64;
        let mut cursor = std::io::Cursor::new(&buf);
        for i in 0u16..1000 {
            let (dec_payload, _) = read_frame(&mut cursor, &mut offset).unwrap().unwrap();
            let record = decode_record(&dec_payload).unwrap();
            match record {
                Record::Insert { ns_id, key, value, expires_at, encrypted } => {
                    assert_eq!(ns_id, i);
                    assert_eq!(key, format!("stress_key_{}", i).as_bytes());
                    assert_eq!(value, format!("value_{}", i).as_bytes());
                    assert_eq!(expires_at, i as u64);
                    assert_eq!(encrypted, i % 2 == 0);
                }
                _ => panic!("expected Insert at index {}", i),
            }
        }
        // 确认读完
        assert!(read_frame(&mut cursor, &mut offset).unwrap().is_none());
    }

    #[test]
    fn test_mixed_record_types_frame_roundtrip() {
        // 4 种记录类型混合帧往返
        let mut buf = Vec::new();

        let p_insert = encode_insert_payload(1, b"k1", b"v1", 10, false);
        let p_remove = encode_remove_payload(2, b"k2");
        let p_ns = encode_namespace_payload(3, b"ns3", &["idx".to_string()]);
        let p_vlog = encode_vlog_insert_payload(4, b"k4", 1, 100, 200, 300);

        encode_frame(&mut buf, &p_insert);
        encode_frame(&mut buf, &p_remove);
        encode_frame(&mut buf, &p_ns);
        encode_frame(&mut buf, &p_vlog);

        let mut offset = 0u64;
        let mut cursor = std::io::Cursor::new(&buf);

        // Insert
        let (dec, _) = read_frame(&mut cursor, &mut offset).unwrap().unwrap();
        assert!(matches!(decode_record(&dec).unwrap(), Record::Insert { ns_id: 1, .. }));

        // Remove
        let (dec, _) = read_frame(&mut cursor, &mut offset).unwrap().unwrap();
        assert!(matches!(decode_record(&dec).unwrap(), Record::Remove { ns_id: 2, .. }));

        // Namespace
        let (dec, _) = read_frame(&mut cursor, &mut offset).unwrap().unwrap();
        assert!(matches!(decode_record(&dec).unwrap(), Record::Namespace { ns_id: 3, .. }));

        // VLogInsert
        let (dec, _) = read_frame(&mut cursor, &mut offset).unwrap().unwrap();
        assert!(matches!(decode_record(&dec).unwrap(), Record::VLogInsert { ns_id: 4, .. }));

        assert!(read_frame(&mut cursor, &mut offset).unwrap().is_none());
    }

    #[test]
    fn test_frame_with_zero_length_payload() {
        // 空 payload 帧（合法帧，但 decode_record 会报错）
        let mut buf = Vec::new();
        encode_frame(&mut buf, &[]);

        let mut offset = 0u64;
        let mut cursor = std::io::Cursor::new(&buf);
        let (dec, _) = read_frame(&mut cursor, &mut offset).unwrap().unwrap();
        assert!(dec.is_empty());

        // decode_record 应返回错误
        let result = decode_record(&dec);
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("empty payload"));
    }

    #[test]
    fn test_vlog_insert_special_chars_key() {
        let key = b"segment/001\x00\x01\xff";
        let payload = encode_vlog_insert_payload(0, key, 0, 0, 0, u64::MAX);
        let record = decode_record(&payload).unwrap();
        match record {
            Record::VLogInsert { ns_id, key: k, vlog_segment, vlog_offset, vlog_value_len, expires_at } => {
                assert_eq!(ns_id, 0);
                assert_eq!(k, key);
                assert_eq!(vlog_segment, 0);
                assert_eq!(vlog_offset, 0);
                assert_eq!(vlog_value_len, 0);
                assert_eq!(expires_at, u64::MAX);
            }
            _ => panic!("expected VLogInsert"),
        }
    }

    #[test]
    fn test_truncated_payload_in_record_decode() {
        // payload 只有 tag + ns_id，缺少 key_len 等后续字段
        let mut truncated = vec![TAG_INSERT];
        truncated.extend_from_slice(&1u16.to_le_bytes());
        // 缺少 key_len
        let result = decode_record(&truncated);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn test_truncated_namespace_in_indexed_fields() {
        // Namespace payload 有 meta_len 但 meta 数据被截断
        let mut payload = Vec::new();
        payload.push(TAG_NAMESPACE);
        payload.extend_from_slice(&1u16.to_le_bytes()); // ns_id
        payload.extend_from_slice(&0u16.to_le_bytes()); // name_len = 0
        // index_meta_len 声明 10 字节但实际只给 3 字节
        payload.extend_from_slice(&10u16.to_le_bytes());
        payload.extend_from_slice(&[0x01, 0x02, 0x03]);

        let record = decode_record(&payload).unwrap();
        // meta 解析失败时应返回空 indexed_fields
        match record {
            Record::Namespace { indexed_fields, .. } => {
                assert!(indexed_fields.is_empty());
            }
            _ => panic!("expected Namespace"),
        }
    }

    #[test]
    fn test_encrypted_flag_preserved_across_types() {
        // 加密标志仅对 Insert 类型有效，验证位解析正确
        let payload = encode_insert_payload(1, b"k", b"v", 0, true);
        assert_eq!(payload[0], TAG_INSERT | TAG_ENCRYPTED_BIT);

        let record = decode_record(&payload).unwrap();
        match record {
            Record::Insert { encrypted, .. } => assert!(encrypted),
            _ => panic!("expected Insert"),
        }

        // 非加密
        let payload2 = encode_insert_payload(1, b"k", b"v", 0, false);
        assert_eq!(payload2[0], TAG_INSERT);
        assert_eq!(payload2[0] & TAG_ENCRYPTED_BIT, 0);
    }

    #[test]
    fn test_frame_header_and_crc_constants() {
        assert_eq!(FRAME_HEADER_SIZE, 8);
        assert_eq!(FRAME_CRC_SIZE, 4);
        assert_eq!(FRAME_OVERHEAD, 12);
        assert_eq!(PAYLOAD_OFFSET, 8);
        assert_eq!(MAGIC, 0x504B5301);
        assert_eq!(TAG_INSERT, 0x00);
        assert_eq!(TAG_REMOVE, 0x01);
        assert_eq!(TAG_NAMESPACE, 0x02);
        assert_eq!(TAG_VLOG_INSERT, 0x03);
        assert_eq!(TAG_ENCRYPTED_BIT, 0x80);
        assert_eq!(FORMAT_BINCODE, 0x01);
        assert_eq!(FORMAT_V2, 0x02);
    }
}
