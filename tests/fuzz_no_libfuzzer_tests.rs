//! 非 libFuzzer 模糊测试（CI 友好）
//!
//! 这些测试用 proptest 替代 cargo-fuzz，在普通 `cargo test` 下运行。
//! 每个测试模拟 libFuzzer 的行为：随机生成畸形输入，验证不 panic。
//!
//! 与 `fuzz/fuzz_targets/` 的关系：
//! - `fuzz/` 需要 nightly + libFuzzer，覆盖率引导（找更多 bug）
//! - 本文件用 stable + proptest，CI 直接跑（保底回归）
//!
//! 运行：`cargo test --test fuzz_no_libfuzzer`

use std::str::FromStr;

use pks_db::protocol::{parse_filter, DsqpOperation, DsqpRequest, DsqpResponse};
use pks_db::storage::binary_codec::decode_value_from_bytes;
use pks_db::storage::bitcask::format::decode_record;
// plan46 §4.6：v4 读路径已删（120/120 迁移完成），fuzz 意图"块解码不 panic"
// 改指现行 v5 解码器——现行路径的鲁棒性才是要锁的
use pks_db::storage::pax_backend::utils::read_pax_block_v5_from_slice as read_pax_block_from_slice;
use pks_db::storage::wal::reader::WalReader;
use proptest::prelude::*;

// ═══════════════════════════════════════════════════════════
//  1. DSQP JSON 反序列化不 panic
// ═══════════════════════════════════════════════════════════

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// 任意字节作为 JSON → DsqpRequest 反序列化不 panic
    #[test]
    fn fuzz_dsqp_request_json_no_panic(bytes in prop::collection::vec(any::<u8>(), 0..256)) {
        let s = String::from_utf8_lossy(&bytes);
        let _: Result<DsqpRequest, _> = serde_json::from_str(&s);
        // 不管成功失败，不 panic 即可
    }

    /// 任意字节作为 JSON → DsqpResponse 反序列化不 panic
    #[test]
    fn fuzz_dsqp_response_json_no_panic(bytes in prop::collection::vec(any::<u8>(), 0..256)) {
        let s = String::from_utf8_lossy(&bytes);
        let _: Result<DsqpResponse, _> = serde_json::from_str(&s);
    }
}

// ═══════════════════════════════════════════════════════════
//  2. DsqpOperation FromStr 不 panic + Display 幂等
// ═══════════════════════════════════════════════════════════

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// 任意字符串 → DsqpOperation::from_str 不 panic
    #[test]
    fn fuzz_operation_fromstr_no_panic(s in ".{0,64}") {
        if let Ok(op) = DsqpOperation::from_str(&s) {
            // Display→FromStr 幂等性
            let display = op.to_string();
            let roundtrip = DsqpOperation::from_str(&display);
            prop_assert!(
                roundtrip.is_ok(),
                "Display→FromStr 非幂等：op={:?} display={}", op, display
            );
            if let Ok(rt) = roundtrip {
                prop_assert_eq!(rt, op, "Display→FromStr 往返值不同");
            }
        }
    }
}

// ═══════════════════════════════════════════════════════════
//  3. WAL 二进制解码不 panic
// ═══════════════════════════════════════════════════════════

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// 任意字节流 → WalReader::from_bytes 不 panic、不无限循环
    #[test]
    fn fuzz_wal_decode_no_panic(bytes in prop::collection::vec(any::<u8>(), 0..512)) {
        let input_len = bytes.len();
        // 从字节流逐条解码——每条要么 Ok 要么 Err，不能 panic。
        //
        // 死循环上界证明：每次 next() 若调用 read_record_len，必使 pos += 4
        // （read_record_len 在返回 Ok/Err-record-truncated 前已推进 4 字节；
        // 仅 pos+4 > len 时 next() 直接返回 None 终止）。
        // 因此 entry 总数 ≤ ceil(len / 4) + 1，超出即为真死循环。
        let upper_bound = input_len / 4 + 1;
        let mut count = 0;
        for entry in WalReader::from_bytes(bytes) {
            let _is_ok = entry.is_ok();
            count += 1;
            prop_assert!(
                count <= upper_bound,
                "WAL 解码器疑似死循环：{} 字节产出 {} 条 entry（上界 {}）",
                input_len, count, upper_bound
            );
        }
    }
}

// ═══════════════════════════════════════════════════════════
//  4. 特定畸形输入回归
// ═══════════════════════════════════════════════════════════

/// 空字符串不 panic
#[test]
fn fuzz_empty_string_dsqp() {
    let _: Result<DsqpRequest, _> = serde_json::from_str("");
    let _: Result<DsqpResponse, _> = serde_json::from_str("");
}

