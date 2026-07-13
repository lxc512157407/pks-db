//! Pipeline Core Compress 边界值与异常值测试
//!
//! 遵循铁律 29 阶段 2 要求：
//! - 覆盖所有边界条件（空 / 奇数长度 / 无效标记）
//! - 覆盖所有错误路径并精确断言错误类型 + 消息
//! - 使用 rstest 参数化（铁律 22）
//! - 使用 pretty_assertions 增强断言输出
//!
//! Proptest 不变量（≥3）：
//! - roundtrip：compress → decompress 还原
//! - 压缩后长度 ≤ 原长度或标记为未压缩
//! - 奇数长度输入不 panic

use pks_db::error::PksError;
use pks_db::storage::core::StorageCore;
use pks_db::storage::pipeline_core::compress::{
    CompressionLayer, Compressor, NoopCompressor, RleCompressor,
};
use pretty_assertions::assert_eq;
use proptest::prelude::*;
use rstest::rstest;

// ============================================================
// Mock StorageCore for testing CompressionLayer
// ============================================================

struct MockStorageCore {
    data: std::sync::Mutex<std::collections::HashMap<Vec<u8>, Vec<u8>>>,
}

impl MockStorageCore {
    fn new() -> Self {
        Self {
            data: std::sync::Mutex::new(std::collections::HashMap::new()),
        }
    }
}

impl StorageCore for MockStorageCore {
    fn get_raw(&self, key: &[u8]) -> pks_db::error::PksResult<Option<Vec<u8>>> {
        let data = self.data.lock().unwrap();
        Ok(data.get(key).cloned())
    }

    fn put_raw(&self, key: &[u8], value: &[u8]) -> pks_db::error::PksResult<()> {
        let mut data = self.data.lock().unwrap();
        data.insert(key.to_vec(), value.to_vec());
        Ok(())
    }

    fn delete_raw(&self, key: &[u8]) -> pks_db::error::PksResult<()> {
        let mut data = self.data.lock().unwrap();
        data.remove(key);
        Ok(())
    }

    fn exists_raw(&self, key: &[u8]) -> pks_db::error::PksResult<bool> {
        let data = self.data.lock().unwrap();
        Ok(data.contains_key(key))
    }

    fn flush(&self) -> pks_db::error::PksResult<()> {
        Ok(())
    }

    fn engine_name(&self) -> &str {
        "mock"
    }
}

// ============================================================
// Section 1: NoopCompressor 边界测试
// ============================================================

/// NoopCompressor 空输入压缩
#[test]
fn noop_compressor_compress_empty() {
    // Arrange
    let compressor = NoopCompressor;

    // Act
    let result = compressor.compress(&[]);

    // Assert
    assert!(result.is_ok(), "空输入压缩应成功");
    assert_eq!(result.unwrap(), Vec::<u8>::new(), "空输入应产生空输出");
}

/// NoopCompressor 正常输入压缩
#[test]
fn noop_compressor_compress_normal() {
    // Arrange
    let compressor = NoopCompressor;
    let input = b"hello world";

    // Act
    let result = compressor.compress(input);

    // Assert
    assert!(result.is_ok(), "正常输入压缩应成功");
    assert_eq!(result.unwrap(), input, "NoopCompressor 应原样返回");
}

/// NoopCompressor 空输入解压
#[test]
fn noop_compressor_decompress_empty() {
    // Arrange
    let compressor = NoopCompressor;

    // Act
    let result = compressor.decompress(&[]);

    // Assert
    assert!(result.is_ok(), "空输入解压应成功");
    assert_eq!(result.unwrap(), Vec::<u8>::new(), "空输入应产生空输出");
}

/// NoopCompressor 正常输入解压
#[test]
fn noop_compressor_decompress_normal() {
    // Arrange
    let compressor = NoopCompressor;
    let input = b"hello world";

    // Act
    let result = compressor.decompress(input);

    // Assert
    assert!(result.is_ok(), "正常输入解压应成功");
    assert_eq!(result.unwrap(), input, "NoopCompressor 应原样返回");
}

