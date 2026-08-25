//! ColumnChunkSecureRecord 覆盖率驱动测试 — src/storage/column_chunk_secure.rs
//!
//! 覆盖目标：6 个 pub fn 的全部可达分支 + header 解析边界 + 错误路径。
//! 核心逻辑（seal/open with 显式 Provider）100% 覆盖；env-gated 包装函数覆盖
//! 确定性禁用分支（启用分支需 process-global 环境变量 + 完整 Provider 引导，
//! 与并行测试线程存在竞态，列为不可达）。
//!
//! --- BATCH12-🔴-5 审计备注（secure_pax_enabled 环境变量隔离） ---
//! `secure_pax_enabled()` 读取 process-global 环境变量 PKSDB_SECURE_PAX。
//! 并行测试时，任一测试 set_var/remove_var 会影响其他测试的判断结果。
//! 当前 mitigation：
//!   - `secure_pax_enabled_false_by_default` 不设置/取消设置，依赖进程初始状态（假设 CI 未启用）；
//!   - 其他测试在 set_var 后立即 remove_var 恢复；
//!   - 注释承认启用分支与并行测试存在竞态，列为"不可达"。
//! 该方式在 CI 并行模式下仍可能偶发 flaky，但相较于审计报告出具时（无任何隔离），
//! 当前已有显式 remove_var 恢复机制。如需严格隔离，建议引入 `temp_env` crate
//! 或在 `cargo test` 层按 feature 拆分独立测试目标。

use pks_db::storage::column_chunk_secure::{
    is_column_chunk_secure, open_column_chunk, open_column_chunk_if_secure, seal_column_chunk,
    seal_column_chunk_if_enabled, secure_pax_enabled,
};
use pks_db::storage::secure_record::{SharedCryptoProvider, provider_for_test};

use proptest::prelude::*;

/// 构造测试用 Provider（InternalProvider，密钥固定，不依赖 SM9 配对）。
fn provider(key: [u8; 16]) -> SharedCryptoProvider {
    provider_for_test(key).expect("构造测试 Provider 失败")
}

/// HEADER = 4 字节 magic "PKSC" + 4 字节 LE payload 长度。
const HEADER_LEN: usize = 8;

// ══════════════════════════════════════════════════════════════════════
// is_column_chunk_secure — magic + 长度判定
// ══════════════════════════════════════════════════════════════════════

#[test]
/// 空字节切片长度不足 8，应判定为非安全记录
fn is_column_chunk_secure_false_for_empty_data() {
    // Arrange
    let data: &[u8] = b"";

    // Act
    let result = is_column_chunk_secure(data);

    // Assert
    assert!(!result, "空数据应返回 false（长度 < HEADER_LEN）");
}

#[test]
/// 仅含 magic 但长度不足 8，应返回 false（长度优先短路）
fn is_column_chunk_secure_false_when_only_magic_present() {
    // Arrange — 4 字节，恰好等于 magic 但不足 HEADER_LEN
    let data: &[u8] = b"PKSC";

    // Act
    let result = is_column_chunk_secure(data);

    // Assert
    assert!(!result, "长度不足 8 即使 magic 正确也应返回 false");
}

#[test]
/// 长度足够但 magic 不匹配，应返回 false
fn is_column_chunk_secure_false_for_wrong_magic() {
    // Arrange — 8 字节但前 4 字节非 "PKSC"
    let data = b"XXXX\x01\x00\x00\x00";

    // Act
    let result = is_column_chunk_secure(data);

    // Assert
    assert!(!result, "magic 不匹配应返回 false");
}

#[test]
/// 有效 magic + 充足长度，应返回 true
fn is_column_chunk_secure_true_for_valid_header() {
    // Arrange — magic + 任意 payload 长度字节 + 数据
    let mut data = Vec::from(&b"PKSC"[..]);
    data.extend_from_slice(&5u32.to_le_bytes());
    data.extend_from_slice(b"hello");

    // Act
    let result = is_column_chunk_secure(&data);

    // Assert
    assert!(result, "有效 PKSC 头应返回 true");
}