/// 空字节不 panic
#[test]
fn fuzz_empty_bytes_wal() {
    for entry in WalReader::from_bytes(vec![]) {
        let _ = entry.is_ok();
    }
}

/// 单字节不 panic
#[test]
fn fuzz_single_byte_wal() {
    for entry in WalReader::from_bytes(vec![0xFF]) {
        let _ = entry.is_ok();
    }
}

/// 全 0xFF 不 panic（常见 fuzz 发现的 OOB 触发输入）
#[test]
fn fuzz_all_ffi_wal() {
    let data = vec![0xFF; 64];
    for entry in WalReader::from_bytes(data) {
        let _ = entry.is_ok();
    }
}

/// 巨大 length 字段不 panic / 不 OOM（WAL 帧头 4 字节 length 字段被设为 u32::MAX）
#[test]
fn fuzz_huge_length_wal() {
    // WAL 帧格式：[len:4 LE][...], 构造 len=u32::MAX 但实际只有少量数据
    let mut data = vec![];
    data.extend_from_slice(&u32::MAX.to_le_bytes()); // len = 4GB
    data.extend_from_slice(&[0; 8]); // 但只有 8 字节实际数据
    for entry in WalReader::from_bytes(data) {
        let _ = entry.is_ok();
    }
}

// ═══════════════════════════════════════════════════════════
//  5. bitcask 记录解码不 panic
// ═══════════════════════════════════════════════════════════

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn fuzz_bitcask_record_no_panic(bytes in prop::collection::vec(any::<u8>(), 0..512)) {
        let _ = decode_record(&bytes);
    }
}

// ═══════════════════════════════════════════════════════════
//  6. PAX 列存块解码不 panic
// ═══════════════════════════════════════════════════════════

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn fuzz_pax_block_no_panic(bytes in prop::collection::vec(any::<u8>(), 0..512)) {
        for num_columns in [1usize, 2, 4, 8] {
            // projected=None：全列解码路径（投影子集语义由专测覆盖）
            let _ = read_pax_block_from_slice(&bytes, num_columns, None); // v5 返回 (PaxBlock, usize)，不 panic 即通过
        }
    }
}

// ═══════════════════════════════════════════════════════════
//  7. 过滤表达式解析不 panic
// ═══════════════════════════════════════════════════════════

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn fuzz_filter_parse_no_panic(bytes in prop::collection::vec(any::<u8>(), 0..256)) {
        if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) {
            let _ = parse_filter("fuzz_key", &v);
        }
    }
}

// ═══════════════════════════════════════════════════════════
//  8. CompactValue 二进制解码不 panic
// ═══════════════════════════════════════════════════════════

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn fuzz_compact_value_no_panic(bytes in prop::collection::vec(any::<u8>(), 0..512)) {
        // 单值解码——返回 None 表示畸形输入，不 panic 即可
        let _ = decode_value_from_bytes(&bytes);
        // 手动批量解码：从 offset 0 开始逐值跳过，验证不 panic、不无限循环
        let mut pos = 0usize;
        let mut count = 0u32;
        while pos < bytes.len() {
            count += 1;
            prop_assert!(count <= 1000, "CompactValue 解码疑似死循环");
            match decode_value_from_bytes(&bytes[pos..]) {
                Some((_, consumed)) => {
                    if consumed == 0 {
                        break;
                    }
                    pos += consumed;
                }
                None => break,
            }
        }
    }
}

// ═══════════════════════════════════════════════════════════
//  9. SQL 解析不 panic（需 sql-compat feature）
// ═══════════════════════════════════════════════════════════

#[cfg(feature = "sql-compat")]
proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn fuzz_sql_parse_no_panic(s in ".{0,128}") {
        let _ = pks_db::sql_compat::parser::parse_sql(&s);
    }
}

// ═══════════════════════════════════════════════════════════
//  10. SM9 密钥解码不 panic（需 crypto-gm feature）
// ═══════════════════════════════════════════════════════════

#[cfg(feature = "crypto-gm")]
proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn fuzz_sm9_key_no_panic(bytes in prop::collection::vec(any::<u8>(), 0..64)) {
        let _ = pks_db::crypto::Sm9MasterKey::from_private_key(&bytes);
    }
}

// ═══════════════════════════════════════════════════════════
//  11. SQL 解析字符边界回归（2026-10-20 proptest 种子固化：
//  最小化输入 "''隆𦫂#''" 触发 char-boundary panic，
//  修复前用于定位，修复后作为永久回归锚点）
// ═══════════════════════════════════════════════════════════

#[test]
#[cfg(feature = "sql-compat")]
fn fuzz_sql_parse_char_boundary_seed_regression() {
    let s = "''隆\u{98b82}#''";
    let _ = pks_db::sql_compat::parser::parse_sql(s);
}
