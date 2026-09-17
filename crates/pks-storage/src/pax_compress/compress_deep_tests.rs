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

/// 伪随机字符串列（LCG，确定性）——zstd 压不动的语料，触发 ratio 门。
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

/// ratio 门：随机字符串 zstd 压不动（ratio≈1 > min_ratio 0.85）→ None 不亏本压缩。
#[test]
fn incompressible_data_ratio_gate_none() {
    let col = incompressible_str_col(100, 48);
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

/// 损坏 zstd 流 → InvalidData（不 panic）。
#[test]
fn decompress_corrupt_stream_err() {
    let mut compressed = compress_column(&int_col(2000), &CompressConfig::default()).unwrap();
    let mid = compressed.data.len() / 2;
    compressed.data[mid] ^= 0xFF;
    // 篡改后要么 Err 要么尺寸失配 Err——总之不 panic 且不产出错误数据
    match decompress_column(&compressed) {
        Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::InvalidData),
        Ok(back) => assert_ne!(back.len(), 2000, "损坏流解出正确行数才需要担心"),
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

/// 批量压缩列序保持：大列 Some / 小列 None / 空列 None 逐位对应。
#[test]
fn compress_columns_position_preserved() {
    let cols = vec![
        int_col(2000),
        int_col(3),
        ColumnBlock::from_values(vec![]),
        incompressible_str_col(100, 48),
    ];
    let out = compress_columns(&cols, &CompressConfig::default());
    assert_eq!(out.len(), 4);
    assert!(out[0].is_some(), "可压大列");
    assert!(out[1].is_none(), "小列 min_size 门");
    assert!(out[2].is_none(), "空列 row_count 门");
    assert!(out[3].is_none(), "随机语料 ratio 门");
}
