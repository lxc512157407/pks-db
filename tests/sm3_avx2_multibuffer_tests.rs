//! SM3 AVX2 multi-buffer 正确性验证
//!
//! 验证 AVX2 8 块并行压缩的输出与标量逐个哈希完全一致。
//! 参考：Intel SHA-256 multi-buffer 的正确性测试策略。

use pks_db::crypto::sm3::Sm3Hash;

/// 辅助：标量逐个哈希，作为参照基准
fn scalar_batch(messages: &[&[u8]]) -> Vec<[u8; 32]> {
    messages.iter().map(|m| Sm3Hash::hash(m)).collect()
}

/// 8 个等长消息（最小 multi-buffer 批次）必须与标量结果一致
#[test]
fn avx2_batch_matches_scalar_8_equal_length() {
    let messages: Vec<Vec<u8>> = (0..8u8).map(|i| vec![i; 64]).collect();
    let refs: Vec<&[u8]> = messages.iter().map(|m| m.as_slice()).collect();

    let scalar = scalar_batch(&refs);
    let batch = Sm3Hash::batch_hash(&refs);

    assert_eq!(scalar, batch, "AVX2 batch 输出与标量不一致（8 等长）");
}

/// 16 个等长消息（两个完整批次）必须一致
#[test]
fn avx2_batch_matches_scalar_16_equal_length() {
    let messages: Vec<Vec<u8>> = (0..16u32)
        .map(|i| (i as u8).wrapping_mul(7))
        .map(|b| vec![b; 128])
        .collect();
    let refs: Vec<&[u8]> = messages.iter().map(|m| m.as_slice()).collect();

    let scalar = scalar_batch(&refs);
    let batch = Sm3Hash::batch_hash(&refs);

    assert_eq!(scalar, batch, "AVX2 batch 输出与标量不一致（16 等长）");
}

/// 混合长度消息（多块/单块混合）必须一致
#[test]
fn avx2_batch_matches_scalar_mixed_lengths() {
    let messages: Vec<Vec<u8>> = vec![
        vec![0xAB; 10],          // 单块
        vec![0xCD; 55],          // 单块（填充后恰好 1 块）
        vec![0x01; 64],          // 两块
        vec![0x02; 100],         // 两块
        vec![0x03; 1000],        // 多块
        vec![0x04; 1],           // 单块
        b"hello world".to_vec(), // 单块
        vec![0xFF; 256],         // 多块
    ];
    let refs: Vec<&[u8]> = messages.iter().map(|m| m.as_slice()).collect();

    let scalar = scalar_batch(&refs);
    let batch = Sm3Hash::batch_hash(&refs);

    assert_eq!(scalar, batch, "AVX2 batch 输出与标量不一致（混合长度）");
}

/// 不足 8 个消息时（尾部标量回退）也必须一致
#[test]
fn avx2_batch_matches_scalar_partial_tail() {
    let messages: Vec<Vec<u8>> = (0..13u8).map(|i| vec![i.wrapping_add(1); 64]).collect();
    let refs: Vec<&[u8]> = messages.iter().map(|m| m.as_slice()).collect();

    let scalar = scalar_batch(&refs);
    let batch = Sm3Hash::batch_hash(&refs);

    assert_eq!(scalar, batch, "AVX2 batch 输出与标量不一致（尾部 5 个）");
}

/// 空消息和全零消息
#[test]
fn avx2_batch_matches_scalar_edge_cases() {
    let messages: Vec<Vec<u8>> = vec![
        vec![],           // 空消息
        vec![0; 55],      // 单块边界
        vec![0; 56],      // 双块边界
        vec![0; 64],      // 双块
        vec![0; 119],     // 双块边界
        vec![0; 120],     // 三块边界
        vec![0xFF; 1],    // 最小非空
        vec![0xAA; 1024], // 大消息
    ];
    let refs: Vec<&[u8]> = messages.iter().map(|m| m.as_slice()).collect();

    let scalar = scalar_batch(&refs);
    let batch = Sm3Hash::batch_hash(&refs);

    assert_eq!(scalar, batch, "AVX2 batch 输出与标量不一致（边界场景）");
}

/// 标准 KAT 向量在 batch 模式下也必须正确
#[test]
fn avx2_batch_kat_abc() {
    let messages: Vec<&[u8]> = (0..8).map(|_| b"abc" as &[u8]).collect();
    let results = Sm3Hash::batch_hash(&messages);

    // SM3("abc") = 66c7f0f4 62eeedd9 d1f2d46b dc10e4e2 4167c487 5cf2f7a2 297da02b 8f4ba8e0
    let expected: [u8; 32] = [
        0x66, 0xc7, 0xf0, 0xf4, 0x62, 0xee, 0xed, 0xd9, 0xd1, 0xf2, 0xd4, 0x6b, 0xdc, 0x10, 0xe4,
        0xe2, 0x41, 0x67, 0xc4, 0x87, 0x5c, 0xf2, 0xf7, 0xa2, 0x29, 0x7d, 0xa0, 0x2b, 0x8f, 0x4b,
        0xa8, 0xe0,
    ];

    for result in &results {
        assert_eq!(result, &expected, "AVX2 batch KAT(abc) 不正确");
    }
}