// ============================================================
// Section 2: RleCompressor::compress 边界测试
// ============================================================

/// RleCompressor 空输入返回空
#[test]
fn rle_compressor_compress_empty_returns_empty() {
    // Arrange
    let compressor = RleCompressor::new();

    // Act
    let result = compressor.compress(&[]);

    // Assert
    assert!(result.is_ok(), "空输入压缩应成功");
    assert_eq!(result.unwrap(), Vec::<u8>::new(), "空输入应产生空输出");
}

/// RleCompressor 单字节压缩
#[test]
fn rle_compressor_compress_single_byte() {
    // Arrange
    let compressor = RleCompressor::new();
    let input = b"A";

    // Act
    let result = compressor.compress(input);

    // Assert
    assert!(result.is_ok(), "单字节压缩应成功");
    let compressed = result.unwrap();
    // 单字节无法压缩（RLE 至少 2 字节），应标记为未压缩
    assert_eq!(compressed[0], 0xFF, "应标记为未压缩");
    assert_eq!(&compressed[1..], input, "数据应原样保留");
}

/// RleCompressor 全相同字节（高效压缩）
#[test]
fn rle_compressor_compress_all_same_bytes() {
    // Arrange
    let compressor = RleCompressor::new();
    let input = vec![0x42_u8; 100];

    // Act
    let result = compressor.compress(&input);

    // Assert
    assert!(result.is_ok(), "全相同字节压缩应成功");
    let compressed = result.unwrap();
    assert_eq!(compressed[0], 0x00, "应标记为已压缩");
    // 验证压缩格式：[count, byte]
    assert_eq!(compressed[1], 100, "计数应为 100");
    assert_eq!(compressed[2], 0x42, "字节应为 0x42");
    assert_eq!(compressed.len(), 3, "压缩后应为 3 字节");
}

/// RleCompressor 无重复字节（压缩后更大，标记为未压缩）
#[test]
fn rle_compressor_compress_no_repeats_marks_uncompressed() {
    // Arrange
    let compressor = RleCompressor::new();
    let input: Vec<u8> = (0..50).collect(); // 0, 1, 2, ..., 49

    // Act
    let result = compressor.compress(&input);

    // Assert
    assert!(result.is_ok(), "无重复字节压缩应成功");
    let compressed = result.unwrap();
    // 压缩后会更大（每字节 2 字节），应标记为未压缩
    assert_eq!(compressed[0], 0xFF, "应标记为未压缩");
    assert_eq!(&compressed[1..], &input[..], "数据应原样保留");
}

/// RleCompressor 部分重复
#[test]
fn rle_compressor_compress_partial_repeats() {
    // Arrange
    let compressor = RleCompressor::new();
    let input = vec![0x41; 10] // 10 个 'A'
        .into_iter()
        .chain((0..20).map(|x| x)) // 20 个不重复字节
        .collect::<Vec<u8>>();

    // Act
    let result = compressor.compress(&input);

    // Assert
    assert!(result.is_ok(), "部分重复压缩应成功");
    let compressed = result.unwrap();
    // 混合数据（10 重复 + 20 不重复）：RLE 对不重复字节每个变成 2 字节，总长增加
    // 10 'A' → [10, 0x41] = 2 bytes
    // 20 不重复 → 20 * 2 = 40 bytes
    // 总共 42 bytes > 30 原始字节，应使用 0xFF 标记（未压缩）
    assert_eq!(compressed[0], 0xFF, "混合数据应标记为未压缩");
    assert_eq!(&compressed[1..], &input[..], "未压缩数据应与原数据相同");
}

