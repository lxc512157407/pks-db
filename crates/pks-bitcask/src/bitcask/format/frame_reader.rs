//! 帧流式读取（从文件/mmap 流式读取帧）
//!
//! 提供 read_frame 函数，从实现了 Read trait 的读取器中
//! 逐帧读取 payload 并校验 CRC。

use std::io::{self, Read};

use super::constants::*;

/// 从 reader 读取一帧，返回 (payload, payload_offset_in_file)
/// payload_offset 是 payload 在文件中的起始位置（不含帧头）
pub fn read_frame<R: Read>(
    reader: &mut R,
    file_offset: &mut u64,
) -> io::Result<Option<(Vec<u8>, u64)>> {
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

    // 防 OOM/DoS：payload_len 来自不可信文件，未校验会让 vec![0u8; payload_len] 直接分配
    // 巨量内存（u32::MAX = 4GB，与已修的 binary_codec/decoding.rs 同形地雷）。
    const MAX_FRAME_PAYLOAD: usize = 1 << 28; // 256MB，远超单帧合理大小
    if payload_len > MAX_FRAME_PAYLOAD {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("frame payload too large: payload_len={payload_len}"),
        ));
    }

    let mut payload = vec![0u8; payload_len];
    reader.read_exact(&mut payload)?;
    *file_offset += payload_len as u64;

    let mut crc_buf = [0u8; 4];
    reader.read_exact(&mut crc_buf)?;
    *file_offset += 4;

    let expected_crc = u32::from_le_bytes(crc_buf);
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(&header[..]);
    hasher.update(&payload[..]);
    let full_crc = hasher.finalize();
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn make_frame(payload: &[u8]) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(&MAGIC.to_le_bytes());
        buf.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        buf.extend_from_slice(payload);
        let mut hasher = crc32fast::Hasher::new();
        hasher.update(&buf[..]);
        buf.extend_from_slice(&hasher.finalize().to_le_bytes());
        buf
    }

    #[test]
    fn read_valid_frame() {
        let payload = b"hello frame";
        let mut data = make_frame(payload);
        data.extend_from_slice(make_frame(b"second").as_slice());
        let mut offset = 0u64;
        let mut reader = Cursor::new(data);

        let (p1, off1) = read_frame(&mut reader, &mut offset).unwrap().unwrap();
        assert_eq!(p1, payload);
        assert_eq!(off1, FRAME_HEADER_SIZE as u64);
        assert_eq!(offset, (FRAME_HEADER_SIZE + payload.len() + FRAME_CRC_SIZE) as u64);

        let (p2, _) = read_frame(&mut reader, &mut offset).unwrap().unwrap();
        assert_eq!(p2, b"second");
    }

    /// EOF = 文件正常结束（Ok(None)）
    #[test]
    fn eof_returns_none() {
        let mut reader = Cursor::new(Vec::new());
        let mut offset = 0u64;
        assert!(read_frame(&mut reader, &mut offset).unwrap().is_none());
    }

    /// magic 错误 → InvalidData
    #[test]
    fn bad_magic_is_rejected() {
        let mut data = vec![0x00, 0x00, 0x00, 0x00];
        data.extend_from_slice(&[0u8; FRAME_HEADER_SIZE + FRAME_CRC_SIZE - 4]);
        let mut reader = Cursor::new(data);
        let mut offset = 0u64;
        let err = read_frame(&mut reader, &mut offset).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    /// 超大 payload_len（DoS 防护）→ InvalidData
    #[test]
    fn oversized_payload_rejected() {
        let mut header = Vec::new();
        header.extend_from_slice(&MAGIC.to_le_bytes());
        header.extend_from_slice(&((1 << 29) as u32).to_le_bytes()); // 512MB > 256MB 上限
        let mut reader = Cursor::new(header);
        let mut offset = 0u64;
        let err = read_frame(&mut reader, &mut offset).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    /// CRC 不匹配 → InvalidData
    #[test]
    fn crc_mismatch_rejected() {
        let mut frame = make_frame(b"payload");
        let n = frame.len();
        frame[n - 1] ^= 0xFF; // 破坏 CRC 最后一字节
        let mut reader = Cursor::new(frame);
        let mut offset = 0u64;
        let err = read_frame(&mut reader, &mut offset).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }
}
