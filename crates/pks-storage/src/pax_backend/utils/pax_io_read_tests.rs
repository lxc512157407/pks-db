//! pax_io_read.rs 错误分支补测（基线 39.67%）
//! read_pax_block_v3_from_slice 的 CRC/截断防护 + read_pax_block_from_slice 短输入。

mod v3_read_error_tests {
    use crate::pax_backend::utils::pax_io_read::{
        read_pax_block_from_slice, read_pax_block_v3_from_slice,
    };

    /// v3：data.len() < 4（CRC 前缀缺失）→ InvalidData
    #[test]
    fn v3_too_short_is_err() {
        assert!(read_pax_block_v3_from_slice(&[], 1, None).is_err());
        assert!(read_pax_block_v3_from_slice(&[0u8; 3], 1, None).is_err());
    }

    /// v3：CRC 不匹配 → InvalidData（损坏响亮报错）
    #[test]
    fn v3_crc_mismatch_is_err() {
        // 4B 假 CRC + 少量 payload（payload 本身格式未知也会在 CRC 检查前/后报错）
        let mut data = vec![0xDE, 0xAD, 0xBE, 0xEF];
        data.extend_from_slice(&[1, 2, 3, 4]);
        match read_pax_block_v3_from_slice(&data, 1, None) {
            Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::InvalidData),
            Ok(_) => panic!("CRC 不匹配应报错"),
        }
    }

    /// v4 帧的合法 CRC 往返（手工组 CRC 正确的帧 + 未知 payload → 解析错误但仍 InvalidData）
    #[test]
    fn v3_valid_crc_unknown_payload_is_err() {
        use crc32fast::Hasher;
        let payload = vec![0xFFu8; 32]; // 非 V3 块格式的随机 payload
        let mut hasher = Hasher::new();
        hasher.update(&payload);
        let crc = hasher.finalize();

        let mut data = crc.to_le_bytes().to_vec();
        data.extend_from_slice(&payload);
        // CRC 正确但 payload 非 V3 块格式 → 解析层报 InvalidData（非 CRC 错误）
        match read_pax_block_v3_from_slice(&data, 1, None) {
            Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::InvalidData),
            Ok(_) => panic!("CRC 不匹配应报错"),
        }
    }

    /// v2：data.len() < 4（data_count 缺失）→ InvalidData
    #[test]
    fn v2_too_short_is_err() {
        assert!(read_pax_block_from_slice(&[], 1, None).is_err());
        assert!(read_pax_block_from_slice(&[0u8; 2], 1, None).is_err());
    }
}