/// RleCompressor 计数字节溢出（count = 255）
#[test]
fn rle_compressor_compress_count_255() {
    // Arrange
    let compressor = RleCompressor::new();
    let input = vec![0x42; 255];

    // Act
    let result = compressor.compress(&input);

    // Assert
    assert!(result.is_ok(), "255 个相同字节压缩应成功");
    let compressed = result.unwrap();
    assert_eq!(compressed[0], 0x00, "应标记为已压缩");
    assert_eq!(compressed[1], 255, "计数应为 255");
    assert_eq!(compressed[2], 0x42, "字节应为 0x42");
}

/// RleCompressor 计数字节溢出（count > 255，分成多个段）
#[test]
fn rle_compressor_compress_count_exceeds_255_splits() {
    // Arrange
    let compressor = RleCompressor::new();
    let input = vec![0x42; 300]; // 超过 255

    // Act
    let result = compressor.compress(&input);

    // Assert
    assert!(result.is_ok(), "超过 255 个相同字节压缩应成功");
    let compressed = result.unwrap();
    assert_eq!(compressed[0], 0x00, "应标记为已压缩");
    // 应分成两段：[255, 0x42] + [45, 0x42]
    assert_eq!(
        compressed.len(),
        5,
        "应为 5 字节：flag + [count1, byte1] + [count2, byte2]"
    );
    assert_eq!(compressed[1], 255, "第一段计数应为 255");
    assert_eq!(compressed[2], 0x42, "第一段字节应为 0x42");
    assert_eq!(compressed[3], 45, "第二段计数应为 45");
    assert_eq!(compressed[4], 0x42, "第二段字节应为 0x42");
}

// ============================================================
// Section 3: RleCompressor::decompress 边界测试
// ============================================================

/// RleCompressor 空输入解压
#[test]
fn rle_compressor_decompress_empty_returns_empty() {
    // Arrange
    let compressor = RleCompressor::new();

    // Act
    let result = compressor.decompress(&[]);

    // Assert
    assert!(result.is_ok(), "空输入解压应成功");
    assert_eq!(result.unwrap(), Vec::<u8>::new(), "空输入应产生空输出");
}

/// RleCompressor 解压未压缩标记（0xFF）
#[test]
fn rle_compressor_decompress_uncompressed_marker() {
    // Arrange
    let compressor = RleCompressor::new();
    let input = vec![0xFF, 0x41, 0x42, 0x43]; // flag + data

    // Act
    let result = compressor.decompress(&input);

    // Assert
    assert!(result.is_ok(), "未压缩数据解压应成功");
    assert_eq!(
        result.unwrap(),
        vec![0x41, 0x42, 0x43],
        "应原样返回数据部分"
    );
}

/// RleCompressor 解压正常 RLE 数据
#[test]
fn rle_compressor_decompress_normal_rle() {
    // Arrange
    let compressor = RleCompressor::new();
    let input = vec![0x00, 3, 0x42, 2, 0x43]; // flag + [count=3, byte=0x42] + [count=2, byte=0x43]

    // Act
    let result = compressor.decompress(&input);

    // Assert
    assert!(result.is_ok(), "正常 RLE 解压应成功");
    assert_eq!(
        result.unwrap(),
        vec![0x42, 0x42, 0x42, 0x43, 0x43],
        "应正确解压"
    );
}

/// RleCompressor 解压计数字节溢出（count = 255）
#[test]
fn rle_compressor_decompress_count_255() {
    // Arrange
    let compressor = RleCompressor::new();
    let input = vec![0x00, 255, 0x41]; // flag + [count=255, byte=0x41]

    // Act
    let result = compressor.decompress(&input);

    // Assert
    assert!(result.is_ok(), "count=255 解压应成功");
    let decompressed = result.unwrap();
    assert_eq!(decompressed.len(), 255, "应产生 255 个字节");
    assert!(decompressed.iter().all(|&b| b == 0x41), "所有字节应为 0x41");
}

