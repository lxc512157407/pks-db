/// 甯ф牸寮忎笌璁板綍缂栬В鐮?///
/// 鏀硅繘鑷?emdb format.rs锛?/// - ns_id 浠?u32 缂╁噺鍒?u16锛?5535 鍛藉悕绌洪棿瓒冲锛?/// - key_len 浠?u32 缂╁噺鍒?u16锛?4KB key 瓒冲锛?/// - 姣忔潯 Insert 璁板綍鑺傜渷 4 瀛楄妭
/// - 鍔犲瘑璁板綍棰勭暀 nonce+tag 绌洪棿
///
/// 甯у竷灞€锛?///   [magic:4][payload_len:4][payload:N][crc32:4]
///   鎬诲紑閿€ = 12 瀛楄妭/甯?///
/// Payload 甯冨眬锛堟寜 tag锛夛細
///   Insert:    [tag:1][ns_id:2][key_len:2][key][value_len:4][value][expires_at:8]
///   Remove:    [tag:1][ns_id:2][key_len:2][key]
///   Namespace: [tag:1][ns_id:2][name_len:2][name]
use std::io::{self, Read};

// 鈹€鈹€ 甯у父閲?鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

/// 榄旀暟 "PKS\x01"锛屽尯鍒?emdb 鐨?0x46535901
pub const MAGIC: u32 = 0x504B5301;

/// 甯уご澶у皬 = magic(4) + payload_len(4)
pub const FRAME_HEADER_SIZE: usize = 8;

/// 甯у熬澶у皬 = crc32(4)
pub const FRAME_CRC_SIZE: usize = 4;

/// 姣忓抚鍥哄畾寮€閿€
pub const FRAME_OVERHEAD: usize = FRAME_HEADER_SIZE + FRAME_CRC_SIZE; // 12

// 鈹€鈹€ Tag 甯搁噺 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

pub const TAG_INSERT: u8 = 0x00;
pub const TAG_REMOVE: u8 = 0x01;
pub const TAG_NAMESPACE: u8 = 0x02;
/// Insert with vLog ref锛歷alue 琚垎绂诲埌 vLog segment
pub const TAG_VLOG_INSERT: u8 = 0x03;
/// bit 7 = 鍔犲瘑鏍囧織
pub const TAG_ENCRYPTED_BIT: u8 = 0x80;

/// Value 鏍煎紡鏍囪锛歜incode 搴忓垪鍖栵紙瀛樹簬 value 绗?1 瀛楄妭锛?pub const FORMAT_BINCODE: u8 = 0x01;
/// Value 鏍煎紡鏍囪锛歏2 绱у噾鏍煎紡锛堟棤瀛楁鍚?+ bitmap锛屽瓨浜?value 绗?1 瀛楄妭锛?pub const FORMAT_V2: u8 = 0x02;

/// payload 璧峰鍋忕Щ锛堝抚澶翠箣鍚庯級
pub const PAYLOAD_OFFSET: u64 = FRAME_HEADER_SIZE as u64;

// 鈹€鈹€ 缂栫爜 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

/// 灏嗗畬鏁村抚鍐欏叆 buf锛岃繑鍥炲啓鍏ョ殑瀛楄妭鏁?pub fn encode_frame(buf: &mut Vec<u8>, payload: &[u8]) {
    let start = buf.len();
    buf.extend_from_slice(&MAGIC.to_le_bytes());
    buf.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    buf.extend_from_slice(payload);
    let crc = crc32fast::hash(&buf[start..]);
    buf.extend_from_slice(&crc.to_le_bytes());
}

/// 缂栫爜 Insert payload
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

/// 缂栫爜 Remove payload
pub fn encode_remove_payload(ns_id: u16, key: &[u8]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(1 + 2 + 2 + key.len());
    buf.push(TAG_REMOVE);
    buf.extend_from_slice(&ns_id.to_le_bytes());
    buf.extend_from_slice(&(key.len() as u16).to_le_bytes());
    buf.extend_from_slice(key);
    buf
}

/// 缂栫爜 VLog Insert payload锛堝ぇ value 琚垎绂诲埌 vLog锛?///
/// 甯冨眬锛歔tag:1][ns_id:2][key_len:2][key][vlog_segment:2][vlog_offset:4][vlog_value_len:4][expires_at:8]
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

/// 缂栫爜 Namespace payload
///
/// name 涔嬪悗鍙€夊湴杩藉姞 indexed_fields 淇℃伅锛?///   [index_meta_len:2][index_meta_bytes]
/// 鍏朵腑 index_meta_bytes 鏄?JSON 缂栫爜鐨?Vec<String>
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
    // 杩藉姞 indexed_fields 鍏冩暟鎹?    buf.extend_from_slice(&(index_meta.len() as u16).to_le_bytes());
    buf.extend_from_slice(&index_meta);
    buf
}

// 鈹€鈹€ 瑙ｇ爜 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

