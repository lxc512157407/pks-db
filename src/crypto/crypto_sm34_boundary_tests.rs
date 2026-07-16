//! SM3 / SM4 边界值与异常值测试
//!
//! 测试焦点：
//! - SM3：填充块边界（55/56/63/64/65 字节，覆盖 finalize 单块 vs 双块分支）、
//!   流式与一次性一致性、空 update 幂等、极大输入不 panic
//! - SM4：GB/T 32907-2016 单块 KAT、全 0/全 FF 密钥与明文、加解密往返、Zeroize trait 约束
//!
//! 向量来源说明（诚实标注，铁律 13）：
//! - 独立 KAT（对照国标）：SM3 空串 / "abc"（GB/T 32905-2016 附录 A）、
//!   SM4 单块加解密（GB/T 32907-2016 附录 A 向量 1）
//! - 回归基线（由 KAT 验证过的实现固化）：SM3 边界长度 1/55/56/64/65 字节的摘要值。
//!   这些长度无独立国标向量，固化实现输出用于捕捉缓冲/填充逻辑回归。
//!
//! 遵循：铁律 16（集成测试分离）、铁律 17（AAA 三段式 + 命名规范 + 精确断言）

use crate::crypto::sm3::Sm3Hash;
use crate::crypto::sm4::Sm4Cipher;

/// 辅助：32 字节 hex 字符串 -> [u8; 32]，解码失败即测试失败（带明确消息）
fn h32(s: &str) -> [u8; 32] {
    hex::decode(s)
        .expect("hex 解码失败")
        .try_into()
        .expect("应为 32 字节")
}

// ============================================================================
// SM3 边界值测试
// ============================================================================

/// SM3 空输入对照 GB/T 32905-2016 附录 A（独立 KAT）
#[test]
fn sm3_empty_input_matches_gb_standard() {
    // Arrange — GB/T 32905-2016 空串标准向量
    let expected = h32("1ab21d8355cfa17f8e61194831e81a8f22bec8c728fefb747ed035eb5082aa2b");

    // Act
    let digest = Sm3Hash::hash(b"");

    // Assert
    assert_eq!(digest, expected, "SM3(\"\") 应与 GB/T 32905-2016 一致");
    assert_eq!(digest.len(), 32, "SM3 输出始终为 32 字节");
}

/// SM3 单字节 "a"（0x61）哈希回归基线
#[test]
fn sm3_single_byte_a_matches_baseline() {
    // Arrange — 回归基线（无独立国标向量）
    let expected = h32("623476ac18f65a2909e43c7fec61b49c7e764a91a18ccb82f1917a29c86c5e88");

    // Act
    let digest = Sm3Hash::hash(b"a");

    // Assert
    assert_eq!(digest, expected, "SM3(\"a\") 应与回归基线一致");
    // 雪崩：单字节输入应与空输入产生完全不同摘要
    assert_ne!(digest, Sm3Hash::hash(b""), "单字节输入应区别于空输入");
}

/// SM3 55 字节边界：finalize 走单块分支（buf_len=55 < 56，填充与长度共用一块）
#[test]
fn sm3_55_bytes_uses_single_finalize_block() {
    // Arrange — 55 字节：0x80 + 长度恰好填满一个 64 字节块，无需第二块
    let input = vec![0x42u8; 55];
    let expected = h32("49d1c352e75fd64887592e3339ef7f076a94a7c7f898726710e936bb91b99de9");

    // Act
    let digest = Sm3Hash::hash(&input);

    // Assert
    assert_eq!(digest, expected, "55 字节边界摘要应与回归基线一致");
}