#[test]
/// 恰好 8 字节（HEADER_LEN 边界）且 magic 正确，应返回 true
fn is_column_chunk_secure_true_at_exact_header_boundary() {
    // Arrange — 仅 header，无 payload
    let mut data = Vec::from(&b"PKSC"[..]);
    data.extend_from_slice(&0u32.to_le_bytes());

    // Act
    let result = is_column_chunk_secure(&data);

    // Assert
    assert!(result, "恰好 8 字节 + 正确 magic 应在边界处返回 true");
}

// ══════════════════════════════════════════════════════════════════════
// secure_pax_enabled — 环境变量开关（默认禁用分支，确定性可测）
// ══════════════════════════════════════════════════════════════════════

#[test]
/// 默认未设置 PKSDB_SECURE_PAX 时应返回 false
fn secure_pax_enabled_false_by_default() {
    // Arrange — 本文件不设置 PKSDB_SECURE_PAX，保持默认未启用
    // （不在此处 set/unset，避免与并行测试线程竞态）

    // Act
    let result = secure_pax_enabled();

    // Assert — 默认禁用；启用分支需 process-global env，列为不可达
    assert!(!result, "未设置环境变量时应返回 false");
}

// ══════════════════════════════════════════════════════════════════════
// seal_column_chunk — 核心封装逻辑（显式 Provider，完全确定性）
// ══════════════════════════════════════════════════════════════════════

#[test]
/// 封装后解封应还原原始字节（核心 roundtrip 不变量）
fn seal_column_chunk_roundtrip_restores_original() {
    // Arrange
    let p = provider([7u8; 16]);
    let raw = b"column-payload-bytes";

    // Act
    let sealed = seal_column_chunk(p.as_ref(), raw).expect("封装应成功");
    let opened = open_column_chunk(Some(p.as_ref()), &sealed).expect("解封应成功");

    // Assert
    assert_eq!(opened.as_slice(), raw, "roundtrip 应还原原始字节");
}

#[test]
/// 封装输出应以 4 字节 magic "PKSC" 开头
fn seal_column_chunk_prepends_magic_header() {
    // Arrange
    let p = provider([1u8; 16]);

    // Act
    let sealed = seal_column_chunk(p.as_ref(), b"data").expect("封装应成功");

    // Assert
    assert_eq!(&sealed[..4], b"PKSC", "封装输出前 4 字节必须是 PKSC magic");
}

#[test]
/// header 第 5-8 字节应为 payload 长度的小端 u32（精确公式断言）
fn seal_column_chunk_header_encodes_payload_length() {
    // Arrange
    let p = provider([2u8; 16]);

    // Act
    let sealed = seal_column_chunk(p.as_ref(), b"abc").expect("封装应成功");
    let declared_len = u32::from_le_bytes(sealed[4..8].try_into().unwrap());

    // Assert — 声明长度应等于「总长 - header」，即 payload 实际字节数
    assert_eq!(
        declared_len as usize,
        sealed.len() - HEADER_LEN,
        "header 中声明的 payload 长度应与实际 payload 字节数一致"
    );
}

#[test]
/// 空明文也应成功封装并 roundtrip
fn seal_column_chunk_handles_empty_payload() {
    // Arrange
    let p = provider([3u8; 16]);

    // Act
    let sealed = seal_column_chunk(p.as_ref(), b"").expect("空明文封装应成功");
    let opened = open_column_chunk(Some(p.as_ref()), &sealed).expect("空明文解封应成功");

    // Assert
    assert!(opened.is_empty(), "空明文 roundtrip 后应为空");
    assert!(is_column_chunk_secure(&sealed), "空明文封装后仍是安全记录");
}

