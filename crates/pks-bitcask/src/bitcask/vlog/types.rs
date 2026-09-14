//! vLog 常量定义与 VLogRef 类型
//!
//! KV 分离层（WiscKey 风格）中 vLog 引用的编码和解码。
//! - 大 value（>= SEPARATION_THRESHOLD）写入独立 vLog segment
//! - journal 中只存 VLogRef：[segment_id:u16][vlog_offset:u32][value_len:u32]
//! - 小 value 保持内联存储

/// 大 value 分离阈值（4KB）
pub const SEPARATION_THRESHOLD: usize = 4096;

/// vLog 引用大小：segment_id(2) + offset(4) + value_len(4) = 10 bytes
pub const VLOG_REF_SIZE: usize = 10;

/// vLog 引用：指向 segment 中的 value
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VLogRef {
    pub segment_id: u16,
    pub offset: u32,
    pub value_len: u32,
}

impl VLogRef {
    /// 编码为字节（10 bytes）
    pub fn encode(&self) -> [u8; VLOG_REF_SIZE] {
        let mut buf = [0u8; VLOG_REF_SIZE];
        buf[0..2].copy_from_slice(&self.segment_id.to_le_bytes());
        buf[2..6].copy_from_slice(&self.offset.to_le_bytes());
        buf[6..10].copy_from_slice(&self.value_len.to_le_bytes());
        buf
    }

    /// 从字节解码
    pub fn decode(buf: &[u8]) -> Option<Self> {
        if buf.len() < VLOG_REF_SIZE {
            return None;
        }
        Some(VLogRef {
            segment_id: u16::from_le_bytes([buf[0], buf[1]]),
            offset: u32::from_le_bytes([buf[2], buf[3], buf[4], buf[5]]),
            value_len: u32::from_le_bytes([buf[6], buf[7], buf[8], buf[9]]),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vlog_ref_encode_decode_roundtrip() {
        let r = VLogRef {
            segment_id: 0xBEEF,
            offset: 0x1234_5678,
            value_len: 0x0000_ABCD,
        };
        let buf = r.encode();
        assert_eq!(buf.len(), VLOG_REF_SIZE);
        let d = VLogRef::decode(&buf).unwrap();
        assert_eq!(d.segment_id, 0xBEEF);
        assert_eq!(d.offset, 0x1234_5678);
        assert_eq!(d.value_len, 0x0000_ABCD);
    }

    #[test]
    fn vlog_ref_decode_too_short_is_none() {
        assert!(VLogRef::decode(&[0u8; 9]).is_none());
        assert!(VLogRef::decode(&[]).is_none());
    }

    #[test]
    fn separation_threshold_is_4k() {
        assert_eq!(SEPARATION_THRESHOLD, 4096);
        assert_eq!(VLOG_REF_SIZE, 10);
    }
}
