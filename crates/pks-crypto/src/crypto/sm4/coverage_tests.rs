//! coverage_tests（自 sm4/mod.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use super::*;

/// GB/T 32907-2016 标准向量：密钥与明文相同，密文末块应为 681edf34d206965e86b3e94f536e4246
#[test]
fn sm4_standard_vector_single_block() {
    let key: [u8; 16] = [
        0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54,
        0x32, 0x10,
    ];
    let cipher = Sm4Cipher::new(&key);
    let ct = cipher.encrypt_block(&key);
    assert_eq!(
        ct,
        [
            0x68, 0x1e, 0xdf, 0x34, 0xd2, 0x06, 0x96, 0x5e, 0x86, 0xb3, 0xe9, 0x4f, 0x53,
            0x6e, 0x42, 0x46
        ],
        "GB/T 32907-2016 附录 A 标准向量"
    );
    // 解密还原
    let pt = cipher.decrypt_block(&ct);
    assert_eq!(pt, key, "解密应还原明文");
}

/// 单块加解密往返（任意密钥）
#[test]
fn sm4_block_roundtrip() {
    let key = [7u8; 16];
    let cipher = Sm4Cipher::new(&key);
    let block = [0xA5, 0x5A, 0x00, 0xFF, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
    let ct = cipher.encrypt_block(&block);
    assert_ne!(ct, block, "密文不应等于明文");
    assert_eq!(cipher.decrypt_block(&ct), block, "roundtrip");
}

/// 同密钥确定性：同明文两次加密结果一致（无随机性）
#[test]
fn sm4_deterministic_same_key() {
    let cipher = Sm4Cipher::new(&[0x42; 16]);
    let b = [9u8; 16];
    assert_eq!(cipher.encrypt_block(&b), cipher.encrypt_block(&b));
}

/// 密钥扩散性：一字节之差密文完全不同（雪崩）
#[test]
fn sm4_key_avalanche() {
    let mut k1 = [0u8; 16];
    k1[0] = 1;
    let mut k2 = k1;
    k2[15] = 2;
    let b = [0xAB; 16];
    let c1 = Sm4Cipher::new(&k1).encrypt_block(&b);
    let c2 = Sm4Cipher::new(&k2).encrypt_block(&b);
    let diff = c1.iter().zip(c2.iter()).filter(|(a, b)| a != b).count();
    assert!(diff >= 8, "16 字节中至少一半不同，got {diff}");
}

/// CBC 模式往返 + IV 相同
#[test]
fn sm4_cbc_roundtrip() {
    let cipher = Sm4Cipher::new(&[0x11; 16]);
    let iv = [0u8; 16];
    // 3 块 + 5 字节（PKCS7 填充路径）
    let pt: Vec<u8> = (0..53u8).collect();
    let ct = cipher.encrypt_cbc(&iv, &pt);
    assert!(ct.len() > pt.len(), "CBC 含填充");
    assert!(ct.len().is_multiple_of(16), "CBC 密文 16 对齐");
    let back = cipher.decrypt_cbc(&iv, &ct).expect("decrypt_cbc");
    assert_eq!(back, pt, "CBC roundtrip");
}

/// CBC 篡改检测：坏填充返回 None
#[test]
fn sm4_cbc_tampered_padding_rejected() {
    let cipher = Sm4Cipher::new(&[0x22; 16]);
    let iv = [1u8; 16];
    let mut ct = cipher.encrypt_cbc(&iv, b"exactly 32 bytes plaintext....!");
    // 破坏最后一块 → 解出非法填充
    let last = ct.len() - 16;
    ct[last] ^= 0xFF;
    assert!(
        cipher.decrypt_cbc(&iv, &ct).is_none(),
        "篡改后填充校验应失败（CBC 无认证性的边界诚实呈现）"
    );
}

/// CBC 与 ECB 语义差：同明文 ECB 各块独立、CBC 链式扩散
#[test]
fn sm4_cbc_identical_blocks_diffuse() {
    let cipher = Sm4Cipher::new(&[0x33; 16]);
    let iv = [5u8; 16];
    let pt = [0x77u8; 32]; // 两个相同块
    let ct = cipher.encrypt_cbc(&iv, &pt);
    assert_ne!(ct[..16], ct[16..], "CBC 下相同明文块密文不同（链式）");
}

/// 多块独立加密语义：ECB 语义下同块密文一致（块间无链接）
#[test]
fn sm4_multi_block_ecb_independence() {
    let cipher = Sm4Cipher::new(&[0x44; 16]);
    let b1 = [1u8; 16];
    let b2 = [2u8; 16];
    let c1a = cipher.encrypt_block(&b1);
    let c1b = cipher.encrypt_block(&b1);
    assert_eq!(c1a, c1b, "同块同密钥 ECB 确定性");
    assert_ne!(cipher.encrypt_block(&b1), cipher.encrypt_block(&b2));
}