/// RleCompressor 解压奇数长度压缩数据返回错误
#[test]
fn rle_compressor_decompress_odd_length_returns_error() {
    // Arrange
    let compressor = RleCompressor::new();
    let input = vec![0x00, 3, 0x42, 5]; // flag + 奇数长度（3 对 count-byte）

    // Act
    let result = compressor.decompress(&input);

    // Assert
    assert!(result.is_err(), "奇数长度应返回错误");
    let err = result.unwrap_err();
    // 验证错误类型和消息
    match err {
        PksError::StorageError(msg) => {
            assert!(
                msg.contains("RLE 压缩数据长度非法"),
                "错误消息应说明 RLE 长度非法"
            );
        }
        _ => panic!("错误类型应为 StorageError"),
    }
}

/// RleCompressor 解压无效标记返回错误
#[test]
fn rle_compressor_decompress_invalid_marker_returns_error() {
    // Arrange
    let compressor = RleCompressor::new();
    let input = vec![0x42, 0x00, 0x00]; // 无效标记 0x42

    // Act
    let result = compressor.decompress(&input);

    // Assert
    assert!(result.is_err(), "无效标记应返回错误");
    let err = result.unwrap_err();
    // 验证错误类型和消息
    match err {
        PksError::StorageError(msg) => {
            assert!(msg.contains("无效的压缩标记"), "错误消息应说明标记无效");
            assert!(msg.contains("0x42"), "错误消息应包含无效标记值");
        }
        _ => panic!("错误类型应为 StorageError"),
    }
}

// ============================================================
// Section 4: RleCompressor roundtrip 属性
// ============================================================

/// RleCompressor roundtrip：空数据
#[test]
fn rle_compressor_roundtrip_empty() {
    // Arrange
    let compressor = RleCompressor::new();
    let input = vec![];

    // Act
    let compressed = compressor.compress(&input).unwrap();
    let decompressed = compressor.decompress(&compressed).unwrap();

    // Assert
    assert_eq!(decompressed, input, "空数据 roundtrip 应成功");
}

/// RleCompressor roundtrip：单字节
#[test]
fn rle_compressor_roundtrip_single_byte() {
    // Arrange
    let compressor = RleCompressor::new();
    let input = vec![0x42];

    // Act
    let compressed = compressor.compress(&input).unwrap();
    let decompressed = compressor.decompress(&compressed).unwrap();

    // Assert
    assert_eq!(decompressed, input, "单字节 roundtrip 应成功");
}

/// RleCompressor roundtrip：重复数据
#[test]
fn rle_compressor_roundtrip_repeated_data() {
    // Arrange
    let compressor = RleCompressor::new();
    let input = vec![0x41; 100];

    // Act
    let compressed = compressor.compress(&input).unwrap();
    let decompressed = compressor.decompress(&compressed).unwrap();

    // Assert
    assert_eq!(decompressed, input, "重复数据 roundtrip 应成功");
}

/// RleCompressor roundtrip：无重复数据
#[test]
fn rle_compressor_roundtrip_non_repeated_data() {
    // Arrange
    let compressor = RleCompressor::new();
    let input: Vec<u8> = (0..100).collect();

    // Act
    let compressed = compressor.compress(&input).unwrap();
    let decompressed = compressor.decompress(&compressed).unwrap();

    // Assert
    assert_eq!(decompressed, input, "无重复数据 roundtrip 应成功");
}

/// RleCompressor roundtrip：混合数据
#[test]
fn rle_compressor_roundtrip_mixed_data() {
    // Arrange
    let compressor = RleCompressor::new();
    let input: Vec<u8> = (0..50)
        .flat_map(|i| {
            if i % 2 == 0 {
                vec![i as u8; 10] // 偶数：10 个重复
            } else {
                vec![i as u8] // 奇数：单个
            }
        })
        .collect();

    // Act
    let compressed = compressor.compress(&input).unwrap();
    let decompressed = compressor.decompress(&compressed).unwrap();

    // Assert
    assert_eq!(decompressed, input, "混合数据 roundtrip 应成功");
}

