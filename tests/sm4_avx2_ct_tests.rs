//! SM4 恒时安全 AVX2 batch API 集成测试。
//!
//! 验证 packed bitsliced S-box 的 8 块并行加密/解密结果与单块标量实现完全一致。

#![cfg(all(feature = "sm4-avx2-ct", target_arch = "x86_64"))]

use pks_db::crypto::sm4::Sm4Cipher;

/// GB/T 32907-2016 标准测试向量
const STD_KEY: [u8; 16] = [
    0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF, 0xFE, 0xDC, 0xBA, 0x98, 0x76, 0x54, 0x32, 0x10,
];
const STD_PT: [u8; 16] = [
    0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF, 0xFE, 0xDC, 0xBA, 0x98, 0x76, 0x54, 0x32, 0x10,
];
const STD_CT: [u8; 16] = [
    0x68, 0x1E, 0xDF, 0x34, 0xD2, 0x06, 0x96, 0x5E, 0x86, 0xB3, 0xE9, 0x4F, 0x53, 0x6E, 0x42, 0x46,
];

/// AVX2 batch 加密与标量逐块加密结果完全一致（8 块标准向量）。
#[test]
fn avx2_ct_matches_scalar_8_blocks() {
    let cipher = Sm4Cipher::new(&STD_KEY);

    // 8 个标准明文块
    let pt_8: Vec<u8> = STD_PT.repeat(8);
    let enc_batch = cipher.batch_encrypt_blocks_ct(&pt_8);

    // 标量逐块加密
    let mut enc_scalar = Vec::with_capacity(128);
    for _ in 0..8 {
        enc_scalar.extend_from_slice(&cipher.encrypt_block(&STD_PT));
    }
    assert_eq!(
        enc_batch, enc_scalar,
        "AVX2 batch 与标量加密结果不一致"
    );

    // 验证每个块都是标准密文
    for i in 0..8 {
        let block = &enc_batch[i * 16..(i + 1) * 16];
        assert_eq!(
            block, &STD_CT[..],
            "块 {} 不等于 GB/T 32907-2016 标准密文",
            i
        );
    }
}

/// AVX2 batch 加密 → 解密往返一致。
#[test]
fn avx2_ct_encrypt_decrypt_roundtrip() {
    let cipher = Sm4Cipher::new(&STD_KEY);

    // 8 块不同数据
    let mut pt = Vec::with_capacity(128);
    for i in 0u8..8 {
        pt.extend_from_slice(&[i; 16]);
    }

    let ct = cipher.batch_encrypt_blocks_ct(&pt);
    let recovered = cipher.batch_decrypt_blocks_ct(&ct);

    assert_eq!(recovered, pt, "AVX2 batch 往返不一致");
}

/// 非对齐块数（13 块）正确处理。
#[test]
fn avx2_ct_unaligned_block_count() {
    let cipher = Sm4Cipher::new(&STD_KEY);

    let pt: Vec<u8> = (0u8..=12).flat_map(|i| [i; 16]).collect();
    let ct = cipher.batch_encrypt_blocks_ct(&pt);
    let recovered = cipher.batch_decrypt_blocks_ct(&ct);

    assert_eq!(recovered, pt, "13 块往返不一致");
}

/// 1000 块大数据集往返一致。
#[test]
fn avx2_ct_large_dataset() {
    let cipher = Sm4Cipher::new(&STD_KEY);

    let pt: Vec<u8> = (0u16..1000)
        .flat_map(|i| [(i & 0xFF) as u8; 16])
        .collect();
    let ct = cipher.batch_encrypt_blocks_ct(&pt);
    let recovered = cipher.batch_decrypt_blocks_ct(&ct);

    assert_eq!(recovered, pt, "1000 块往返不一致");
}

/// AVX2 batch 加密随机数据与标量逐块结果一致（100 组对比）。
#[test]
fn avx2_ct_matches_scalar_random() {
    let cipher = Sm4Cipher::new(&STD_KEY);

    // 确定性伪随机数据
    let mut pt = Vec::with_capacity(16 * 100);
    let mut seed = 0x12345678u32;
    for _ in 0..16 * 100 {
        seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
        pt.push((seed >> 16) as u8);
    }

    let enc_batch = cipher.batch_encrypt_blocks_ct(&pt);

    // 标量逐块
    let mut enc_scalar = Vec::with_capacity(pt.len());
    for chunk in pt.chunks(16) {
        let mut blk = [0u8; 16];
        blk.copy_from_slice(chunk);
        enc_scalar.extend_from_slice(&cipher.encrypt_block(&blk));
    }

    assert_eq!(enc_batch, enc_scalar, "随机数据 batch vs 标量不一致");
}
