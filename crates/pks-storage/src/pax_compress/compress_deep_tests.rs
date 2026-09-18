//! pax_compress/compress.rs 深靶测试（mutation 前置）：
//! 门矩阵（enabled/row_count/min_size/ratio）+ 解压上限/尺寸失配/损坏容错
//! + push 未 finalize 块的 row_count 权威行数回归锁 + CompressedColumn serde 往返。

use super::compress::{compress_column, compress_columns, decompress_column,
                      decompress_column_with_config};
use super::types::{CompressConfig, CompressedColumn};
use crate::columnar_store::{ColumnBlock, ColumnValue};

fn int_col(n: usize) -> ColumnBlock {
    ColumnBlock::from_values((0..n as i64).map(ColumnValue::I64).collect())
}

/// 伪随机全字节语料（LCG，确定性）——zstd 压不动的语料，触发 ratio 门。
/// 注意必须用全字节域（0..256）Bytes：纯小写字母域 26 值熵 ~4.7bit/字符，
/// zstd 照样能压到 ~0.57（本轮实证）。
fn incompressible_bytes_col(count: usize, len: usize) -> ColumnBlock {
    let mut seed: u64 = 0x9E3779B97F4A7C15;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let vals = (0..count)
        .map(|_| {
            let b: Vec<u8> = (0..len).map(|_| (next() & 0xFF) as u8).collect();
            ColumnValue::Bytes(b)
        })
        .collect();
    ColumnBlock::from_values(vals)
}

/// 伪随机字符串列（保留小写字母域构造，供需要"可压 Str 列"的用例）。
fn incompressible_str_col(count: usize, len: usize) -> ColumnBlock {
    let mut seed: u64 = 0x9E3779B97F4A7C15;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let vals = (0..count)
        .map(|_| {
            let s: String = (0..len)
                .map(|_| char::from(b'a' + (next() % 26) as u8))
                .collect();
            ColumnValue::Str(s)
        })
        .collect();
    ColumnBlock::from_values(vals)
}

/// row_count=0 判空门：空列即使 enabled 也不压缩。
#[test]
fn row_count_zero_gate_none() {
    let col = ColumnBlock::from_values(vec![]);
    assert_eq!(col.row_count, 0);
    assert!(compress_column(&col, &CompressConfig::default()).is_none());
}

/// row_count 权威行数回归锁（真数据丢失压缩修复）：push 构造未 finalize 的块
/// data 仍是空 TypedColumn 占位，但 row_count/pending 已就绪——压缩不得跳过。
#[test]
fn push_unfinalized_block_still_compresses() {
    let mut col = ColumnBlock::new();
    for i in 0..1000 {
        col.push(ColumnValue::I64(i));
    }
    assert_eq!(col.row_count, 1000, "push 维护 row_count");
    let compressed = compress_column(&col, &CompressConfig::default()).expect("未 finalize 块也要压缩");
    assert_eq!(compressed.row_count, 1000, "压缩结果 row_count 同源权威行数");
    let back = decompress_column(&compressed).unwrap();
    assert_eq!(back.len(), 1000);
    assert_eq!(back[7], ColumnValue::I64(7));
}

/// ratio 门：全字节随机 Bytes zstd 压不动（ratio≈1 > min_ratio 0.85）→ None 不亏本压缩。
#[test]
fn incompressible_data_ratio_gate_none() {
    let col = incompressible_bytes_col(100, 64);
    let config = CompressConfig::default();
    let r = compress_column(&col, &config);
    assert!(r.is_none(), "压不动应返回 None，实际 {:?}", r.as_ref().map(|c| c.ratio));
}

/// 压缩级别透传：level 1 与 19 均出 Some 且解压还原（级别只影响压缩率不影响正确性）。
#[test]
fn compression_level_passthrough() {
    for level in [1, 19] {
        let config = CompressConfig { compression_level: level, ..CompressConfig::default() };
        let compressed = compress_column(&int_col(2000), &config)
            .unwrap_or_else(|| panic!("level {level} 应压缩成功"));
        let back = decompress_column(&compressed).unwrap();
        assert_eq!(back.len(), 2000);
        assert_eq!(back[1999], ColumnValue::I64(1999));
    }
}

/// 解压上限：original_size 超过 max_decompress_size → InvalidData（防解压炸弹）。
#[test]
fn decompress_limit_exceeded_err() {
    let compressed = compress_column(&int_col(2000), &CompressConfig::default()).unwrap();
    let tiny = CompressConfig { max_decompress_size: 10, ..CompressConfig::default() };
    let err = decompress_column_with_config(&compressed, &tiny).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(err.to_string().contains("exceeds limit"));
}