// ============================================================
// Section 5: CompressionLayer 集成测试
// ============================================================

/// CompressionLayer put_raw/get_raw 往返
#[test]
fn compression_layer_put_get_roundtrip() {
    // Arrange
    let mock_core = Box::new(MockStorageCore::new());
    let compressor = Box::new(RleCompressor::new());
    let layer = CompressionLayer::new(mock_core, compressor);
    let key = b"test_key";
    let value = b"test_value_with_repeated_charsAAAAAAAAAAAA";

    // Act
    layer.put_raw(key, value).unwrap();
    let retrieved = layer.get_raw(key).unwrap().unwrap();

    // Assert
    assert_eq!(retrieved, value, "put/get roundtrip 应成功");
}

/// CompressionLayer put_raw/get_raw 空值
#[test]
fn compression_layer_put_get_empty_value() {
    // Arrange
    let mock_core = Box::new(MockStorageCore::new());
    let compressor = Box::new(RleCompressor::new());
    let layer = CompressionLayer::new(mock_core, compressor);
    let key = b"test_key";
    let value = b"";

    // Act
    layer.put_raw(key, value).unwrap();
    let retrieved = layer.get_raw(key).unwrap().unwrap();

    // Assert
    assert_eq!(retrieved, value, "空值 roundtrip 应成功");
}

/// CompressionLayer get_raw 不存在的键返回 None
#[test]
fn compression_layer_get_missing_key_returns_none() {
    // Arrange
    let mock_core = Box::new(MockStorageCore::new());
    let compressor = Box::new(RleCompressor::new());
    let layer = CompressionLayer::new(mock_core, compressor);
    let key = b"nonexistent_key";

    // Act
    let result = layer.get_raw(key);

    // Assert
    assert!(result.is_ok(), "get 应成功");
    assert!(result.unwrap().is_none(), "不存在的键应返回 None");
}

/// CompressionLayer delete_raw 传递到内层
#[test]
fn compression_layer_delete_passthrough() {
    // Arrange
    let mock_core = Box::new(MockStorageCore::new());
    let compressor = Box::new(RleCompressor::new());
    let layer = CompressionLayer::new(mock_core, compressor);
    let key = b"test_key";
    let value = b"test_value";

    // Act
    layer.put_raw(key, value).unwrap();
    layer.delete_raw(key).unwrap();
    let result = layer.get_raw(key).unwrap();

    // Assert
    assert!(result.is_none(), "删除后键应不存在");
}

/// CompressionLayer exists_raw 传递到内层
#[test]
fn compression_layer_exists_passthrough() {
    // Arrange
    let mock_core = Box::new(MockStorageCore::new());
    let compressor = Box::new(RleCompressor::new());
    let layer = CompressionLayer::new(mock_core, compressor);
    let key = b"test_key";
    let value = b"test_value";

    // Act & Assert
    layer.put_raw(key, value).unwrap();
    assert!(layer.exists_raw(key).unwrap(), "键应存在");

    layer.delete_raw(key).unwrap();
    assert!(!layer.exists_raw(key).unwrap(), "键应不存在");
}

/// CompressionLayer flush 传递到内层
#[test]
fn compression_layer_flush_passthrough() {
    // Arrange
    let mock_core = Box::new(MockStorageCore::new());
    let compressor = Box::new(RleCompressor::new());
    let layer = CompressionLayer::new(mock_core, compressor);

    // Act & Assert
    let result = layer.flush();

    // Assert
    assert!(result.is_ok(), "flush 应成功");
}

/// CompressionLayer engine_name 返回正确名称
#[test]
fn compression_layer_engine_name() {
    // Arrange
    let mock_core = Box::new(MockStorageCore::new());
    let compressor = Box::new(RleCompressor::new());
    let layer = CompressionLayer::new(mock_core, compressor);

    // Act
    let name = layer.engine_name();

    // Assert
    assert_eq!(name, "compression_layer", "engine_name 应正确");
}

