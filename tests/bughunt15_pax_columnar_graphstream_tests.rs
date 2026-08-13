//! ROUND-BugHunt-15：pax_compress + columnar_store + graph_stream 边界/异常 bug 猎杀

use pks_db::storage::columnar_store::{ColumnBlock, ColumnValue};
use pks_db::storage::graph_stream::sketch::HourglassSketch;
use pks_db::storage::graph_stream::types::HourglassConfig;
use pks_db::storage::pax_compress::{CompressConfig, compress_column, decompress_column};

// ──────────────────────────────────────────────
// 1. pax_compress 边界
// ──────────────────────────────────────────────

fn make_column(data: Vec<ColumnValue>) -> ColumnBlock {
    let mut block = ColumnBlock::new();
    for v in data {
        block.push(v);
    }
    block
}

#[test]
fn compress_empty_column_returns_none() {
    let col = make_column(vec![]);
    let config = CompressConfig::default();
    assert!(compress_column(&col, &config).is_none());
}

#[test]
fn compress_disabled_returns_none() {
    let col = make_column(vec![ColumnValue::I64(42); 100]);
    let config = CompressConfig::disabled();
    assert!(compress_column(&col, &config).is_none());
}

#[test]
fn compress_below_min_size_returns_none() {
    let col = make_column(vec![ColumnValue::I64(42)]);
    let config = CompressConfig {
        min_size: 10000,
        ..Default::default()
    };
    assert!(compress_column(&col, &config).is_none());
}

#[test]
fn compress_decompress_roundtrip() {
    let data: Vec<ColumnValue> = (0..200).map(|i| ColumnValue::I64(i * 1000)).collect();
    let col = make_column(data.clone());
    let config = CompressConfig::default();
    let compressed = compress_column(&col, &config);
    // 高重复数据可能不压缩，也可能压缩成功
    if let Some(comp) = compressed {
        let decompressed = decompress_column(&comp).expect("解压应成功");
        assert_eq!(decompressed.len(), data.len());
        for (orig, dec) in data.iter().zip(decompressed.iter()) {
            assert_eq!(orig, dec, "往返应一致");
        }
    }
}

#[test]
fn compress_mixed_types_roundtrip() {
    let data = vec![
        ColumnValue::I64(1),
        ColumnValue::F64(std::f64::consts::PI),
        ColumnValue::Str("hello".to_string()),
        ColumnValue::Bool(true),
        ColumnValue::Null,
        ColumnValue::Str("world".to_string()),
    ];
    let col = make_column(data.clone());
    let config = CompressConfig {
        min_size: 10, // 降低阈值确保压缩触发
        ..Default::default()
    };
    if let Some(comp) = compress_column(&col, &config) {
        let decompressed = decompress_column(&comp).expect("解压应成功");
        assert_eq!(decompressed.len(), data.len());
        for (orig, dec) in data.iter().zip(decompressed.iter()) {
            assert_eq!(orig, dec);
        }
    }
}

// ──────────────────────────────────────────────
// 2. columnar_store 边界
// ──────────────────────────────────────────────

#[test]
fn column_block_empty_get_returns_none() {
    let block = ColumnBlock::new();
    assert!(block.get(0).is_none());
}

#[test]
fn column_block_push_and_get() {
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::I64(42));
    assert_eq!(block.row_count, 1);
    assert_eq!(block.get(0), Some(ColumnValue::I64(42)));
}

#[test]
fn column_block_scan_range_empty() {
    let block = ColumnBlock::new();
    assert!(block.scan_range(0, 10).is_empty());
}

#[test]
fn column_block_scan_range_out_of_bounds() {
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::I64(1));
    block.push(ColumnValue::I64(2));
    assert!(block.scan_range(10, 20).is_empty(), "越界 start 应返回空");
}

#[test]
fn column_block_scan_range_end_before_start() {
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::I64(1));
    block.push(ColumnValue::I64(2));
    assert!(block.scan_range(1, 0).is_empty(), "end < start 应返回空");
}

#[test]
fn column_block_scan_range_normal() {
    let mut block = ColumnBlock::new();
    for i in 0..10 {
        block.push(ColumnValue::I64(i));
    }
    let result = block.scan_range(3, 7);
    assert_eq!(result.len(), 4);
    assert_eq!(result[0], (3, ColumnValue::I64(3)));
    assert_eq!(result[3], (6, ColumnValue::I64(6)));
}

#[test]
fn column_block_zone_map_all_nulls() {
    let mut block = ColumnBlock::new();
    for _ in 0..5 {
        block.push(ColumnValue::Null);
    }
    block.compute_zone_map();
    // 全 Null 时 zone_map 应为 None（min/max 未更新）
    assert!(block.zone_map.is_none());
}

#[test]
fn column_block_zone_map_mixed() {
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::I64(5));
    block.push(ColumnValue::Null);
    block.push(ColumnValue::I64(3));
    block.push(ColumnValue::I64(10));
    block.compute_zone_map();
    let zm = block.zone_map.as_ref().expect("应有 zone map");
    assert_eq!(zm.min, ColumnValue::I64(3));
    assert_eq!(zm.max, ColumnValue::I64(10));
    assert_eq!(zm.null_count, 1);
    assert_eq!(zm.distinct_count, 3);
}

