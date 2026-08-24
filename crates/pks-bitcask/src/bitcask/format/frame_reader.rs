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