/// CompressionLayer 使用 NoopCompressor
#[test]
fn compression_layer_with_noop_compressor() {
    // Arrange
    let mock_core = Box::new(MockStorageCore::new());
    let compressor = Box::new(NoopCompressor);
    let layer = CompressionLayer::new(mock_core, compressor);
    let key = b"test_key";
    let value = b"test_value";

    // Act
    layer.put_raw(key, value).unwrap();
    let retrieved = layer.get_raw(key).unwrap().unwrap();

    // Assert
    assert_eq!(retrieved, value, "NoopCompressor roundtrip 应成功");
}

// ============================================================
// Section 6: rstest 参数化测试（铁律 22）
// ============================================================

#[rstest]
#[case(0)]
#[case(1)]
#[case(10)]
#[case(50)]
#[case(100)]
#[case(255)]
fn rle_compressor_compress_various_repeat_counts(#[case] count: u8) {
    // Arrange
    let compressor = RleCompressor::new();
    let input = vec![0x42; count as usize];

    // Act
    let result = compressor.compress(&input);

    // Assert
    assert!(result.is_ok(), "count={} 压缩应成功", count);
    let compressed = result.unwrap();
    // count=0: 空输入返回空 Vec
    // count=1: RLE [1, byte] = 2 bytes > 1 byte → 应使用 0xFF 标记
    // count=2: RLE [2, byte] = 2 bytes = 2 bytes → 应使用 0xFF 标记
    // count>=3: RLE [count, byte] = 2 bytes < count bytes → 应使用 0x00 标记
    if count == 0 {
        assert!(compressed.is_empty(), "count=0 应返回空 Vec");
    } else if count <= 2 {
        assert_eq!(compressed[0], 0xFF, "count={} 应标记为未压缩", count);
        assert_eq!(compressed.len(), count as usize + 1, "应包含标记 + 原数据");
    } else {
        assert_eq!(compressed[0], 0x00, "count={} 应标记为已压缩", count);
        assert_eq!(compressed.len(), 3, "应为：标记 + count + byte");
    }
}

#[rstest]
#[case(b"")]
#[case(b"a")]
#[case(b"abc")]
#[case(b"aaaaa")]
#[case(b"abcdefghijklmnopqrstuvwxyz")]
fn rle_compressor_roundtrip_various_inputs(#[case] input: &[u8]) {
    // Arrange
    let compressor = RleCompressor::new();

    // Act
    let compressed = compressor.compress(input).unwrap();
    let decompressed = compressor.decompress(&compressed).unwrap();

    // Assert
    assert_eq!(decompressed, input, "roundtrip 应成功");
}

#[rstest]
#[case(0xFF, "uncompressed marker")]
#[case(0x00, "compressed marker")]
#[case(0x01, "invalid marker")]
#[case(0x42, "invalid marker")]
#[case(0xFF - 1, "invalid marker")]
fn rle_compressor_decompress_various_markers(#[case] marker: u8, #[case] label: &str) {
    // Arrange
    let compressor = RleCompressor::new();
    // 对于 0x00 压缩标记，使用奇数长度触发错误
    let input = if marker == 0x00 {
        vec![marker, 0x00] // 奇数长度：标记 + 1 字节 → 2 字节，减去标记后 1 字节（奇数）
    } else {
        vec![marker, 0x00, 0x00]
    };

    // Act
    let result = compressor.decompress(&input);

    // Assert
    if marker == 0xFF {
        assert!(result.is_ok(), "{} case should succeed", label);
        let decompressed = result.unwrap();
        assert_eq!(decompressed, vec![0x00, 0x00], "未压缩数据应原样返回");
    } else if marker == 0x00 {
        // 奇数长度压缩数据，应失败
        assert!(result.is_err(), "{} case should fail", label);
        let err = result.unwrap_err();
        match err {
            PksError::StorageError(msg) => {
                assert!(
                    msg.contains("RLE 压缩数据长度非法"),
                    "错误消息应说明长度非法"
                );
            }
            _ => panic!("错误类型应为 StorageError"),
        }
    } else {
        // 无效标记（非 0x00 也非 0xFF），应失败
        assert!(result.is_err(), "{} case should fail", label);
        let err = result.unwrap_err();
        match err {
            PksError::StorageError(msg) => {
                assert!(msg.contains("无效的压缩标记"), "错误消息应说明标记无效");
            }
            _ => panic!("错误类型应为 StorageError"),
        }
    }
}
// ============================================================
// Section 7: Proptest 不变量（≥3，铁律 29 步骤 C）
// ============================================================