/// SM3 56 字节边界：finalize 触发第二块分支（buf_len=56 >= 56，填充溢出到第二块）
///
/// 这与 55 字节是 finalize() 内 `if self.buf_len >= 56` 分支的两侧，
/// 是 SM3 填充逻辑最关键的边界。
#[test]
fn sm3_56_bytes_triggers_second_finalize_block() {
    // Arrange — 56 字节：0x80 起填充无法与 8 字节长度共处一块，需要第二块
    let input = vec![0x42u8; 56];
    let expected = h32("889dbc63bdc6b074eb85d21c8b6572faedd7327d5e1ab2b934a36881b366ea6d");

    // Act
    let digest = Sm3Hash::hash(&input);

    // Assert
    assert_eq!(digest, expected, "56 字节边界摘要应与回归基线一致");
    // 55 与 56 走不同 finalize 分支，摘要必须不同（验证长度被正确混入）
    assert_ne!(
        digest,
        Sm3Hash::hash(&vec![0x42u8; 55]),
        "55 与 56 字节走不同填充分支，摘要应不同"
    );
}

/// SM3 63 字节：接近块边界（buf_len=63 >= 56，finalize 走第二块分支）
#[test]
fn sm3_63_bytes_near_block_boundary() {
    // Arrange
    let input = vec![0x42u8; 63];

    // Act
    let one_shot = Sm3Hash::hash(&input);
    let mut hasher = Sm3Hash::new();
    hasher.update(&input);
    let streaming = hasher.finalize();

    // Assert — 63 字节与相邻的 56/64 字节摘要均不同（长度混入正确）
    assert_eq!(streaming, one_shot, "流式与一次性应一致");
    assert_eq!(one_shot.len(), 32);
    assert_ne!(
        one_shot,
        Sm3Hash::hash(&vec![0x42u8; 56]),
        "63 ≠ 56 字节摘要"
    );
    assert_ne!(
        one_shot,
        Sm3Hash::hash(&vec![0x42u8; 64]),
        "63 ≠ 64 字节摘要"
    );
}

/// SM3 64 字节：整块数据（update 压缩一块，finalize 再补一块纯填充）
#[test]
fn sm3_64_bytes_exact_data_block() {
    // Arrange
    let input = vec![0x42u8; 64];
    let expected = h32("6df5e4109b1f8f0194f2cd047423a5bdd33145efe36b4f6fb13d908ff43f486f");

    // Act
    let digest = Sm3Hash::hash(&input);

    // Assert
    assert_eq!(digest, expected, "64 字节边界摘要应与回归基线一致");
}

/// SM3 65 字节：跨块（update 压缩一块，剩余 1 字节进 finalize 第二块）
#[test]
fn sm3_65_bytes_crosses_block_boundary() {
    // Arrange
    let input = vec![0x42u8; 65];
    let expected = h32("986e29d9ab62fca3204114e8cbe96b24d78b1f91ec01c79ce671f565fc31db10");

    // Act
    let digest = Sm3Hash::hash(&input);

    // Assert
    assert_eq!(digest, expected, "65 字节边界摘要应与回归基线一致");
    assert_ne!(digest, Sm3Hash::hash(&vec![0x42u8; 64]), "65 ≠ 64 字节摘要");
}

/// SM3 流式分多次 update 与一次性 hash 结果必须相同
#[test]
fn sm3_streaming_equals_one_shot() {
    // Arrange
    let data = b"streaming-vs-oneshot-padding-boundary-check-payload-1234567890";

    // Act
    let one_shot = Sm3Hash::hash(data);
    let mut hasher = Sm3Hash::new();
    hasher.update(&data[..10]);
    hasher.update(&data[10..30]);
    hasher.update(&data[30..]);
    let streaming = hasher.finalize();

    // Assert
    assert_eq!(streaming, one_shot, "流式 update 必须与一次性 hash 一致");
}

/// SM3 单次空切片 update 是无副作用操作
#[test]
fn sm3_empty_update_is_noop() {
    // Arrange
    let data = b"payload-after-empty-update";

    // Act
    let mut hasher = Sm3Hash::new();
    hasher.update(b"");
    hasher.update(data);
    let with_empty = hasher.finalize();

    // Assert
    assert_eq!(
        with_empty,
        Sm3Hash::hash(data),
        "空 update 不应影响哈希结果"
    );
}