/// 解压尺寸失配：声明 original_size 被篡改 → Err（payload 与元数据不一致防线）。
#[test]
fn decompress_size_mismatch_err() {
    let mut compressed = compress_column(&int_col(2000), &CompressConfig::default()).unwrap();
    compressed.original_size += 1;
    let err = decompress_column(&compressed).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(err.to_string().contains("mismatch"));
}

/// 损坏容错（契约两分，本轮实证钉死）：
/// - **帧头损坏（magic）** → InvalidData（zstd 帧级拒绝，确定性）；
/// - **熵编码区中部损坏** → zstd 无内容校验和，可"成功"解出同长度乱数据
///   （长度检查过、deserialize 照样解析）——内容完整性由上层 pax_io
///   CRC32 帧兜底，本层契约只有"不 panic"。
#[test]
fn decompress_corrupt_header_err() {
    let mut compressed = compress_column(&int_col(2000), &CompressConfig::default()).unwrap();
    compressed.data[1] ^= 0xFF; // zstd magic 0xFD2FB528 小端第二字节
    let err = decompress_column(&compressed).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
}

#[test]
fn decompress_corrupt_midstream_never_panics() {
    let mut compressed = compress_column(&int_col(2000), &CompressConfig::default()).unwrap();
    let mid = compressed.data.len() / 2;
    compressed.data[mid] ^= 0xFF;
    match decompress_column(&compressed) {
        Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::InvalidData),
        // 无校验和下的既定语义：长度守恒的乱数据会 Ok——完整性在上层 CRC32
        Ok(back) => assert_eq!(back.len(), 2000, "熵区翻转后长度仍由块头决定"),
    }
}

/// CompressedColumn serde 往返（持久化面：data/row_count/size/ratio 全字段守恒）。
#[test]
fn compressed_column_serde_roundtrip() {
    let compressed = compress_column(&int_col(2000), &CompressConfig::default()).unwrap();
    let json = serde_json::to_string(&compressed).unwrap();
    let back: CompressedColumn = serde_json::from_str(&json).unwrap();
    assert_eq!(back.data, compressed.data);
    assert_eq!(back.row_count, compressed.row_count);
    assert_eq!(back.original_size, compressed.original_size);
    assert_eq!(back.compressed_size, compressed.compressed_size);
    assert!((back.ratio - compressed.ratio).abs() < 1e-12);
}

/// 批量压缩：空输入 → 空输出（列序保持）。
#[test]
fn compress_columns_empty_slice() {
    let out = compress_columns(&[], &CompressConfig::default());
    assert!(out.is_empty());
}

/// min_size 门边界语义（< 严格小于）：serialize 恰好 256 字节的可压列不被跳过。
#[test]
fn compress_min_size_boundary_is_strict_less() {
    let vals: Vec<ColumnValue> = vec![ColumnValue::Str("aaaaaaaaaaa".into()); 16];
    let col = ColumnBlock::from_values(vals);
    let c = compress_column(&col, &CompressConfig::default())
        .expect("original_size==min_size 严格小于语义应压缩");
    assert_eq!(c.original_size, 256, "语料边界自检：恰好 256 字节");
    assert_eq!(c.row_count, 16);
}

/// 解压上限边界：max_decompress_size == original_size 恰好相等 → 放行（> 语义，非 >=）。
#[test]
fn decompress_limit_boundary_at_limit_ok() {
    let c = compress_column(&int_col(2000), &CompressConfig::default()).unwrap();
    let at_limit = CompressConfig {
        max_decompress_size: c.original_size,
        ..CompressConfig::default()
    };
    let back = decompress_column_with_config(&c, &at_limit).expect("恰好等于上限应放行");
    assert_eq!(back.len(), 2000);
}

/// 批量压缩列序保持：大列 Some / 小列 None / 空列 None 逐位对应。
#[test]
fn compress_columns_position_preserved() {
    let cols = vec![
        int_col(2000),
        int_col(3),
        ColumnBlock::from_values(vec![]),
        incompressible_bytes_col(100, 64),
    ];
    let out = compress_columns(&cols, &CompressConfig::default());
    assert_eq!(out.len(), 4);
    assert!(out[0].is_some(), "可压大列");
    assert!(out[1].is_none(), "小列 min_size 门");
    assert!(out[2].is_none(), "空列 row_count 门");
    assert!(out[3].is_none(), "随机语料 ratio 门");
}
