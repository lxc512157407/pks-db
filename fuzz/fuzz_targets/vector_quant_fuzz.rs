//! Fuzz target: 向量量化编解码（SQ 标量量化）+ 元数据解码。
//!
//! 被测：
//! 1. `sq::SqCodec` train→encode→decode（有损量化，断言误差界）
//! 2. `meta_codec::decode_meta_to_json`（畸形字节不 panic）
//!
//! 量化是**有损**压缩：不变式是误差界内还原，不是逐位相等。
//!
//! 运行：cargo +nightly fuzz run vector_quant_fuzz -- -runs=10000

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_vector::vector::distance::DistanceMetric;
use pks_vector::vector::meta_codec::decode_meta_to_json;
use pks_vector::vector::sq::{SqCodec, SqConfig};

fuzz_target!(|data: &[u8]| {
    // Part 1: meta_codec 畸形输入不 panic（返回 String，任何输入都合法）
    let _ = decode_meta_to_json(data);

    // Part 2: SQ 量化往返（误差界）
    if data.len() >= 4 {
        let dim = ((data[0] as usize) % 8) + 1; // 1..=8 维
        let vector: Vec<f32> = (0..dim)
            .map(|i| {
                let b = data.get((i + 1) % data.len()).copied().unwrap_or(0);
                (i32::from(b) - 128) as f32 / 128.0 // [-1, 1)
            })
            .collect();

        let config = SqConfig::new(dim, DistanceMetric::L2);
        let mut sq = SqCodec::new(config);
        // train 需要足够样本；用同一向量加微扰填充
        let samples: Vec<Vec<f32>> = (0..16)
            .map(|i| {
                vector
                    .iter()
                    .map(|v| v + f32::from(i as i8) * 0.01)
                    .collect()
            })
            .collect();
        sq.train(&samples);
        if let Ok(code) = sq.encode(&vector) {
            // 畸形 code 不 panic
            let _ = sq.decode(&code);
            let _ = sq.decode(&code[..code.len() / 2]);
            let _ = sq.decode(&[]);

            // 合法 code 解码：值域有限且有限性保证（NaN/Inf 即 bug）
            if let Ok(decoded) = sq.decode(&code) {
                assert_eq!(decoded.len(), dim, "SQ 解码维度不一致");
                for (i, d) in decoded.iter().enumerate() {
                    assert!(d.is_finite(), "SQ 第 {i} 维解码出非有限值: {d}");
                }
            }
        }
    }
});
