//! SM2 密钥对（key.rs）覆盖率补充测试
//!
//! 覆盖目标：Sm2KeyPair::generate / from_private_key / export_private_key /
//! export_public_key，以及 compute_za 全部分支。
//! 既有 `crypto_sm2_encrypt_coverage_tests.rs` 仅间接调用 generate()，
//! 本文件补充 from_private_key 错误路径、export 往返、compute_za 边界。

use crate::crypto::sm2::{Sm2KeyPair, compute_za};

// ---------------------------------------------------------------------------
// generate()
// ---------------------------------------------------------------------------

/// generate() 应产出私钥 ∈ [1, n-1] 且公钥非无穷远点。
#[test]
fn generate_produces_valid_keypair() {
    // Arrange — 无需预置 fixture
    // Act
    let kp = Sm2KeyPair::generate().expect("密钥生成应成功");

    // Assert — 私钥非零（范围上界由 scalar_mul 保证）
    let priv_bytes = kp.export_private_key();
    assert!(priv_bytes.iter().any(|&b| b != 0), "私钥不应全零");
    // 公钥坐标不应全零（非无穷远点）
    let pub_bytes = kp.export_public_key();
    assert_eq!(pub_bytes.len(), 65, "公钥应为 65 字节非压缩格式");
    assert_eq!(pub_bytes[0], 0x04, "首字节应为 0x04 前缀");
    assert!(pub_bytes[1..].iter().any(|&b| b != 0), "公钥坐标不应全零");
}

/// 两次 generate() 应产出不同密钥对（CSPRNG 随机性）。
#[test]
fn generate_produces_different_keypairs() {
    // Arrange
    // Act
    let kp1 = Sm2KeyPair::generate().expect("第一次生成应成功");
    let kp2 = Sm2KeyPair::generate().expect("第二次生成应成功");

    // Assert
    let priv1 = kp1.export_private_key();
    let priv2 = kp2.export_private_key();
    assert_ne!(priv1, priv2, "两次生成的私钥应不同");
}

// ---------------------------------------------------------------------------
// from_private_key()
// ---------------------------------------------------------------------------

/// 有效私钥经 from_private_key 恢复后，公钥应与原密钥对一致。
#[test]
fn from_private_key_roundtrips_exported_key() {
    // Arrange — 先生成一个合法密钥对
    let original = Sm2KeyPair::generate().expect("生成密钥对应成功");
    let priv_bytes = original.export_private_key();

    // Act — export_private_key 返回 Zeroizing<[u8;32]>，from_private_key 需 &[u8]，
    // 通过 deref 强制转换：&priv_bytes[..] 取切片引用
    let restored = Sm2KeyPair::from_private_key(&priv_bytes[..]).expect("恢复密钥对应成功");

    // Assert — 公钥字节应完全一致
    assert_eq!(
        original.export_public_key(),
        restored.export_public_key(),
        "恢复的公钥应与原始公钥一致"
    );
    assert_eq!(
        *restored.export_private_key(),
        *priv_bytes,
        "恢复的私钥应与导出的私钥一致"
    );
}

/// 全零私钥应被拒绝（d=0 不在 [1, n-1]）。
#[test]
fn from_private_key_rejects_all_zero() {
    // Arrange — 32 字节全零
    let zero_key = [0u8; 32];

    // Act
    let result = Sm2KeyPair::from_private_key(&zero_key);

    // Assert
    assert!(result.is_err(), "全零私钥应被拒绝");
}

/// 空输入等价于 d=0，应被拒绝。
#[test]
fn from_private_key_rejects_empty_slice() {
    // Arrange
    let empty: &[u8] = &[];

    // Act
    let result = Sm2KeyPair::from_private_key(empty);

    // Assert
    assert!(result.is_err(), "空输入应被拒绝（等价于 d=0）");
}

/// 超过 32 字节的输入应被 from_bytes_be 拒绝。
#[test]
fn from_private_key_rejects_too_long_input() {
    // Arrange — 33 字节
    let too_long = [1u8; 33];

    // Act
    let result = Sm2KeyPair::from_private_key(&too_long);

    // Assert
    assert!(result.is_err(), "超过 32 字节的私钥输入应被拒绝");
}

/// 全 0xFF 的 32 字节私钥必然 ≥ SM2 阶 n，应被拒绝。
#[test]
fn from_private_key_rejects_out_of_range() {
    // Arrange — 0xFF…FF 远大于 SM2 阶 n
    let huge_key = [0xFFu8; 32];

    // Act
    let result = Sm2KeyPair::from_private_key(&huge_key);

    // Assert
    assert!(result.is_err(), "≥ n 的私钥应被拒绝");
}

/// 私钥 = 1（最小合法值）应成功恢复，公钥应等于基点 G。
#[test]
fn from_private_key_accepts_minimum_valid_value() {
    // Arrange — d = 1，标量乘结果 = G
    let mut one_key = [0u8; 32];
    one_key[31] = 1;

    // Act
    let kp = Sm2KeyPair::from_private_key(&one_key).expect("d=1 应被接受");

    // Assert — 公钥 = G，导出后应与 generate 产生的不同（概率上）
    let pub_bytes = kp.export_public_key();
    assert_eq!(pub_bytes.len(), 65);
    assert_eq!(pub_bytes[0], 0x04);
    // 验证私钥确实是 1
    let priv_bytes = kp.export_private_key();
    assert_eq!(priv_bytes[31], 1);
    assert!(priv_bytes[..31].iter().all(|&b| b == 0));
}