/// SM3 多次空切片 update 累计仍是无副作用操作
#[test]
fn sm3_multiple_empty_updates_is_noop() {
    // Arrange
    let data = b"payload-after-many-empty-updates";

    // Act
    let mut hasher = Sm3Hash::new();
    for _ in 0..50 {
        hasher.update(b"");
    }
    hasher.update(data);
    let with_empties = hasher.finalize();

    // Assert
    assert_eq!(
        with_empties,
        Sm3Hash::hash(data),
        "多次空 update 不应影响哈希结果"
    );
}

/// SM3 new() 后立即 finalize() 等于空输入哈希
#[test]
fn sm3_new_then_finalize_equals_empty_input() {
    // Arrange — 空输入 GB/T 标准向量
    let expected = h32("1ab21d8355cfa17f8e61194831e81a8f22bec8c728fefb747ed035eb5082aa2b");

    // Act
    let digest = Sm3Hash::new().finalize();

    // Assert
    assert_eq!(digest, expected, "new().finalize() 应等于空输入 GB/T 向量");
}

/// SM3 极大输入（10MB）哈希不 panic 且输出正确长度
#[test]
fn sm3_large_input_does_not_panic() {
    // Arrange — 10MB 数据
    let large = vec![0x42u8; 10 * 1024 * 1024];

    // Act
    let result = std::panic::catch_unwind(|| Sm3Hash::hash(&large));

    // Assert
    let digest = result.expect("10MB 哈希不应 panic");
    assert_eq!(digest.len(), 32, "10MB 输入仍应产生 32 字节摘要");
    assert_ne!(digest, [0u8; 32], "摘要不应全零");
    // 确定性：再次计算必须相同
    assert_eq!(digest, Sm3Hash::hash(&large), "大输入应保持确定性");
}

// ============================================================================
// SM4 边界值与异常值测试
// ============================================================================

/// SM4 单块加密对照 GB/T 32907-2016 附录 A 向量 1（独立 KAT）
#[test]
fn sm4_encrypt_block_matches_gb_standard() {
    // Arrange — GB/T 32907-2016：key=pt=0123...3210
    let key: [u8; 16] = [
        0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54, 0x32,
        0x10,
    ];
    let plaintext: [u8; 16] = [
        0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54, 0x32,
        0x10,
    ];
    let expected_ct: [u8; 16] = [
        0x68, 0x1e, 0xdf, 0x34, 0xd2, 0x06, 0x96, 0x5e, 0x86, 0xb3, 0xe9, 0x4f, 0x53, 0x6e, 0x42,
        0x46,
    ];

    // Act
    let cipher = Sm4Cipher::new(&key);
    let ciphertext = cipher.encrypt_block(&plaintext);

    // Assert
    assert_eq!(
        ciphertext, expected_ct,
        "SM4 加密应与 GB/T 32907-2016 向量 1 一致"
    );
}

/// SM4 单块解密对照 GB/T 32907-2016 附录 A 向量 1（独立 KAT）
#[test]
fn sm4_decrypt_block_matches_gb_standard() {
    // Arrange
    let key: [u8; 16] = [
        0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54, 0x32,
        0x10,
    ];
    let ciphertext: [u8; 16] = [
        0x68, 0x1e, 0xdf, 0x34, 0xd2, 0x06, 0x96, 0x5e, 0x86, 0xb3, 0xe9, 0x4f, 0x53, 0x6e, 0x42,
        0x46,
    ];
    let expected_pt: [u8; 16] = [
        0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54, 0x32,
        0x10,
    ];

    // Act
    let cipher = Sm4Cipher::new(&key);
    let plaintext = cipher.decrypt_block(&ciphertext);

    // Assert
    assert_eq!(
        plaintext, expected_pt,
        "SM4 解密应与 GB/T 32907-2016 向量 1 一致"
    );
}

