//! GmCryptoProvider 私有辅助函数单元测试（铁律 16：私有 src/ 内嵌）。
//!
//! 覆盖 decode_hex_32（纯函数：64 hex → [u8;32]）+ load_sm9_user_id（环境变量默认值）。
//! gmcrypto_provider.rs 此前 0% 覆盖（全代码库无测试触及）。provider 方法（sm3/sm4/sm9）
//! 需 from_env + 多个环境变量，留给 tests/ 集成测试。

use super::{DEFAULT_SM9_USER_ID, GmCryptoProvider, decode_hex_32, load_sm9_user_id};

// ===== decode_hex_32 =====

/// 合法 64 字符 hex 正确解码为 32 字节。
#[test]
fn decode_hex_32_valid_hex_roundtrip() {
    let hex: String = (0..32).map(|i| format!("{:02x}", i)).collect();

    let result = decode_hex_32(&hex).expect("合法 64 hex 应解码");

    assert_eq!(result.len(), 32);
    assert_eq!(result[0], 0x00);
    assert_eq!(result[31], 0x1f);
}

/// 全 ff 解码为 [0xff; 32]。
#[test]
fn decode_hex_32_all_ff() {
    let hex = "ff".repeat(32);

    let result = decode_hex_32(&hex).expect("全 ff 应解码");

    assert!(result.iter().all(|&b| b == 0xff));
}

/// 长度 ≠ 64 返回 None。
#[test]
fn decode_hex_32_wrong_length_returns_none() {
    assert!(decode_hex_32("abc").is_none(), "短字符串应 None");
    assert!(decode_hex_32(&"0".repeat(63)).is_none(), "63 字符应 None");
    assert!(decode_hex_32(&"0".repeat(65)).is_none(), "65 字符应 None");
}

/// 含非法 hex 字符返回 None。
#[test]
fn decode_hex_32_invalid_char_returns_none() {
    let bad = format!("x{}", "0".repeat(63)); // 首字符非 hex

    assert!(decode_hex_32(&bad).is_none(), "含非 hex 字符应 None");
}

/// 空字符串返回 None。
#[test]
fn decode_hex_32_empty_returns_none() {
    assert!(decode_hex_32("").is_none());
}

// ===== load_sm9_user_id（环境变量，serial 串行避免污染）=====

use serial_test::serial;

/// 未设环境变量时返回默认 user_id。
#[test]
#[serial]
fn load_sm9_user_id_defaults_when_env_unset() {
    // SAFETY: 测试以 #[serial] 串行执行，进程级环境变量清除不会与其它测试竞争；
    // remove_var 在 edition 2024 下为 unsafe（全局 env 竞态），此处仅清测试专用变量。
    unsafe {
        std::env::remove_var("PKSDB_SM9_USER_ID");
    }

    let uid = load_sm9_user_id();

    assert_eq!(
        uid,
        DEFAULT_SM9_USER_ID.to_vec(),
        "未设环境变量应用默认 user_id"
    );
}

/// 设置环境变量时返回自定义值。
#[test]
#[serial]
fn load_sm9_user_id_uses_env_when_set() {
    // SAFETY: 测试以 #[serial] 串行执行，进程级环境变量写入不会与其它测试竞争；
    // set_var 在 edition 2024 下为 unsafe（全局 env 竞态），此处仅改测试专用变量。
    unsafe {
        std::env::set_var("PKSDB_SM9_USER_ID", "custom-id");
    }

    let uid = load_sm9_user_id();

    assert_eq!(uid, b"custom-id".to_vec(), "应读取环境变量值");

    // SAFETY: 测试以 #[serial] 串行执行，进程级环境变量清除不会与其它测试竞争；
    // remove_var 在 edition 2024 下为 unsafe（全局 env 竞态），此处仅清测试专用变量。
    unsafe {
        std::env::remove_var("PKSDB_SM9_USER_ID");
    }
}

// ===== P1-X4（B）：加密密钥文件 roundtrip =====

use tempfile::tempdir;

/// create_key_file → from_key_file 往返：相同口令可还原 Provider。
#[test]
fn keyfile_create_from_roundtrip() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("pks.keyfile");
    let pass = "correct horse battery staple";

    let secrets = GmCryptoProvider::create_key_file(&path, pass).expect("create key file");

    // 内层明文主密钥格式合法（SM4 32 hex / SM9 64 hex）
    assert_eq!(secrets.sm4_key_hex.len(), 32);
    assert_eq!(secrets.sm9_master_hex.len(), 64);

    // 相同口令可还原（构造成功 = SM4/SM9 主密钥还原成功）
    let provider = GmCryptoProvider::from_key_file(&path, pass).expect("from_key_file 应成功");
    let _ = provider;

    // 文件已写盘且非空
    let meta = std::fs::metadata(&path).expect("文件应存在");
    assert!(meta.len() > 0);
}

/// 错误口令 → from_key_file 返回 Err（SM4-GCM 认证失败），绝不成功。
#[test]
fn keyfile_wrong_passphrase_rejected() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("pks.keyfile");

    GmCryptoProvider::create_key_file(&path, "right-pass").expect("create");
    let r = GmCryptoProvider::from_key_file(&path, "wrong-pass");
    assert!(r.is_err(), "错误口令必须被拒绝（SM4-GCM 认证失败）");
}