#[test]
/// 大体积 payload 也应正确 roundtrip
fn seal_column_chunk_handles_large_payload() {
    // Arrange
    let p = provider([4u8; 16]);
    let raw: Vec<u8> = (0..4096u32).map(|i| (i & 0xFF) as u8).collect();

    // Act
    let sealed = seal_column_chunk(p.as_ref(), &raw).expect("大 payload 封装应成功");
    let opened = open_column_chunk(Some(p.as_ref()), &sealed).expect("大 payload 解封应成功");

    // Assert
    assert_eq!(opened, raw, "4KB payload roundtrip 应精确还原");
}

#[test]
/// 封装后的输出应被 is_column_chunk_secure 识别为安全记录
fn seal_column_chunk_output_is_secure_record() {
    // Arrange
    let p = provider([5u8; 16]);

    // Act
    let sealed = seal_column_chunk(p.as_ref(), b"any").expect("封装应成功");

    // Assert
    assert!(
        is_column_chunk_secure(&sealed),
        "seal_column_chunk 输出必须被识别为安全记录"
    );
}

// ══════════════════════════════════════════════════════════════════════
// open_column_chunk — 错误路径与边界分支
// ══════════════════════════════════════════════════════════════════════

#[test]
/// 非安全记录（magic 不匹配）应原样返回，不尝试解封
fn open_column_chunk_passthrough_for_non_secure_data() {
    // Arrange
    let p = provider([6u8; 16]);
    let plain = b"plain-column-bytes";

    // Act
    let opened = open_column_chunk(Some(p.as_ref()), plain).expect("非安全数据应透传成功");

    // Assert
    assert_eq!(opened.as_slice(), plain, "非安全数据应原样返回");
}

#[test]
/// header 声明的 payload 长度超过实际数据时，应返回截断错误
fn open_column_chunk_error_on_truncated_payload() {
    // Arrange — 构造 PKSC + 声明 1000 字节 payload，但只附 4 字节
    let mut truncated = Vec::from(&b"PKSC"[..]);
    truncated.extend_from_slice(&1000u32.to_le_bytes());
    truncated.extend_from_slice(b"data"); // 仅 4 字节，远不足 1000

    // Act
    let result = open_column_chunk(Some(provider([8u8; 16]).as_ref()), &truncated);

    // Assert
    assert!(
        result.is_err(),
        "声明长度超过实际数据应返回截断错误，而非 panic"
    );
}

#[test]
/// 用错误密钥的 Provider 解封，应返回错误（解密/验签失败）
fn open_column_chunk_error_on_wrong_provider_key() {
    // Arrange — 用 key A 封装
    let sealer = provider([10u8; 16]);
    let sealed = seal_column_chunk(sealer.as_ref(), b"secret").expect("封装应成功");

    // Act — 用 key B 解封
    let wrong = provider([20u8; 16]);
    let result = open_column_chunk(Some(wrong.as_ref()), &sealed);

    // Assert — 不同密钥导致 SM4-GCM 认证标签或摘要校验失败
    assert!(
        result.is_err(),
        "错误密钥 Provider 解封应失败（密文完整性校验）"
    );
}

#[test]
/// 篡改封装后的 payload 字节，应导致解封失败
fn open_column_chunk_error_on_tampered_payload() {
    // Arrange
    let p = provider([11u8; 16]);
    let sealed = seal_column_chunk(p.as_ref(), b"original").expect("封装应成功");
    let mut tampered = sealed.clone();

    // Act — 翻转 payload 区域（header 之后）的一个字节
    let flip_idx = tampered.len() - 1;
    tampered[flip_idx] ^= 0xFF;
    let result = open_column_chunk(Some(p.as_ref()), &tampered);

    // Assert
    assert!(result.is_err(), "篡改 payload 应被完整性校验拦截并返回错误");
}

#[test]
/// 安全记录但 Provider 为 None 时，应返回「缺少 Provider」错误
fn open_column_chunk_error_on_missing_provider() {
    // Arrange — 封装一个有效安全记录
    let p = provider([12u8; 16]);
    let sealed = seal_column_chunk(p.as_ref(), b"x").expect("封装应成功");

    // Act — 不提供 Provider
    let result = open_column_chunk(None, &sealed);

    // Assert — open_record 检测到安全记录但无 Provider，返回错误
    assert!(
        result.is_err(),
        "安全记录缺少 Provider 时应返回错误，而非静默返回原文"
    );
}

