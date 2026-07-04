//! Delta payload 编解码回归测试 — 锁定 silent data corruption 修复
//!
//! Bug 1（已修复）：encode 在 RLE 不收益时直接回送 raw，但 decode 仅凭
//! starts_with(MAGIC=b"PDR2") 判定。raw 恰好以 MAGIC 开头时会被误判为 delta
//! 载荷，静默损坏成别的内容。
//! Bug 2（已修复）：decode 只校验输出长度，未校验输入完整消费，
//! "合法 runs + 尾部垃圾"被静默接受。

use pks_db::storage::pax_incremental::delta::{decode_delta_payload, encode_delta_payload};

const MAGIC: &[u8; 4] = b"PDR2";

// ==================== Bug 1: MAGIC 假阳性 silent corruption ====================

/// raw 以 MAGIC 开头时，roundtrip 必须完整恢复（不能静默损坏）。
/// 旧实现：encode 回送 raw，decode 误判为 delta 载荷 → 数据损坏。
#[test]
fn magic_prefix_raw_roundtrips_correctly() {
    let mut raw = Vec::new();
    raw.extend_from_slice(MAGIC);
    // 凑成看起来像合法 delta header 的字节（旧实现会按此误解析）
    raw.extend_from_slice(&[
        0x01, 0x05, 0x00, 0x00, 0x00, // TAG_RUN_LENGTH, original_len=5
        0x01, 0x00, 0x00, 0x00,       // run_count=1
        0x01, 0x05, 0x00, 0x00, 0x00, // Repeat run, len=5
        b'A',                          // repeat byte
        b'X', b'Y', b'Z',             // 额外用户字节
    ]);

    let encoded = encode_delta_payload(&raw);
    let decoded = decode_delta_payload(&encoded).expect("decode should succeed");
    assert_eq!(
        decoded, raw,
        "以 MAGIC 开头的 raw 必须 roundtrip 正确（修复前会静默损坏成 'AAAAA'）"
    );
}

/// 另一组以 MAGIC 开头的随机数据，验证不被误判。
#[test]
fn magic_prefix_random_data_roundtrips() {
    let mut raw = MAGIC.to_vec();
    raw.extend_from_slice(&[0x42; 50]);
    let encoded = encode_delta_payload(&raw);
    let decoded = decode_delta_payload(&encoded).expect("decode ok");
    assert_eq!(decoded, raw);
}

/// 短的以 MAGIC 开头数据（刚好 4 字节）。
#[test]
fn magic_only_raw_roundtrips() {
    let raw = MAGIC.to_vec();
    let encoded = encode_delta_payload(&raw);
    let decoded = decode_delta_payload(&encoded).expect("decode ok");
    assert_eq!(decoded, raw);
}

// ==================== Bug 2: 尾部完整性 ====================

/// delta 载荷追加尾部垃圾应被拒绝（旧行为：静默接受）。
#[test]
fn decode_rejects_trailing_garbage() {
    // 高重复数据 → RLE 收益 → 走 delta 格式（以 MAGIC 开头）
    let raw = vec![b'A'; 100];
    let encoded = encode_delta_payload(&raw);
    assert!(encoded.starts_with(MAGIC), "应走 delta 编码");

    let mut tampered = encoded.clone();
    tampered.extend_from_slice(&[0xFF; 10]);
    let result = decode_delta_payload(&tampered);
    assert!(
        result.is_err(),
        "有尾部垃圾的 delta 载荷应被拒绝，得到: {:?}", result.ok()
    );
}

/// 正常 delta roundtrip 仍正确（RLE 收益）。
#[test]
fn normal_delta_roundtrip_high_repetition() {
    let mut raw = Vec::new();
    raw.extend_from_slice(&[b'X'; 50]);
    raw.extend_from_slice(b"hello");
    raw.extend_from_slice(&[b'Y'; 50]);

    let encoded = encode_delta_payload(&raw);
    let decoded = decode_delta_payload(&encoded).expect("decode ok");
    assert_eq!(decoded, raw);
}

/// 低重复数据（RLE 不收益，不以 MAGIC 开头）→ encode 回送 raw，decode 返回 raw。
#[test]
fn low_repetition_non_magic_raw_passes_through() {
    let raw = b"abcdefghijklmnopqrstuvwxyz".to_vec();
    let encoded = encode_delta_payload(&raw);
    let decoded = decode_delta_payload(&encoded).expect("decode ok");
    assert_eq!(decoded, raw);
}

/// 空数据 roundtrip。
#[test]
fn empty_payload_roundtrips() {
    let raw: Vec<u8> = vec![];
    let encoded = encode_delta_payload(&raw);
    let decoded = decode_delta_payload(&encoded).expect("decode ok");
    assert_eq!(decoded, raw);
}

// ==================== 畸形载荷拒绝 ====================

/// 截断 header 应报错。
#[test]
fn decode_rejects_truncated_header() {
    let mut bad = MAGIC.to_vec();
    bad.extend_from_slice(&[0x01]); // 只有 tag，不够 13 字节 header
    assert!(decode_delta_payload(&bad).is_err());
}

/// 不支持的 tag 应报错。
#[test]
fn decode_rejects_unsupported_tag() {
    let mut bad = MAGIC.to_vec();
    bad.push(0x09); // 非 TAG_RUN_LENGTH
    bad.extend_from_slice(&[0u8; 8]); // 凑够 header
    assert!(decode_delta_payload(&bad).is_err());
}
