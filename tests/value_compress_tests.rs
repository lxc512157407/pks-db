//! Plan 9 测试迁移：storage::value_compress 集成测试（迁移自 src/storage/value_compress.rs）。
//!
//! 覆盖 LZ4 自适应压缩策略：小值不压缩、JSON 文档压缩比可接受、随机数据可能不压缩、解压回环。

use pks_db::storage::value_compress::{compress, decompress, is_compressed};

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
