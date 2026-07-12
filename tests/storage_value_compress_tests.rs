/// storage/value_compress.rs 覆盖率驱动测试
///
/// 测试目标：
/// - COMPRESS_MAGIC 常量
/// - compress: 小值不压缩 / 可压缩值压缩+魔数 / 不可压缩值回退 / 空输入
/// - decompress: 空 / 非压缩 / 魔数前缀成功 / 魔数前缀失败 → None / 魔数前缀+损坏LZ4
/// - is_compressed: 空 / 非魔数 / 魔数前缀
/// - roundtrip 一致性
use pks_db::storage::value_compress::{COMPRESS_MAGIC, compress, decompress, is_compressed};

// ---------------------------------------------------------------------------
// 常量
// ---------------------------------------------------------------------------

#[test]
fn compress_magic_is_0xff() {
    assert_eq!(COMPRESS_MAGIC, 0xFF, "COMPRESS_MAGIC 必须为 0xFF");
}

// ---------------------------------------------------------------------------
// is_compressed
// ---------------------------------------------------------------------------

#[test]
fn is_compressed_returns_false_for_empty() {
    assert!(!is_compressed(&[]), "空数据不应标记为压缩");
}

#[test]
fn is_compressed_returns_false_for_non_magic_first_byte() {
    assert!(!is_compressed(b"hello"), "非 0xFF 首字节不应标记为压缩");
}

#[test]
fn is_compressed_returns_true_for_magic_prefix() {
    assert!(
        is_compressed(&[0xFF, 0x01, 0x02]),
        "0xFF 首字节应标记为压缩"
    );
}

// ---------------------------------------------------------------------------
// compress — 小值不压缩（< DEFAULT_THRESHOLD 128）
// ---------------------------------------------------------------------------

#[test]
fn compress_does_not_compress_small_values() {
    let small = b"short";
    let result = compress(small);

    assert_eq!(result, small, "小于 128 字节的值不应压缩");
    assert!(!is_compressed(&result), "结果不应有压缩魔数");
}

#[test]
fn compress_returns_original_for_empty() {
    let result = compress(b"");

    assert_eq!(result, b"", "空输入应原样返回");
}

// ---------------------------------------------------------------------------
// compress — 可压缩值
// ---------------------------------------------------------------------------

#[test]
fn compress_reduces_repetitive_data() {
    // 高度重复数据应有良好的压缩比
    let repetitive = vec![b'A'; 200];

    let result = compress(&repetitive);

    assert!(is_compressed(&result), "重复数据应被压缩");
    assert_eq!(result[0], COMPRESS_MAGIC, "首字节应为压缩魔数");
    assert!(result.len() < repetitive.len(), "压缩后应小于原始数据");
}

#[test]
fn compress_roundtrip_restores_repetitive_data() {
    let original = vec![b'X'; 500];

    let compressed = compress(&original);
    let restored = decompress(&compressed).expect("解压应成功");

    assert_eq!(restored, original, "压缩+解压后应还原");
}

#[test]
fn compress_roundtrip_restores_json_like_data() {
    // 模拟 AI Agent 的 JSON 字段数据（高度重复的键名）
    let mut json_like = Vec::new();
    for i in 0..50 {
        json_like.extend_from_slice(
            format!(
                r#"{{"id":{},"name":"item-{}","description":"This is item number {}"}}"#,
                i, i, i
            )
            .as_bytes(),
        );
    }

    let compressed = compress(&json_like);
    let restored = decompress(&compressed).expect("解压应成功");

    assert_eq!(restored, json_like, "JSON-like 数据压缩+解压应还原");
}

// ---------------------------------------------------------------------------
// compress — 不可压缩值（比率 >= 0.85）
// ---------------------------------------------------------------------------

#[test]
fn compress_returns_original_for_incompressible_random_data() {
    // 随机数据通常不可压缩
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    let mut random_data = Vec::with_capacity(200);
    let hasher = RandomState::new().build_hasher();
    let mut h = hasher;
    for i in 0..50 {
        h.write_u32(i);
        random_data.extend_from_slice(&h.finish().to_le_bytes());
    }

    let result = compress(&random_data);

    assert_eq!(result, random_data, "不可压缩数据应原样返回");
    assert!(!is_compressed(&result), "结果不应标记为压缩");
}

// ---------------------------------------------------------------------------
// decompress — 空数据
// ---------------------------------------------------------------------------

#[test]
fn decompress_empty_returns_some_empty() {
    let result = decompress(b"");

    assert_eq!(result, Some(b"".to_vec()), "空输入应返回 Some(空)");
}

// ---------------------------------------------------------------------------
// decompress — 非压缩数据
// ---------------------------------------------------------------------------

#[test]
fn decompress_returns_original_for_non_compressed() {
    let data = b"plain text data";

    let result = decompress(data);

    assert_eq!(result, Some(data.to_vec()), "非压缩数据应原样返回");
}

// ---------------------------------------------------------------------------
// decompress — 魔数前缀 + 损坏 LZ4
// ---------------------------------------------------------------------------

#[test]
fn decompress_returns_none_for_magic_prefix_with_corrupt_lz4() {
    // 0xFF 前缀但后面的数据不是有效的 LZ4
    let mut bad = vec![COMPRESS_MAGIC];
    bad.extend_from_slice(b"not valid lz4 data");

    let result = decompress(&bad);

    assert!(result.is_none(), "魔数前缀 + 无效 LZ4 数据应返回 None");
}

#[test]
fn decompress_returns_none_for_magic_only_byte() {
    let result = decompress(&[COMPRESS_MAGIC]);

    assert!(result.is_none(), "仅魔数字节（无后续 LZ4 数据）应返回 None");
}

// ---------------------------------------------------------------------------
// compress — 恰好 128 字节边界值
// ---------------------------------------------------------------------------

#[test]
fn compress_threshold_boundary_exactly_128_bytes() {
    // 128 字节等于 DEFAULT_THRESHOLD，value.len() < 128 为 false，进入压缩分支
    let exactly_128 = vec![b'Y'; 128];

    let result = compress(&exactly_128);

    // 128 字节的重复数据应能被压缩（LZ4 对重复模式效果好）
    assert!(
        is_compressed(&result),
        "128 字节重复数据应被压缩（value.len() < threshold 为 false）"
    );
}

#[test]
fn compress_threshold_boundary_129_bytes() {
    // 129 字节 > DEFAULT_THRESHOLD 128，应尝试压缩
    let one_over = vec![b'Z'; 129];

    let result = compress(&one_over);

    // 数据重复度高，压缩应有效
    assert!(is_compressed(&result), "129 字节重复数据应被压缩");
}