/// 璁板綍绫诲瀷
#[derive(Debug, Clone)]
pub enum Record<'a> {
    Insert {
        ns_id: u16,
        key: &'a [u8],
        value: &'a [u8],
        expires_at: u64,
        encrypted: bool,
    },
    /// VLog 鍒嗙 Insert锛氬ぇ value 瀛樺湪 vLog segment 涓?    VLogInsert {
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

/// 浠?payload 鍒囩墖瑙ｇ爜涓€鏉¤褰?pub fn decode_record(payload: &[u8]) -> io::Result<Record<'_>> {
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
            // 璇诲彇鍙€夌殑 indexed_fields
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

// 鈹€鈹€ 甯ц鍙栵紙浠庢枃浠?mmap 娴佸紡璇诲彇锛?鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

/// 浠?reader 璇诲彇涓€甯э紝杩斿洖 (payload, payload_offset_in_file)
/// payload_offset 鏄?payload 鍦ㄦ枃浠朵腑鐨勮捣濮嬩綅缃紙涓嶅惈甯уご锛?pub fn read_frame<R: Read>(
    reader: &mut R,
    file_offset: &mut u64,
) -> io::Result<Option<(Vec<u8>, u64)>> {
    // 璇?magic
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

    // 璇?payload
    let mut payload = vec![0u8; payload_len];
    reader.read_exact(&mut payload)?;
    *file_offset += payload_len as u64;

    // 璇?CRC
    let mut crc_buf = [0u8; 4];
    reader.read_exact(&mut crc_buf)?;
    *file_offset += 4;

    let expected_crc = u32::from_le_bytes(crc_buf);
    // header + payload 涓€璧风畻 CRC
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

// 鈹€鈹€ 杈呭姪 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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
        // 鐩告瘮 emdb 鐨?Insert 鏈€灏?21 瀛楄妭锛屾垜浠渶灏?17 瀛楄妭
        let payload = encode_insert_payload(0, b"", b"", 0, false);
        assert_eq!(payload.len(), 17); // 1+2+2+0+4+0+8 = 17
    }

    // 鈹€鈹€ 鏂板娴嬭瘯 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_encrypted_insert_roundtrip() {
        let payload = encode_insert_payload(7, b"secret_key", b"secret_val", 99999, true);
        // 楠岃瘉 TAG_ENCRYPTED_BIT 琚缃?        assert_ne!(payload[0] & TAG_ENCRYPTED_BIT, 0);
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
        let payload = vec![0xFE]; // 鏈煡 tag (0xFE 涓嶆槸 Insert/Remove/Namespace/VLogInsert)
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

        // 璇诲彇绗?1 甯?        let (dec1, off1) = read_frame(&mut cursor, &mut offset).unwrap().unwrap();
        assert_eq!(off1, FRAME_HEADER_SIZE as u64);
        assert_eq!(dec1, payload1);

        // 璇诲彇绗?2 甯?        let expected_off2 =
            (FRAME_HEADER_SIZE + payload1.len() + FRAME_CRC_SIZE + FRAME_HEADER_SIZE) as u64;
        let (dec2, off2) = read_frame(&mut cursor, &mut offset).unwrap().unwrap();
        assert_eq!(off2, expected_off2);
        assert_eq!(dec2, payload2);

        // 璇诲彇绗?3 甯?        let expected_off3 = expected_off2 + payload2.len() as u64 + FRAME_CRC_SIZE as u64
            + FRAME_HEADER_SIZE as u64;
        let (dec3, off3) = read_frame(&mut cursor, &mut offset).unwrap().unwrap();
        assert_eq!(off3, expected_off3);
        assert_eq!(dec3, payload3);

        // 鍐嶈搴旇繑鍥?None
        assert!(read_frame(&mut cursor, &mut offset).unwrap().is_none());
    }

    #[test]
    fn test_crc_corruption_detected() {
        let payload = encode_insert_payload(1, b"key", b"val", 0, false);
        let mut buf = Vec::new();
        encode_frame(&mut buf, &payload);

        // 绡℃敼 payload 鍖哄煙鐨?1 涓瓧鑺?        let payload_start = FRAME_HEADER_SIZE;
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
        // 鍙啓甯уご锛屼笉鍚?payload 鍜?CRC
        let payload = encode_insert_payload(1, b"key", b"val", 0, false);
        let mut buf = Vec::new();
        encode_frame(&mut buf, &payload);
        // 鎴柇锛氬彧淇濈暀甯уご + 閮ㄥ垎 payload
        buf.truncate(FRAME_HEADER_SIZE + 2);

        let mut offset = 0u64;
        let mut cursor = std::io::Cursor::new(&buf);
        let result = read_frame(&mut cursor, &mut offset);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn test_large_key_value_roundtrip() {
        // key_len 浣跨敤 u16 瀛樺偍锛屾渶澶?65535 瀛楄妭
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

        // 楠岃瘉澶?payload 涔熻兘姝ｇ‘甯у皝瑁?        let mut buf = Vec::new();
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

        // 绗?1 甯?        let (_, payload_off1) = read_frame(&mut cursor, &mut file_offset).unwrap().unwrap();
        let frame1_size = FRAME_HEADER_SIZE + p1.len() + FRAME_CRC_SIZE;
        assert_eq!(payload_off1, FRAME_HEADER_SIZE as u64);
        assert_eq!(file_offset, frame1_size as u64);

        // 绗?2 甯?        let (_, payload_off2) = read_frame(&mut cursor, &mut file_offset).unwrap().unwrap();
        let frame2_size = FRAME_HEADER_SIZE + p2.len() + FRAME_CRC_SIZE;
        assert_eq!(payload_off2, frame1_size as u64 + FRAME_HEADER_SIZE as u64);
        assert_eq!(file_offset, (frame1_size + frame2_size) as u64);
    }

    // 鈹€鈹€ 鏂板鎵╁睍娴嬭瘯 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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
        // 鍖呭惈鎹㈣銆佸埗琛ㄧ銆乶ull 瀛楄妭銆佸紩鍙风瓑鐗规畩瀛楃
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
        // 涓枃 + emoji + 鏃ユ枃 + 闊╂枃 + 闃挎媺浼枃
        let key = "閿悕馃攽".as_bytes();
        let value = "鍊硷細銇撱倱銇仭銇煂嵸呚必ㄘы暅旮€".as_bytes();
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
        // 鍏ㄨ寖鍥翠簩杩涘埗鏁版嵁 0x00..=0xFF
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
        // key_len 鎭板ソ涓?u16::MAX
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
        // 澶ч噺绱㈠紩瀛楁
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
        let name = "鐢ㄦ埛闆嗗悎".as_bytes();
        let fields = vec!["閭".to_string(), "鎵嬫満鍙?.to_string()];
        let payload = encode_namespace_payload(10, name, &fields);
        let record = decode_record(&payload).unwrap();
        match record {
            Record::Namespace { ns_id, name: n, indexed_fields } => {
                assert_eq!(ns_id, 10);
                assert_eq!(n, name);
                assert_eq!(indexed_fields, vec!["閭", "鎵嬫満鍙?]);
            }
            _ => panic!("expected Namespace"),
        }
    }

    #[test]
    fn test_roundtrip_stress_many_records() {
        // 搴忓垪鍖?鍙嶅簭鍒楀寲寰€杩斿帇鍔涙祴璇曪細1000 鏉℃贩鍚堣褰?        let mut buf = Vec::new();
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
        // 纭璇诲畬
        assert!(read_frame(&mut cursor, &mut offset).unwrap().is_none());
    }

    #[test]
    fn test_mixed_record_types_frame_roundtrip() {
        // 4 绉嶈褰曠被鍨嬫贩鍚堝抚寰€杩?        let mut buf = Vec::new();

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
        // 绌?payload 甯э紙鍚堟硶甯э紝浣?decode_record 浼氭姤閿欙級
        let mut buf = Vec::new();
        encode_frame(&mut buf, &[]);

        let mut offset = 0u64;
        let mut cursor = std::io::Cursor::new(&buf);
        let (dec, _) = read_frame(&mut cursor, &mut offset).unwrap().unwrap();
        assert!(dec.is_empty());

        // decode_record 搴旇繑鍥為敊璇?        let result = decode_record(&dec);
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
        // payload 鍙湁 tag + ns_id锛岀己灏?key_len 绛夊悗缁瓧娈?        let mut truncated = vec![TAG_INSERT];
        truncated.extend_from_slice(&1u16.to_le_bytes());
        // 缂哄皯 key_len
        let result = decode_record(&truncated);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn test_truncated_namespace_in_indexed_fields() {
        // Namespace payload 鏈?meta_len 浣?meta 鏁版嵁琚埅鏂?        let mut payload = Vec::new();
        payload.push(TAG_NAMESPACE);
        payload.extend_from_slice(&1u16.to_le_bytes()); // ns_id
        payload.extend_from_slice(&0u16.to_le_bytes()); // name_len = 0
        // index_meta_len 澹版槑 10 瀛楄妭浣嗗疄闄呭彧缁?3 瀛楄妭
        payload.extend_from_slice(&10u16.to_le_bytes());
        payload.extend_from_slice(&[0x01, 0x02, 0x03]);

        let record = decode_record(&payload).unwrap();
        // meta 瑙ｆ瀽澶辫触鏃跺簲杩斿洖绌?indexed_fields
        match record {
            Record::Namespace { indexed_fields, .. } => {
                assert!(indexed_fields.is_empty());
            }
            _ => panic!("expected Namespace"),
        }
    }

    #[test]
    fn test_encrypted_flag_preserved_across_types() {
        // 鍔犲瘑鏍囧織浠呭 Insert 绫诲瀷鏈夋晥锛岄獙璇佷綅瑙ｆ瀽姝ｇ‘
        let payload = encode_insert_payload(1, b"k", b"v", 0, true);
        assert_eq!(payload[0], TAG_INSERT | TAG_ENCRYPTED_BIT);

        let record = decode_record(&payload).unwrap();
        match record {
            Record::Insert { encrypted, .. } => assert!(encrypted),
            _ => panic!("expected Insert"),
        }

        // 闈炲姞瀵?        let payload2 = encode_insert_payload(1, b"k", b"v", 0, false);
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
