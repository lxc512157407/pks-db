/// 值压缩 — 基于 LZ4 的自适应压缩
///
/// AI Agent 的 JSON 文档具有高度重复的字段名和结构。
/// LZ4 压缩在 JSON 数据上通常能达到 40-60% 的体积缩减，
/// 且解压速度极高（~5 GB/s，SIMD 加速）。
///
/// 论文支撑: Collet, Y. (2013). "LZ4: Extremely fast compression algorithm".
///
/// 线格式：
///   [COMPRESS_MAGIC: u8 = 0xFF][压缩数据]
///   或无魔数的原始字节（表示未压缩）
///
/// 策略：
///   - 仅当 value > COMPRESSION_THRESHOLD 字节时压缩
///   - 仅当压缩比 > MIN_RATIO 时压缩（否则不划算）
///   - Embedded 模式：更激进的压缩（减少 SD 卡写入）
use crate::storage::storage_strategy::global_config;
use lz4_flex::{compress_prepend_size, decompress_size_prepended};

/// Magic byte indicating compressed value.
pub const COMPRESS_MAGIC: u8 = 0xFF;

/// Minimum value size to consider compression.
const DEFAULT_THRESHOLD: usize = 128;

/// Minimum compression ratio to accept.
const MIN_RATIO: f64 = 0.85;

/// Compress a value. Returns compressed bytes or original if compression isn't beneficial.
pub fn compress(value: &[u8]) -> Vec<u8> {
    let threshold =
        if global_config().profile == crate::storage::storage_strategy::StorageProfile::Embedded {
            64 // Embedded: compress more aggressively
        } else {
            DEFAULT_THRESHOLD
        };

    if value.len() < threshold {
        return value.to_vec();
    }

    let compressed = compress_prepend_size(value);
    if compressed.is_empty() {
        return value.to_vec();
    }

    let ratio = compressed.len() as f64 / value.len() as f64;
    if ratio < MIN_RATIO {
        // Worth it — prepend magic byte
        let mut result = Vec::with_capacity(1 + compressed.len());
        result.push(COMPRESS_MAGIC);
        result.extend_from_slice(&compressed);
        result
    } else {
        value.to_vec()
    }
}

/// Decompress a value if it's compressed, otherwise return as-is.
///
/// Returns `None` when the data carries the compression magic byte (0xFF)
/// but LZ4 decompression fails. This lets callers distinguish a genuine
/// decompression failure from uncompressed or successfully decompressed data
/// instead of silently receiving the magic byte + compressed payload.
pub fn decompress(data: &[u8]) -> Option<Vec<u8>> {
    if data.is_empty() {
        return Some(data.to_vec());
    }

    if data[0] == COMPRESS_MAGIC {
        let compressed = &data[1..];
        match decompress_size_prepended(compressed) {
            Ok(decompressed) => Some(decompressed),
            Err(e) => {
                // 解压失败：返回 None 让调用方明确感知失败，
                // 而不是静默返回包含 magic byte 的原始数据。
                // 注意：这可能是加密数据首字节碰巧为 0xFF 的情况。
                tracing::warn!("LZ4 解压失败 (magic=0xFF): {}", e);
                None
            }
        }
    } else {
        Some(data.to_vec())
    }
}

/// Check if data is compressed.
pub fn is_compressed(data: &[u8]) -> bool {
    !data.is_empty() && data[0] == COMPRESS_MAGIC
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_compress_small_value() {
        let small = b"hello";
        let result = compress(small);
        assert_eq!(result, small.to_vec()); // Not compressed (too small)
    }

    #[test]
    fn test_compress_json_document() {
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
    fn test_compress_many_similar_records() {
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
    fn test_compress_random_data() {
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
    fn test_decompress_uncompressed() {
        let raw = b"plain text data that is not compressed at all but long enough";
        let result = decompress(raw).expect("uncompressed data should return Some");
        assert_eq!(result, raw.to_vec());
    }

    #[test]
    fn test_empty_value() {
        let empty = b"";
        assert_eq!(compress(empty), empty.to_vec());
        assert_eq!(
            decompress(empty).expect("empty should return Some"),
            empty.to_vec()
        );
        assert!(!is_compressed(empty));
    }
}