/// SM4 全 0 密钥不 panic 且加解密可往返
#[test]
fn sm4_all_zero_key_roundtrips() {
    // Arrange
    let key = [0x00u8; 16];
    let plaintext = [0x42u8; 16];

    // Act
    let cipher = Sm4Cipher::new(&key);
    let ciphertext = cipher.encrypt_block(&plaintext);
    let decrypted = cipher.decrypt_block(&ciphertext);

    // Assert
    assert_eq!(decrypted, plaintext, "全 0 密钥加解密应往返还原明文");
    // 确定性：同一密钥+明文产生同一密文
    assert_eq!(
        cipher.encrypt_block(&plaintext),
        ciphertext,
        "全 0 密钥应确定性加密"
    );
}

/// SM4 全 0xFF 密钥不 panic 且加解密可往返
#[test]
fn sm4_all_ff_key_roundtrips() {
    // Arrange
    let key = [0xFFu8; 16];
    let plaintext = [0x42u8; 16];

    // Act
    let cipher = Sm4Cipher::new(&key);
    let ciphertext = cipher.encrypt_block(&plaintext);
    let decrypted = cipher.decrypt_block(&ciphertext);

    // Assert
    assert_eq!(decrypted, plaintext, "全 0xFF 密钥加解密应往返还原明文");
}

/// SM4 全 0 明文块不 panic 且加解密可往返
#[test]
fn sm4_all_zero_plaintext_roundtrips() {
    // Arrange
    let key = [0x55u8; 16];
    let plaintext = [0x00u8; 16];

    // Act
    let cipher = Sm4Cipher::new(&key);
    let ciphertext = cipher.encrypt_block(&plaintext);
    let decrypted = cipher.decrypt_block(&ciphertext);

    // Assert
    assert_eq!(decrypted, plaintext, "全 0 明文加解密应往返还原明文");
    // 全 0 明文加密后密文不应仍为全 0（避免恒等映射缺陷）
    assert_ne!(ciphertext, [0u8; 16], "全 0 明文加密后密文不应全 0");
}

/// SM4 全 0xFF 明文块不 panic 且加解密可往返
#[test]
fn sm4_all_ff_plaintext_roundtrips() {
    // Arrange
    let key = [0x55u8; 16];
    let plaintext = [0xFFu8; 16];

    // Act
    let cipher = Sm4Cipher::new(&key);
    let ciphertext = cipher.encrypt_block(&plaintext);
    let decrypted = cipher.decrypt_block(&ciphertext);

    // Assert
    assert_eq!(decrypted, plaintext, "全 0xFF 明文加解密应往返还原明文");
}

/// SM4 加密-解密往返：decrypt(encrypt(x)) == x（任意块）
#[test]
fn sm4_encrypt_decrypt_roundtrip_restores_plaintext() {
    // Arrange — 使用 GB/T 标准密钥与一块任意明文
    let key: [u8; 16] = [
        0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54, 0x32,
        0x10,
    ];
    let plaintext: [u8; 16] = [
        0xDE, 0xAD, 0xBE, 0xEF, 0xCA, 0xFE, 0xBA, 0xBE, 0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0xDE,
        0xF0,
    ];

    // Act
    let cipher = Sm4Cipher::new(&key);
    let ciphertext = cipher.encrypt_block(&plaintext);
    let decrypted = cipher.decrypt_block(&ciphertext);

    // Assert
    assert_eq!(decrypted, plaintext, "decrypt(encrypt(x)) 应还原 x");
    assert_ne!(ciphertext, plaintext, "密文应与明文不同");
}

/// SM4 实现 Zeroize + ZeroizeOnDrop（编译期 trait 约束验证，铁律：敏感密钥可清零）
#[test]
fn sm4_cipher_implements_zeroize_traits() {
    // Arrange / Act / Assert — 编译期约束：若 Sm4Cipher 未实现这两个 trait 则编译失败
    fn assert_zeroize_traits<T: zeroize::Zeroize + zeroize::ZeroizeOnDrop>() {}
    assert_zeroize_traits::<Sm4Cipher>();
}
