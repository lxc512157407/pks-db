//! SM4 AVX2 批量并行 ECB 正确性集成测试
//!
//! 验证 batch_encrypt_blocks / batch_decrypt_blocks 与单块 API 完全一致。
//! 需启用 `sm4-avx2` feature + AVX2 CPU。

#![cfg(all(feature = "sm4-avx2", feature = "sm4-table-sbox"))]

use pks_db::crypto::sm4::Sm4Cipher;

/// batch_encrypt 与单块 encrypt 结果逐字节一致（数据对齐 8 块）
#[test]
fn batch_encrypt_matches_single_block_aligned() {
    let cipher = Sm4Cipher::new(&[0x42; 16]);
    let plaintext: Vec<u8> = (0..128u8).collect(); // 恰好 8 块

    let batch_ct = cipher.batch_encrypt_blocks(&plaintext);
    let single_ct: Vec<u8> = plaintext
        .chunks(16)
        .flat_map(|c| {
            let mut blk = [0u8; 16];
            blk.copy_from_slice(c);
            cipher.encrypt_block(&blk)
        })
        .collect();

    assert_eq!(batch_ct, single_ct, "AVX2 batch 加密结果应与单块一致");
}

/// batch_decrypt 与单块 decrypt 结果逐字节一致
#[test]
fn batch_decrypt_matches_single_block_aligned() {
    let cipher = Sm4Cipher::new(&[0x42; 16]);
    let plaintext: Vec<u8> = (0..128u8).collect();
    let ciphertext = cipher.batch_encrypt_blocks(&plaintext);

    let batch_pt = cipher.batch_decrypt_blocks(&ciphertext);
    let single_pt: Vec<u8> = ciphertext
        .chunks(16)
        .flat_map(|c| {
            let mut blk = [0u8; 16];
            blk.copy_from_slice(c);
            cipher.decrypt_block(&blk)
        })
        .collect();

    assert_eq!(batch_pt, single_pt, "AVX2 batch 解密结果应与单块一致");
    assert_eq!(batch_pt, plaintext, "解密结果应等于原始明文");
}

/// 非对齐数据（非 8 块整数倍）也能正确加密解密
#[test]
fn batch_handles_unaligned_block_count() {
    let cipher = Sm4Cipher::new(&[0x99; 16]);
    let plaintext: Vec<u8> = (0..200u8).collect(); // 12 块 + 8 字节 → 13 块（补齐到 208）

    // PKCS7 填充到 16 整数倍
    let pad_len = 16 - (plaintext.len() % 16);
    let mut padded = plaintext.clone();
    padded.resize(plaintext.len() + pad_len, pad_len as u8);

    let ciphertext = cipher.batch_encrypt_blocks(&padded);
    let decrypted = cipher.batch_decrypt_blocks(&ciphertext);
    assert_eq!(decrypted, padded, "非对齐块数也应正确往返");
}

/// 大批量数据往返（1000 块）
#[test]
fn batch_large_dataset_roundtrips() {
    let cipher = Sm4Cipher::new(&[0xAB; 16]);
    let plaintext: Vec<u8> = (0..16000u32).flat_map(|i| i.to_le_bytes()).collect();

    let ciphertext = cipher.batch_encrypt_blocks(&plaintext);
    assert_ne!(ciphertext, plaintext, "密文不应等于明文");
    let decrypted = cipher.batch_decrypt_blocks(&ciphertext);
    assert_eq!(decrypted, plaintext, "1000 块批量数据应正确往返");
}

/// batch_encrypt 单块结果符合 GB/T 32907-2016 标准向量
#[test]
fn batch_encrypt_matches_gb_standard_vector() {
    let key = [
        0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54, 0x32,
        0x10,
    ];
    let plain = [
        0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54, 0x32,
        0x10,
    ];
    let expected = [
        0x68, 0x1e, 0xdf, 0x34, 0xd2, 0x06, 0x96, 0x5e, 0x86, 0xb3, 0xe9, 0x4f, 0x53, 0x6e, 0x42,
        0x46,
    ];

    let cipher = Sm4Cipher::new(&key);
    let batch_ct = cipher.batch_encrypt_blocks(&plain);
    assert_eq!(batch_ct[..16], expected, "batch 加密应符合国标向量");
    assert_eq!(batch_ct.len(), 16, "单块输入应输出单块");
}