#[test]
fn column_block_auto_encode_rle() {
    let mut block = ColumnBlock::new();
    // 连续相同值 → RLE
    for _ in 0..100 {
        block.push(ColumnValue::I64(42));
    }
    block.auto_encode();
    assert!(
        matches!(
            block.encoding,
            pks_db::storage::columnar_store::Encoding::RLE { .. }
        ),
        "连续相同值应选择 RLE"
    );
}

#[test]
fn column_block_auto_encode_plain() {
    let mut block = ColumnBlock::new();
    // 随机值 → Plain
    for i in 0..100 {
        block.push(ColumnValue::F64(i as f64 * 1.7));
    }
    block.auto_encode();
    assert_eq!(
        block.encoding,
        pks_db::storage::columnar_store::Encoding::Plain
    );
}

#[test]
fn column_block_auto_encode_empty() {
    let mut block = ColumnBlock::new();
    block.auto_encode();
    assert_eq!(
        block.encoding,
        pks_db::storage::columnar_store::Encoding::Plain
    );
}

#[test]
fn column_block_filter() {
    let mut block = ColumnBlock::new();
    for i in 0..10 {
        block.push(ColumnValue::I64(i));
    }
    let even = block.filter(|v| {
        if let ColumnValue::I64(n) = v {
            *n % 2 == 0
        } else {
            false
        }
    });
    assert_eq!(even, vec![0, 2, 4, 6, 8]);
}

// ──────────────────────────────────────────────
// 3. HourglassSketch 边界
// ──────────────────────────────────────────────

#[test]
fn sketch_empty_query() {
    let s = HourglassSketch::with_default();
    assert_eq!(s.query_edge_weight("a", "b"), 0);
    assert_eq!(s.query_degree("x").out_degree, 0);
    assert_eq!(s.edge_count(), 0);
    assert_eq!(s.node_count(), 0);
    assert!(s.heavy_edges().is_empty());
}

#[test]
fn sketch_single_edge() {
    let mut s = HourglassSketch::with_default();
    s.add_edge("a", "b", 5);
    let w = s.query_edge_weight("a", "b");
    assert!(w >= 5, "权重应 >= 5 (CM sketch 上界)");
    assert_eq!(s.edge_count(), 1);
    let deg = s.query_degree("a");
    assert_eq!(deg.out_degree, 1);
    assert_eq!(deg.in_degree, 0);
    let deg_b = s.query_degree("b");
    assert_eq!(deg_b.in_degree, 1);
    assert_eq!(deg_b.out_degree, 0);
}

#[test]
fn sketch_repeated_edge_accumulates() {
    let mut s = HourglassSketch::with_default();
    s.add_edge("a", "b", 3);
    s.add_edge("a", "b", 4);
    let w = s.query_edge_weight("a", "b");
    assert!(w >= 7, "重复添加应累积: expected >= 7, got {}", w);
}

#[test]
fn sketch_heavy_edge_promotion() {
    let config = HourglassConfig {
        heavy_threshold: 10,
        ..Default::default()
    };
    let mut s = HourglassSketch::new(config);
    s.add_edge("x", "y", 15);
    let heavy = s.heavy_edges();
    assert_eq!(heavy.len(), 1);
    assert_eq!(heavy[0].src, "x");
    assert_eq!(heavy[0].dst, "y");
}

#[test]
fn sketch_top_nodes_empty() {
    let s = HourglassSketch::with_default();
    assert!(s.top_nodes(10).is_empty());
}

#[test]
fn sketch_top_nodes_k_zero() {
    let mut s = HourglassSketch::with_default();
    s.add_edge("a", "b", 5);
    assert!(s.top_nodes(0).is_empty());
}

#[test]
fn sketch_top_nodes_ranked() {
    let mut s = HourglassSketch::with_default();
    s.add_edge("a", "b", 100);
    s.add_edge("c", "d", 50);
    s.add_edge("e", "f", 200);
    let top = s.top_nodes(2);
    assert_eq!(top.len(), 2);
    // 按 total_weight 降序
    assert!(top[0].total_weight >= top[1].total_weight);
}

#[test]
fn sketch_config_zero_rows_cols() {
    // 配置 rows=0, cols=0 时应 clamp 到 1
    let config = HourglassConfig {
        rows: 0,
        cols: 0,
        heavy_rows: 0,
        heavy_cols: 0,
        heavy_threshold: 10,
    };
    let mut s = HourglassSketch::new(config);
    // 不应 panic
    s.add_edge("a", "b", 5);
    assert_eq!(s.query_edge_weight("a", "b"), 5);
}

#[test]
fn sketch_saturating_add_prevents_overflow() {
    let mut s = HourglassSketch::with_default();
    s.add_edge("a", "b", u64::MAX);
    s.add_edge("a", "b", 10);
    let deg = s.query_degree("a");
    // total_weight 应 saturate 而非 panic：u64::MAX + 10（saturating）必须停留在 u64::MAX，
    // 而非 wrap 回小数
    assert_eq!(deg.total_weight, u64::MAX);
}