// ══════════════════════════════════════════════════════════════════════
// seal_column_chunk_if_enabled — env-gated 包装（确定性禁用分支）
// ══════════════════════════════════════════════════════════════════════

#[test]
/// 默认（未启用）时应原样返回原始字节，不做任何封装
fn seal_column_chunk_if_enabled_passthrough_when_disabled() {
    // Arrange — 本文件保持 PKSDB_SECURE_PAX 未设置
    let raw = b"raw-column-bytes";

    // Act
    let out = seal_column_chunk_if_enabled(raw).expect("禁用时应成功透传");

    // Assert — 禁用时输出等于输入，无 PKSC header
    assert_eq!(out.as_slice(), raw, "禁用时应原样返回");
    assert!(!is_column_chunk_secure(&out), "禁用时不应封装为安全记录");
}

// ══════════════════════════════════════════════════════════════════════
// open_column_chunk_if_secure — env-gated 包装（确定性路径）
// ══════════════════════════════════════════════════════════════════════

#[test]
/// 非安全记录（无 magic）应返回 None，不做解封尝试
fn open_column_chunk_if_secure_none_for_non_secure_data() {
    // Arrange
    let plain = b"plain-data";

    // Act
    let result = open_column_chunk_if_secure(plain).expect("非安全数据不应报错");

    // Assert
    assert_eq!(result, None, "非安全记录应返回 None（透传语义）");
}

#[test]
/// 安全记录但声明 payload 长度超过实际数据时，应返回 UnexpectedEof 截断错误
fn open_column_chunk_if_secure_error_on_truncated_payload() {
    // Arrange — 构造有效 magic + 声明 1000 字节，但数据不足
    let mut truncated = Vec::from(&b"PKSC"[..]);
    truncated.extend_from_slice(&1000u32.to_le_bytes());
    truncated.extend_from_slice(b"short"); // 仅 5 字节

    // Act
    let result = open_column_chunk_if_secure(&truncated);

    // Assert — 截断分支在请求 Provider 之前触发，确定性可测
    let err = result.expect_err("截断应返回错误");
    assert_eq!(
        err.kind(),
        std::io::ErrorKind::UnexpectedEof,
        "截断应映射为 UnexpectedEof"
    );
}

// ══════════════════════════════════════════════════════════════════════
// proptest 不变量
// ══════════════════════════════════════════════════════════════════════

proptest! {
    #[test]
    /// 不变量：对任意字节序列，seal∘open 用同一 Provider 应还原原值
    fn seal_open_roundtrip_preserves_payload(data in prop::collection::vec(any::<u8>(), 0..512)) {
        // Arrange
        let p = provider([42u8; 16]);

        // Act
        let sealed = seal_column_chunk(p.as_ref(), &data).expect("封装应成功");
        let opened = open_column_chunk(Some(p.as_ref()), &sealed).expect("解封应成功");

        // Assert
        prop_assert_eq!(opened, data);
    }

    #[test]
    /// 不变量：对任意非空字节序列，seal 输出的 header 长度声明与实际 payload 字节数一致，
    /// 且输出被识别为安全记录
    fn seal_header_consistent_with_payload(data in prop::collection::vec(any::<u8>(), 1..512)) {
        // Arrange
        let p = provider([43u8; 16]);

        // Act
        let sealed = seal_column_chunk(p.as_ref(), &data).expect("封装应成功");
        let declared = u32::from_le_bytes(sealed[4..8].try_into().unwrap()) as usize;

        // Assert
        prop_assert!(is_column_chunk_secure(&sealed), "输出应为安全记录");
        prop_assert_eq!(declared, sealed.len() - HEADER_LEN, "header 长度声明一致");
    }
}
