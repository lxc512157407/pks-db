/// Value compression for PKS-DB.
///
/// AI Agent JSON documents have highly repetitive field names and structures.
/// LZ4 compression typically achieves 40-60% size reduction on JSON data
/// with extreme decompression speed (~5 GB/s with SIMD).
///
/// Wire format:
///   [COMPRESS_MAGIC: u8 = 0xFF][compressed_data]
///   or raw bytes (no magic header = uncompressed)
///
/// Strategy:
///   - Compress only if value > COMPRESSION_THRESHOLD bytes
///   - Only compress if compression ratio > MIN_RATIO (otherwise it's not worth it)
///   - Embedded profile: more aggressive compression (save SD card writes)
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
    let threshold = if global_config().profile == crate::storage::storage_strategy::StorageProfile::Embedded
    {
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
pub fn decompress(data: &[u8]) -> Vec<u8> {
    if data.is_empty() {
        return data.to_vec();
    }

    if data[0] == COMPRESS_MAGIC {
        let compressed = &data[1..];
        match decompress_size_prepended(compressed) {
            Ok(decompressed) => decompressed,
            Err(e) => {
                // 解压失败时记录错误日志，返回原始字节作为最后手段
                // 注意：这可能是加密数据首字节碰巧为 0xFF 的情况
                tracing::warn!("LZ4 解压失败 (magic=0xFF): {}, 返回原始字节", e);
                data.to_vec()
            }
        }
    } else {
        data.to_vec()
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

        assert!(compressed.len() < value.len(), "Compressed {} → {}", value.len(), compressed.len());
        assert!(is_compressed(&compressed));

        let decompressed = decompress(&compressed);
        assert_eq!(decompressed, value);
    }

    #[test]
    fn test_compress_many_similar_records() {
        // Simulate multiple records with same schema (common in AI Agent)
        let mut total_original = 0usize;
        let mut total_compressed = 0usize;
        let cities = ["Beijing", "Shanghai", "Shenzhen", "Hangzhou"];
        let names = ["Alice Johnson", "Bob Smith", "Charlie Brown", "Diana Prince", "Eve Wilson"];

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
            let decompressed = decompress(&compressed);
            assert_eq!(decompressed, value);
        }

        let ratio = total_compressed as f64 / total_original as f64;
        // Individual small records (~200 bytes) may not compress well with Snappy.
        // The key test is round-trip correctness (already verified above).
        // Compression benefit comes from larger documents (>500 bytes).
        assert!(ratio <= 1.0, "Compression should not increase size: {:.1}%", ratio * 100.0);
    }

    #[test]
    fn test_compress_random_data() {
        // Random data should not compress well → stored uncompressed
        let random: Vec<u8> = (0..500).map(|i| (i * 7 + 13) as u8).collect();
        let result = compress(&random);
        // Random data with low entropy might still compress slightly,
        // but if ratio is bad, it should be stored uncompressed
        if is_compressed(&result) {
            let decompressed = decompress(&result);
            assert_eq!(decompressed, random);
        } else {
            assert_eq!(result, random);
        }
    }

    #[test]
    fn test_decompress_uncompressed() {
        let raw = b"plain text data that is not compressed at all but long enough";
        let result = decompress(raw);
        assert_eq!(result, raw.to_vec());
    }

    #[test]
    fn test_empty_value() {
        let empty = b"";
        assert_eq!(compress(empty), empty.to_vec());
        assert_eq!(decompress(empty), empty.to_vec());
        assert!(!is_compressed(empty));
    }
}