proptest! {
    #[test]
    fn proptest_rle_compressor_roundtrip(
        input in proptest::collection::vec(0u8..255, 0..1000)
    ) {
        // RleCompressor roundtrip 属性
        let compressor = RleCompressor::new();

        let compressed = compressor.compress(&input).unwrap();
        let decompressed = compressor.decompress(&compressed).unwrap();

        prop_assert_eq!(decompressed, input, "roundtrip 必须还原原值");
    }
}

proptest! {
    #[test]
    fn proptest_noop_compressor_roundtrip(
        input in proptest::collection::vec(0u8..255, 0..1000)
    ) {
        // NoopCompressor roundtrip 属性
        let compressor = NoopCompressor;

        let compressed = compressor.compress(&input).unwrap();
        let decompressed = compressor.decompress(&compressed).unwrap();

        prop_assert_eq!(decompressed, input, "roundtrip 必须还原原值");
    }
}

proptest! {
    #[test]
    fn proptest_compression_not_larger_or_marked_uncompressed(
        input in proptest::collection::vec(0u8..255, 1..500)
    ) {
        // 压缩后长度 ≤ 原长度或标记为未压缩
        let compressor = RleCompressor::new();

        let compressed = compressor.compress(&input).unwrap();

        if compressed[0] == 0x00 {
            // 已压缩：验证更短
            prop_assert!(
                compressed.len() < input.len(),
                "已压缩数据应更短：{} < {}",
                compressed.len(),
                input.len()
            );
        } else {
            // 未压缩：验证标记
            prop_assert_eq!(compressed[0], 0xFF, "未压缩应标记为 0xFF");
        }
    }
}

proptest! {
    #[test]
    fn proptest_odd_length_input_no_panic(
        prefix in 0u8..2u8,
        data in proptest::collection::vec(0u8..255, 0..100)
    ) {
        // 奇数长度输入不 panic
        let mut input = vec![prefix];
        input.extend(data);

        let compressor = RleCompressor::new();
        // compress() 返回 Result<Vec<u8>, PksError>；此处仅验证任意输入不 panic
        let _ = compressor.compress(&input);
    }
}

proptest! {
    #[test]
    fn proptest_compression_layer_roundtrip(
        key in proptest::collection::vec(1u8..255, 1..20),
        value in proptest::collection::vec(0u8..255, 0..1000)
    ) {
        // CompressionLayer roundtrip 属性
        let mock_core = Box::new(MockStorageCore::new());
        let compressor = Box::new(RleCompressor::new());
        let layer = CompressionLayer::new(mock_core, compressor);

        layer.put_raw(&key, &value).unwrap();
        let retrieved = layer.get_raw(&key).unwrap().unwrap();

        prop_assert_eq!(retrieved, value, "CompressionLayer roundtrip 必须成功");
    }
}

/// 空 input roundtrip 属性
#[test]
fn rle_compressor_empty_roundtrip_succeeds() {
    // Arrange
    let compressor = RleCompressor::new();

    // Act
    let compressed = compressor.compress(&[]).unwrap();
    let decompressed = compressor.decompress(&compressed).unwrap();

    // Assert
    assert_eq!(decompressed, Vec::<u8>::new(), "空数据 roundtrip 必须成功");
}
