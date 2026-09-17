//! column_chunk_secure.rs 覆盖率测试 — PAX 列块安全封装
//!
//! 对标 src/storage/column_chunk_secure.rs：
//! - is_column_chunk_secure(data)：判断是否为安全封装格式（magic "PKSC" + 8B header）
//! - secure_pax_enabled()：检查 PKSDB_SECURE_PAX=1 环境变量
//! - seal_column_chunk_if_enabled(raw)：环境感知封装，未启用时原样返回
//! - open_column_chunk_if_secure(data)：环境感知解封，普通列块返回 None
//! - seal_column_chunk(provider, raw)：使用指定 Provider 封装列块
//! - open_column_chunk(provider, data)：使用指定 Provider 解封列块
//!
//! 测试策略：每个函数覆盖正常路径 + 边界 + 错误路径。
//!
//! 双面运行（§11.48 审计修正：原文件级 cfg 曾把 10 个不依赖 provider 的
//! 纯函数测试一并关闭，而 CI 无 pks-storage 的 crypto-gm 面 job，覆盖丢失）：
//! - 依赖 provider_for_test 的用例逐个 `#[cfg(feature = "crypto-gm")]`——
//!   provider_for_test 在该 feature 关闭时返回 StorageError（fail-fast 非
//!   降级，selector.rs 设计），默认面跑必 panic。
//! - 纯函数 / env 开关 / 无 provider 错误路径用例双面运行。
//! - seal_if_enabled_no_provider_returns_error 移至独立文件：本文件的
//!   full_roundtrip 会固化 PAX_PROVIDER 进程缓存，缓存命中时不查环境变量。

use pks_storage::column_chunk_secure::*;
#[cfg(feature = "crypto-gm")]
use pks_bitcask::secure_record::provider_for_test;
use serial_test::serial;

// ═══════════════════════════════════════════════════════════════
// is_column_chunk_secure
// ═══════════════════════════════════════════════════════════════

/// 数据短于 header 长度（8B）应返回 false。
#[test]
fn is_secure_short_data_returns_false() {
    assert!(!is_column_chunk_secure(b"short"));
    assert!(!is_column_chunk_secure(b""));
}

/// magic 不匹配应返回 false。
#[test]
fn is_secure_wrong_magic_returns_false() {
    let data = [0u8; 16];
    assert!(!is_column_chunk_secure(&data));
}

/// 正确 magic 且长度 >= 8 应返回 true。
#[test]
#[cfg(feature = "crypto-gm")]
fn is_secure_correct_magic_returns_true() {
    let provider = provider_for_test([1u8; 16]).expect("创建 test provider 失败");
    let sealed = seal_column_chunk(provider.as_ref(), b"payload").expect("封装失败");
    assert!(is_column_chunk_secure(&sealed));
}

// ═══════════════════════════════════════════════════════════════
// secure_pax_enabled（env var 依赖，需 serial）
// ═══════════════════════════════════════════════════════════════

/// 未设置环境变量时应返回 false。
#[test]
#[serial]
fn secure_pax_disabled_by_default() {
    unsafe { std::env::remove_var("PKSDB_SECURE_PAX") };
    assert!(!secure_pax_enabled());
}

/// 设置 PKSDB_SECURE_PAX=1 时应返回 true。
#[test]
#[serial]
fn secure_pax_enabled_when_env_set() {
    unsafe { std::env::set_var("PKSDB_SECURE_PAX", "1") };
    assert!(secure_pax_enabled());
    unsafe { std::env::remove_var("PKSDB_SECURE_PAX") };
}

/// 设置非 "1" 值时应返回 false。
#[test]
#[serial]
fn secure_pax_disabled_when_env_not_one() {
    unsafe { std::env::set_var("PKSDB_SECURE_PAX", "0") };
    assert!(!secure_pax_enabled());
    unsafe { std::env::remove_var("PKSDB_SECURE_PAX") };
}

// ═══════════════════════════════════════════════════════════════
// seal_column_chunk + open_column_chunk 往返
// ═══════════════════════════════════════════════════════════════

/// 正常数据 seal→open 应还原原始字节。
#[test]
#[cfg(feature = "crypto-gm")]
fn seal_open_roundtrip_normal_data() {
    let provider = provider_for_test([2u8; 16]).expect("创建 provider 失败");
    let raw = b"hello column chunk";
    let sealed = seal_column_chunk(provider.as_ref(), raw).expect("封装失败");
    assert!(is_column_chunk_secure(&sealed));
    let opened = open_column_chunk(Some(provider.as_ref()), &sealed).expect("解封失败");
    assert_eq!(opened, raw);
}

/// 空数据 seal→open 应正确往返。
#[test]
#[cfg(feature = "crypto-gm")]
fn seal_open_roundtrip_empty_data() {
    let provider = provider_for_test([3u8; 16]).expect("创建 provider 失败");
    let raw = b"";
    let sealed = seal_column_chunk(provider.as_ref(), raw).expect("封装空数据失败");
    assert!(is_column_chunk_secure(&sealed));
    let opened = open_column_chunk(Some(provider.as_ref()), &sealed).expect("解封失败");
    assert_eq!(opened, raw);
}

/// 二进制数据（含 0x00）seal→open 应正确往返。
#[test]
#[cfg(feature = "crypto-gm")]
fn seal_open_roundtrip_binary_data() {
    let provider = provider_for_test([4u8; 16]).expect("创建 provider 失败");
    let raw: Vec<u8> = (0..=255).collect();
    let sealed = seal_column_chunk(provider.as_ref(), &raw).expect("封装失败");
    let opened = open_column_chunk(Some(provider.as_ref()), &sealed).expect("解封失败");
    assert_eq!(opened, raw);
}

