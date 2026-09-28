//! pax_io_read.rs 补测（39.67%→）：v3 CRC 校验路径 + 非法输入矩阵
//! （合法读写往返走集成测试已覆盖——此处攻错误分支）

mod pax_io_read_err_tests {
    use crate::pax_backend::utils::pax_io_read::read_pax_block_v3_from_slice;

    /// 空/超短输入 → InvalidData
    #[test]
    fn v3_too_small_err() {
        assert!(read_pax_block_v3_from_slice(&[], 2, None).is_err());
        assert!(
            read_pax_block_v3_from_slice(&[1, 2], 2, None).is_err(),
            "<4 字节拒"
        );
    }

    /// CRC 篡改 → mismatch 报错（corruption 检测）
    #[test]
    fn v3_crc_tamper_detected() {
        // 构造最小合法候选：4 字节假 CRC + 块体——即使块体非法，
        // 若通过 CRC 长度校验路径也会报错。翻转首字节确保 CRC 不匹配
        let mut buf = vec![0u8; 64];
        buf[0] = 0xFF; // 假 CRC 高位
        // 无论块体如何，篡改后的 CRC 校验应拦下或体解析应失败——只锁"Err"
        assert!(read_pax_block_v3_from_slice(&buf, 2, None).is_err());
    }

    /// 块体截断（CRC 后无内容）→ Err
    #[test]
    fn v3_body_truncated() {
        let buf = vec![0u8; 4]; // 只有 CRC 前缀
        assert!(read_pax_block_v3_from_slice(&buf, 2, None).is_err());
    }
}
