//! Plan 9 测试迁移：storage::value_compress 集成测试（迁移自 src/storage/value_compress.rs）。
//!
//! 覆盖 LZ4 自适应压缩策略：小值不压缩、JSON 文档压缩比可接受、随机数据可能不压缩、解压回环。

use pks_db::storage::value_compress::{COMPRESS_MAGIC, compress, decompress, is_compressed};
use proptest::prelude::*;

#[test]
fn value_compress_small_value_passthrough() {
    let small = b"hello";
    let result = compress(small);
    assert_eq!(result, small.to_vec()); // Not compressed (too small)
}

#[test]
fn value_compress_json_document_round_trip() {
    // Simulate AI Agent JSON document with repetitive field names
    // Need a larger document for Snappy to compress effectively
    let mut json_str = String::from("{");
    for i in 0..50 {
        json_str.push_str(&format!(
            r#""user_{}_name": "Alice Johnson", "user_{}_email": "alice@example.com", "user_{}_status": "active", "user_{}_role": "admin", "user_{}_department": "engineering","#,
            i, i, i, i, i
        ));
    }
    json_str.push_str(r#""final": true}"#);
    let value = json_str.into_bytes();
    let compressed = compress(&value);

    assert!(
        compressed.len() < value.len(),
        "Compressed {} → {}",
        value.len(),
        compressed.len()
    );
    assert!(is_compressed(&compressed));

    let decompressed = decompress(&compressed).expect("decompress should succeed");
    assert_eq!(decompressed, value);
}

#[test]
fn value_compress_many_similar_records_round_trip() {
    // Simulate multiple records with same schema (common in AI Agent)
    let mut total_original = 0usize;
    let mut total_compressed = 0usize;
    let cities = ["Beijing", "Shanghai", "Shenzhen", "Hangzhou"];
    let names = [
        "Alice Johnson",
        "Bob Smith",
        "Charlie Brown",
        "Diana Prince",
        "Eve Wilson",
    ];

    for i in 0..100 {
        let city = cities[i % 4];
        let name = names[i % 5];
        let json = serde_json::json!({
            "id": i,
            "name": name,
            "status": if i % 2 == 0 { "active" } else { "inactive" },
            "age": 20 + (i % 50),
            "city": city,
            "score": 80.0 + (i as f64 * 0.5) % 20.0,
            "tags": ["premium", "verified", "early_adopter"],
            "preferences": {
                "theme": "dark",
                "language": "zh-CN",
                "notifications": true
            }
        });
        let value = serde_json::to_vec(&json).unwrap();
        let compressed = compress(&value);
        total_original += value.len();
        total_compressed += compressed.len();

        // Round-trip verify
        let decompressed = decompress(&compressed).expect("decompress should succeed");
        assert_eq!(decompressed, value);
    }

    let ratio = total_compressed as f64 / total_original as f64;
    // Individual small records (~200 bytes) may not compress well with Snappy.
    // The key test is round-trip correctness (already verified above).
    // Compression benefit comes from larger documents (>500 bytes).
    assert!(
        ratio <= 1.0,
        "Compression should not increase size: {:.1}%",
        ratio * 100.0
    );
}

#[test]
fn value_compress_random_data_no_size_increase() {
    // Random data should not compress well → stored uncompressed
    let random: Vec<u8> = (0..500).map(|i| (i * 7 + 13) as u8).collect();
    let result = compress(&random);
    // Random data with low entropy might still compress slightly,
    // but if ratio is bad, it should be stored uncompressed
    if is_compressed(&result) {
        let decompressed = decompress(&result).expect("decompress should succeed");
        assert_eq!(decompressed, random);
    } else {
        assert_eq!(result, random);
    }
}

#[test]
fn value_decompress_uncompressed_passthrough() {
    let raw = b"plain text data that is not compressed at all but long enough";
    let result = decompress(raw).expect("uncompressed data should return Some");
    assert_eq!(result, raw.to_vec());
}

#[test]
fn value_compress_empty_value_round_trip() {
    let empty = b"";
    assert_eq!(compress(empty), empty.to_vec());
    assert_eq!(
        decompress(empty).expect("empty should return Some"),
        empty.to_vec()
    );
    assert!(!is_compressed(empty));
}

// =========================================================================
// 覆盖率驱动补充测试（铁律 16/17）— threshold 边界 / ratio-fail 不压缩 /
// 解压失败 None / is_compressed 边界 / proptest 往返不变量
// =========================================================================

/// 高熵数据（0..255 全排列）压缩比差，应走 ratio >= MIN_RATIO 分支不压缩。
#[test]
fn value_compress_high_entropy_data_not_compressed() {
    // Arrange — 256 字节，每字节值唯一，LZ4 无法找到重复模式
    let high_entropy: Vec<u8> = (0..=255u8).collect();
    assert_eq!(high_entropy.len(), 256);

    // Act
    let result = compress(&high_entropy);

    // Assert — ratio >= 0.85，返回原始数据，不加 magic byte
    assert_eq!(result, high_entropy, "高熵数据压缩比差，应原样返回");
    assert!(!is_compressed(&result));
}

/// 512 字节数据压缩后必须能正确往返且不增量（无论是否实际压缩）。
#[test]
fn value_compress_large_data_round_trip_no_size_increase() {
    // Arrange — 512 字节线性同余序列
    let data: Vec<u8> = (0..512i32)
        .map(|i| (i.wrapping_mul(131).wrapping_add(17)) as u8)
        .collect();

    // Act
    let result = compress(&data);

    // Assert 1 — compress 不增量
    assert!(result.len() <= data.len(), "compress 结果不应大于原始数据");

    // Assert 2 — 往返一致（无论是否压缩）
    if is_compressed(&result) {
        let decompressed = decompress(&result).expect("压缩数据解压必须成功");
        assert_eq!(decompressed, data);
    } else {
        assert_eq!(result, data);
    }
}

/// 首字节为 COMPRESS_MAGIC(0xFF) 的数据必须能正确往返。
///
/// 历史：曾被认为是「已知限制」——compress 透传首字节 0xFF 的数据，
/// decompress 误判为压缩数据并返回 None。但 `decompress(compress(x)) == Some(x)`
/// 是核心不变量，违反即数据损坏，故源码已修复（value_compress.rs）：
/// 原始数据以 0xFF 开头时强制走压缩路径，输出形如 [0xFF][lz4...]，消除歧义。
#[test]
fn value_compress_known_limitation_magic_byte_first_byte_passthrough() {
    // Arrange — 单字节 0xFF（< threshold）
    let data = [COMPRESS_MAGIC];

    // Act
    let result = compress(&data);

    // Assert — 修复后：首字节 0xFF 的数据被强制压缩，输出以 magic 开头
    assert!(
        is_compressed(&result),
        "首字节 0xFF 的数据应被强制压缩以消除歧义"
    );

    // 不变量：往返必须成功还原原始数据
    assert_eq!(
        decompress(&result),
        Some(data.to_vec()),
        "修复后：首字节 0xFF 的数据往返必须成功"
    );
}

/// 精确 threshold 边界：127 字节 < DEFAULT_THRESHOLD(128) → 直接透传。
#[test]
fn value_compress_below_threshold_passthrough() {
    // Arrange — 恰好 127 字节（< 128 threshold）
    let data = vec![0u8; 127];

    // Act
    let result = compress(&data);

    // Assert — 未达 threshold，原样返回
    assert_eq!(result, data);
    assert!(!is_compressed(&result));
}

/// 精确 threshold 边界：128 字节 == DEFAULT_THRESHOLD → 尝试压缩。
/// 全零数据压缩比极好，应被压缩。
#[test]
fn value_compress_at_threshold_highly_compressible() {
    // Arrange — 恰好 128 字节全零（高可压缩）
    let data = vec![0u8; 128];

    // Act
    let result = compress(&data);

    // Assert — 达到 threshold 且压缩比好，应压缩
    assert!(is_compressed(&result), "128 字节全零应被压缩");
    assert!(
        result.len() < data.len(),
        "压缩后应更小: {} vs {}",
        result.len(),
        data.len()
    );

    // 往返
    let decompressed = decompress(&result).expect("decompress should succeed");
    assert_eq!(decompressed, data);
}

/// 大块全零数据压缩比极好。
#[test]
fn value_compress_large_zeros_round_trip() {
    let data = vec![0u8; 4096];
    let compressed = compress(&data);

    assert!(is_compressed(&compressed));
    assert!(compressed.len() < data.len());

    let decompressed = decompress(&compressed).expect("decompress should succeed");
    assert_eq!(decompressed, data);
}

/// 解压失败：magic byte (0xFF) 后跟无效 LZ4 数据应返回 None。
#[test]
fn value_decompress_invalid_compressed_returns_none() {
    // Arrange — magic byte + 无效 LZ4 载荷
    let invalid = [0xFF, 0x00, 0x00, 0x00, 0x00];

    // Act
    let result = decompress(&invalid);

    // Assert — 解压失败返回 None（而非静默返回原始数据）
    assert!(result.is_none(), "无效压缩数据应返回 None");
}

/// 解压失败：仅 magic byte 无载荷。
#[test]
fn value_decompress_magic_byte_only_returns_none() {
    // Arrange — 只有 magic byte，无后续数据
    let invalid = [0xFF];

    // Act
    let result = decompress(&invalid);

    // Assert
    assert!(result.is_none(), "仅 magic byte 无载荷应返回 None");
}

/// decompress 非 magic 首字节的单字节数据应透传。
#[test]
fn value_decompress_single_non_magic_byte_passthrough() {
    let data = [0x42u8];
    let result = decompress(&data).expect("non-magic byte should return Some");
    assert_eq!(result, data.to_vec());
    assert!(!is_compressed(&data));
}

/// is_compressed：magic 首字节标记为已压缩。
#[test]
fn value_is_compressed_detects_magic_byte() {
    assert!(!is_compressed(&[]));
    assert!(!is_compressed(&[0x00]));
    assert!(!is_compressed(&[0xFE]));
    assert!(is_compressed(&[0xFF]));
    assert!(is_compressed(&[0xFF, 0x01, 0x02]));
}

/// 压缩→解压往返后数据必须完全一致（结构性不变量）。
#[test]
fn value_compress_decompress_round_trip_preserves_data() {
    // 多种模式：重复、递增、混合
    let patterns: Vec<Vec<u8>> = vec![
        vec![0xAB; 300],
        (0..300).map(|i| (i % 7) as u8).collect(),
        {
            let mut v = vec![0u8; 200];
            for (i, b) in v.iter_mut().enumerate() {
                *b = (i * 31 + 17) as u8;
            }
            v
        },
    ];

    for data in &patterns {
        let compressed = compress(data);
        if is_compressed(&compressed) {
            let decompressed = decompress(&compressed).expect("压缩数据解压必须成功");
            assert_eq!(&decompressed, data, "往返必须保持数据一致");
        } else {
            // 未压缩则 compressed == data
            assert_eq!(&compressed, data);
        }
    }
}

// =========================================================================
// proptest 不变量测试
// =========================================================================

proptest! {
    /// 不变量：compress → decompress 往返保持数据一致（无论是否实际压缩）。
    #[test]
    fn prop_compress_decompress_round_trip(
        data in proptest::collection::vec(0u8..=255, 0..1024),
    ) {
        // 修复后：核心不变量 decompress(compress(x)) == Some(x) 对【所有】输入成立，
        // 不再需要排除首字节为 0xFF 的数据。
        let compressed = compress(&data);
        let decompressed = decompress(&compressed)
            .expect("compress 的输出必须能被 decompress 还原");
        prop_assert_eq!(decompressed, data);
    }

    /// 不变量：compress 结果不大于原始数据。
    ///
    /// 例外：原始数据首字节恰为 COMPRESS_MAGIC(0xFF) 时，为保证往返可逆必须强制压缩，
    /// 输出 [0xFF][lz4...] 可能略大于原始数据（仅影响首字节为 0xFF 的小数据，属正确性权衡）。
    /// 正确性（无数据损坏）优先于「绝不增量」。
    #[test]
    fn prop_compress_never_increases_size(
        data in proptest::collection::vec(0u8..=255, 0..1024),
    ) {
        let result = compress(&data);
        let starts_with_magic = !data.is_empty() && data[0] == COMPRESS_MAGIC;
        if starts_with_magic {
            // 魔字节首字节：仅断言往返可逆（可能增量）
            let decompressed = decompress(&result)
                .expect("魔字节首字节数据往返必须成功");
            prop_assert_eq!(decompressed, data);
        } else {
            prop_assert!(
                result.len() <= data.len(),
                "compress 结果 ({}) 不应大于原始数据 ({})",
                result.len(),
                data.len()
            );
        }
    }

    /// 不变量：is_compressed(compress(data)) 为 true 时，解压必成功且还原原始数据。
    ///
    /// 修复后：不再排除首字节为 0xFF 的数据。
    #[test]
    fn prop_is_compressed_implies_successful_decompress(
        data in proptest::collection::vec(0u8..=255, 128..512),
    ) {
        let result = compress(&data);
        if is_compressed(&result) {
            let decompressed = decompress(&result)
                .expect("is_compressed=true 则 decompress 必须成功");
            prop_assert_eq!(decompressed, data);
        }
    }

    /// 不变量：全零大数据必定被压缩（高可压缩 + ratio 好）。
    #[test]
    fn prop_all_zeros_large_always_compressed(
        size in 128usize..1024,
    ) {
        let data = vec![0u8; size];
        let result = compress(&data);
        prop_assert!(is_compressed(&result), "全零数据应被压缩");
        let decompressed = decompress(&result).expect("解压必须成功");
        prop_assert_eq!(decompressed, data);
    }
}