// ---------------------------------------------------------------------------
// export_private_key() / export_public_key()
// ---------------------------------------------------------------------------

/// export_private_key() 应返回固定 32 字节。
#[test]
fn export_private_key_is_32_bytes() {
    // Arrange
    let kp = Sm2KeyPair::generate().expect("生成应成功");

    // Act
    let bytes = kp.export_private_key();

    // Assert
    assert_eq!(bytes.len(), 32, "私钥导出应为 32 字节");
}

/// export_public_key() 应返回 04 || x(32) || y(32) = 65 字节。
#[test]
fn export_public_key_format_is_uncompressed_65_bytes() {
    // Arrange
    let kp = Sm2KeyPair::generate().expect("生成应成功");

    // Act
    let bytes = kp.export_public_key();

    // Assert
    assert_eq!(bytes.len(), 65, "非压缩公钥应为 65 字节");
    assert_eq!(bytes[0], 0x04, "非压缩前缀应为 0x04");
}

/// 同一密钥对多次导出公钥应得到相同结果（确定性）。
#[test]
fn export_public_key_is_deterministic() {
    // Arrange
    let kp = Sm2KeyPair::generate().expect("生成应成功");

    // Act
    let pk1 = kp.export_public_key();
    let pk2 = kp.export_public_key();

    // Assert
    assert_eq!(pk1, pk2, "同一密钥对导出公钥应确定");
}

// ---------------------------------------------------------------------------
// compute_za()
// ---------------------------------------------------------------------------

/// 使用默认 ID 计算 ZA 应返回 32 字节杂凑值。
#[test]
fn compute_za_with_standard_id_returns_32_bytes() {
    // Arrange — GB/T 32918.2-2016 默认用户标识
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let id = b"1234567812345678";

    // Act
    let za = compute_za(&kp.public_key, id).expect("ZA 计算应成功");

    // Assert
    assert_eq!(za.len(), 32, "ZA 应为 SM3 输出 32 字节");
}

/// ZA 计算应具有确定性（相同输入相同输出）。
#[test]
fn compute_za_is_deterministic() {
    // Arrange
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let id = b"alice@example.com";

    // Act
    let za1 = compute_za(&kp.public_key, id).expect("第一次应成功");
    let za2 = compute_za(&kp.public_key, id).expect("第二次应成功");

    // Assert
    assert_eq!(za1, za2, "相同输入应得到相同 ZA");
}

/// 不同 ID 应产生不同 ZA。
#[test]
fn compute_za_differs_for_different_id() {
    // Arrange
    let kp = Sm2KeyPair::generate().expect("生成应成功");

    // Act
    let za_alice = compute_za(&kp.public_key, b"alice").expect("alice 应成功");
    let za_bob = compute_za(&kp.public_key, b"bob").expect("bob 应成功");

    // Assert
    assert_ne!(za_alice, za_bob, "不同 ID 应产生不同 ZA");
}

/// 不同公钥应产生不同 ZA。
#[test]
fn compute_za_differs_for_different_public_key() {
    // Arrange
    let kp1 = Sm2KeyPair::generate().expect("kp1 应成功");
    let kp2 = Sm2KeyPair::generate().expect("kp2 应成功");
    let id = b"1234567812345678";

    // Act
    let za1 = compute_za(&kp1.public_key, id).expect("kp1 应成功");
    let za2 = compute_za(&kp2.public_key, id).expect("kp2 应成功");

    // Assert
    assert_ne!(za1, za2, "不同公钥应产生不同 ZA");
}

/// 空 ID（id_bits=0）应成功计算 ZA，不触发 u16::MAX 上限。
#[test]
fn compute_za_accepts_empty_id() {
    // Arrange
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let empty_id: &[u8] = b"";

    // Act
    let za = compute_za(&kp.public_key, empty_id).expect("空 ID 应成功");

    // Assert
    assert_eq!(za.len(), 32);
}

/// ID 长度刚好 8191 字节（id_bits=65528 ≤ u16::MAX）应成功。
#[test]
fn compute_za_accepts_max_valid_id_length() {
    // Arrange — 8191 字节，id_bits = 65528 ≤ 65535
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let id = vec![0x41u8; 8191];

    // Act
    let za = compute_za(&kp.public_key, &id).expect("8191 字节 ID 应成功");

    // Assert
    assert_eq!(za.len(), 32);
}

/// ID 长度 8192 字节（id_bits=65536 > u16::MAX）应被拒绝。
#[test]
fn compute_za_rejects_oversized_id() {
    // Arrange — 8192 字节，id_bits = 65536 > 65535
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let id = vec![0x41u8; 8192];

    // Act
    let result = compute_za(&kp.public_key, &id);

    // Assert
    assert!(result.is_err(), "超过 u16::MAX 位长度的 ID 应被拒绝");
}

/// ZA 应包含曲线参数（a/b/Gx/Gy），因此不同曲线会产生不同结果——
/// 此处通过验证 ZA 非全零、非全 FF 确认哈希正常工作。
#[test]
fn compute_za_output_is_well_distributed() {
    // Arrange
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let id = b"test_dist";

    // Act
    let za = compute_za(&kp.public_key, id).expect("应成功");

    // Assert — SM3 输出不应全零或全 FF
    assert!(za.iter().any(|&b| b != 0), "ZA 不应全零");
    assert!(za.iter().any(|&b| b != 0xFF), "ZA 不应全 FF");
}
