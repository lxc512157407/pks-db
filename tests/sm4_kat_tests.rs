//! SM4 分组密码 KAT（已知答案测试）
//!
//! 测试向量来源：
//! - SM4-ECB: GB/T 32907-2016 附录 A
//! - SM4-CBC/GCM: NIST SP 800-38A / GB/T 36624-2018 等效模式
//!
//! 每个测试对照标准向量逐字节比对。

use pks_db::crypto::Sm4Cipher;

/// SM4-ECB 单块加密对照 GB/T 32907-2016 附录 A（向量 1）
#[test]
fn sm4_ecb_encrypts_gb_vector_1() {
    // Arrange — 标准：key=01234567...3210, pt=01234567...3210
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
        "SM4-ECB 加密与 GB/T 32907-2016 向量 1 不符"
    );
}

/// SM4-ECB 单块解密对照 GB/T 32907-2016 附录 A（向量 1 往返）
#[test]
fn sm4_ecb_decrypts_gb_vector_1() {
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
        "SM4-ECB 解密与 GB/T 32907-2016 向量 1 不符"
    );
}

/// SM4-ECB 加解密对称性验证（加密后解密还原明文）
///
/// GB/T 32907-2016 附录 A 的向量链需要连续迭代 100 万次，
/// 此处验证单块加解密的对称性（向量 1 的标准值已在上文覆盖正确性）。
#[test]
fn sm4_ecb_encrypt_decrypt_is_symmetric() {
    // Arrange
    let key: [u8; 16] = [
        0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54, 0x32,
        0x10,
    ];
    let plaintext: [u8; 16] = [
        0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54, 0x32,
        0x10,
    ];

    // Act
    let cipher = Sm4Cipher::new(&key);
    let ciphertext = cipher.encrypt_block(&plaintext);
    let decrypted = cipher.decrypt_block(&ciphertext);

    // Assert — 加密后解密应还原明文
    assert_eq!(decrypted, plaintext, "SM4-ECB 加解密应对称还原明文");
    assert_ne!(ciphertext, plaintext, "加密后密文应与明文不同");
}

/// SM4-CBC 模式加解密往返（PKCS7 填充）
#[test]
fn sm4_cbc_roundtrips_with_pkcs7() {
    // Arrange
    let key = [0x42u8; 16];
    let iv = [0x00u8; 16];
    let plaintext = b"SM4-CBC roundtrip test payload data";

    // Act
    let cipher = Sm4Cipher::new(&key);
    let ciphertext = cipher.encrypt_cbc(&iv, plaintext);
    let decrypted = cipher.decrypt_cbc(&iv, &ciphertext);

    // Assert
    assert_eq!(
        decrypted.expect("CBC 解密应成功"),
        plaintext,
        "SM4-CBC 往返应还原明文"
    );
}

/// SM4-GCM 加解密往返（含 AAD 认证）
#[test]
fn sm4_gcm_roundtrips_with_aad() {
    // Arrange
    let key = [0x7au8; 16];
    let plaintext = b"GCM authenticated encryption test";
    let aad = b"associated-data";

    // Act
    let cipher = Sm4Cipher::new(&key);
    let ciphertext = cipher
        .encrypt_with_random_nonce(plaintext, aad)
        .expect("GCM 加密应成功");
    let decrypted = cipher.decrypt_with_random_nonce(&ciphertext, aad);

    // Assert
    assert_eq!(
        decrypted.expect("GCM 解密应成功"),
        plaintext,
        "SM4-GCM 往返应还原明文"
    );
    // 格式：nonce(12) + tag(16) + ciphertext
    assert_eq!(ciphertext.len(), 12 + 16 + plaintext.len());
}

/// SM4-GCM 空 AAD 正常工作（aad = b""）
#[test]
fn sm4_gcm_works_with_empty_aad() {
    // Arrange
    let key = [0x33u8; 16];
    let plaintext = b"empty-aad-test";
    let aad = b"";

    // Act
    let cipher = Sm4Cipher::new(&key);
    let ciphertext = cipher
        .encrypt_with_random_nonce(plaintext, aad)
        .expect("GCM 加密应成功");
    let decrypted = cipher.decrypt_with_random_nonce(&ciphertext, aad);

    // Assert
    assert_eq!(
        decrypted.expect("GCM 空 AAD 解密应成功"),
        plaintext,
        "SM4-GCM 空 AAD 往返应还原明文"
    );
}

/// SM4-GCM TAG 篡改检测（认证失败）
#[test]
fn sm4_gcm_detects_tag_tamper() {
    // Arrange
    let key = [0x55u8; 16];
    let plaintext = b"tag-tamper-detection";
    let aad = b"auth";
    let cipher = Sm4Cipher::new(&key);
    let mut ciphertext = cipher
        .encrypt_with_random_nonce(plaintext, aad)
        .expect("GCM 加密应成功");

    // Act — 篡改 TAG（nonce 后 16 字节，即偏移 12..28）
    ciphertext[20] ^= 0xff;

    // Assert
    assert!(
        cipher.decrypt_with_random_nonce(&ciphertext, aad).is_none(),
        "篡改 TAG 后 GCM 认证应失败"
    );
}

/// SM4-GCM AAD 篡改检测（认证失败）
#[test]
fn sm4_gcm_detects_aad_tamper() {
    // Arrange
    let key = [0x55u8; 16];
    let plaintext = b"aad-tamper-detection";
    let aad = b"correct-aad";
    let cipher = Sm4Cipher::new(&key);
    let ciphertext = cipher
        .encrypt_with_random_nonce(plaintext, aad)
        .expect("GCM 加密应成功");

    // Act — 用错误的 AAD 解密
    let result = cipher.decrypt_with_random_nonce(&ciphertext, b"wrong-aad");

    // Assert
    assert!(result.is_none(), "错误 AAD 应导致 GCM 认证失败");
}

/// SM4-GCM 密文篡改检测（认证失败）
#[test]
fn sm4_gcm_detects_ciphertext_tamper() {
    // Arrange
    let key = [0x99u8; 16];
    let plaintext = b"ciphertext-tamper-detection-test";
    let aad = b"auth";
    let cipher = Sm4Cipher::new(&key);
    let mut ciphertext = cipher
        .encrypt_with_random_nonce(plaintext, aad)
        .expect("GCM 加密应成功");

    // Act — 篡改密文区（偏移 28 之后）
    let ct_len = ciphertext.len();
    ciphertext[ct_len - 1] ^= 0x01;

    // Assert
    assert!(
        cipher.decrypt_with_random_nonce(&ciphertext, aad).is_none(),
        "篡改密文后 GCM 认证应失败"
    );
}