/// seal 后的数据应包含 magic header "PKSC" 和扩展的长度。
#[test]
#[cfg(feature = "crypto-gm")]
fn seal_produces_valid_format() {
    let provider = provider_for_test([5u8; 16]).expect("创建 provider 失败");
    let raw = b"test payload data";
    let sealed = seal_column_chunk(provider.as_ref(), raw).expect("封装失败");
    // 至少 8 字节 header (magic 4B + payload_len 4B) + sealed payload
    assert!(sealed.len() > 8);
    assert_eq!(&sealed[..4], b"PKSC");
}

// ═══════════════════════════════════════════════════════════════
// open_column_chunk — 错误路径
// ═══════════════════════════════════════════════════════════════

/// open 非 secure 数据应原样返回（passthrough）。
#[test]
fn open_non_secure_data_passthrough() {
    let raw = b"plain bytes not sealed";
    let result = open_column_chunk(None, raw).expect("不应报错");
    assert_eq!(result, raw);
}

/// open 截断的 secure 数据（header 声明的 payload_len 超过实际长度）应返回错误。
#[test]
#[cfg(feature = "crypto-gm")]
fn open_truncated_secure_data_returns_error() {
    let provider = provider_for_test([6u8; 16]).expect("创建 provider 失败");
    let raw = b"some data";
    let sealed = seal_column_chunk(provider.as_ref(), raw).expect("封装失败");
    // 截断 sealed 数据，让 payload_len 指向不存在的字节
    let truncated = &sealed[..sealed.len() - 1];
    let result = open_column_chunk(Some(provider.as_ref()), truncated);
    assert!(result.is_err(), "截断的 secure 数据应返回错误");
}

// ═══════════════════════════════════════════════════════════════
// seal_column_chunk_if_enabled（env var 依赖，需 serial）
// ═══════════════════════════════════════════════════════════════

/// 未启用 secure_pax 时应原样返回数据（passthrough）。
#[test]
#[serial]
fn seal_if_enabled_disabled_returns_raw() {
    unsafe { std::env::remove_var("PKSDB_SECURE_PAX") };
    let raw = b"raw bytes";
    let result = seal_column_chunk_if_enabled(raw).expect("不应报错");
    assert_eq!(result, raw);
}

/// 完整启用 secure_pax + secure_record + SM4 key 时应成功封装并解封。
/// 覆盖 seal_column_chunk_if_enabled 和 open_column_chunk_if_secure 的启用路径。
#[test]
#[cfg(feature = "crypto-gm")]
#[serial]
fn seal_and_open_if_enabled_full_roundtrip() {
    // Arrange：配置完整环境（SM4 key = 16 字节十六进制 = 32 字符）
    unsafe {
        std::env::set_var("PKSDB_SECURE_PAX", "1");
        std::env::set_var("PKSDB_SECURE_RECORD", "1");
        std::env::set_var("PKSDB_CRYPTO_PROVIDER", "internal");
        std::env::set_var("PKSDB_SM4_KEY", "0102030405060708090a0b0c0d0e0f10");
    }

    // Act：seal_column_chunk_if_enabled 应走封装路径
    let raw = b"payload bytes for full roundtrip";
    let sealed = seal_column_chunk_if_enabled(raw).expect("启用路径封装失败");
    assert!(is_column_chunk_secure(&sealed), "应产生 secure 格式");

    // open_column_chunk_if_secure 应走解封路径
    let (opened, end) = open_column_chunk_if_secure(&sealed)
        .expect("解封失败")
        .expect("应返回 Some((bytes, end))");
    assert_eq!(opened, raw, "解封后应还原原始字节");
    assert_eq!(end, sealed.len(), "end 应等于完整长度");

    // Cleanup
    unsafe {
        std::env::remove_var("PKSDB_SECURE_PAX");
        std::env::remove_var("PKSDB_SECURE_RECORD");
        std::env::remove_var("PKSDB_CRYPTO_PROVIDER");
        std::env::remove_var("PKSDB_SM4_KEY");
    }
}

// ═══════════════════════════════════════════════════════════════
// open_column_chunk_if_secure
// ═══════════════════════════════════════════════════════════════

/// 非 secure 数据应返回 Ok(None)。
#[test]
fn open_if_secure_non_secure_returns_none() {
    let raw = b"plain bytes";
    let result = open_column_chunk_if_secure(raw).expect("不应报错");
    assert!(result.is_none());
}

/// 截断的 secure 数据（payload_len 指向不存在的字节）应返回错误。
#[test]
#[cfg(feature = "crypto-gm")]
fn open_if_secure_truncated_returns_error() {
    let provider = provider_for_test([7u8; 16]).expect("创建 provider 失败");
    let sealed = seal_column_chunk(provider.as_ref(), b"data").expect("封装失败");
    // 截断让 payload 不完整
    let truncated = &sealed[..sealed.len() - 2];
    let result = open_column_chunk_if_secure(truncated);
    assert!(result.is_err(), "截断的 secure 数据应返回错误");
}

/// header 不足 8B 但有 magic 前缀时，is_column_chunk_secure 返回 false，
/// open_column_chunk_if_secure 应返回 Ok(None) 而非报错。
#[test]
fn open_if_secure_short_header_returns_none() {
    // 6 字节，有 magic 前缀但不足 HEADER_LEN=8
    let short = b"PKSC\x01\x02";
    assert!(!is_column_chunk_secure(short));
    let result = open_column_chunk_if_secure(short).expect("不应报错");
    assert!(result.is_none());
}
