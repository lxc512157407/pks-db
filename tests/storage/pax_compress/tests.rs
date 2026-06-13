/// pax_compress 模块测试

use pks_db::storage::pax_compress::*;
use pks_db::storage::columnar_store::{ColumnBlock, ColumnValue};

fn make_int_column(values: &[i64]) -> ColumnBlock {
    let mut col = ColumnBlock::new();
    col.row_count = values.len();
    for &v in values {
        col.data.push(ColumnValue::Int64(v));
        col.null_bitmap.push(false);
    }
    col
}

fn make_string_column(values: &[&str]) -> ColumnBlock {
    let mut col = ColumnBlock::new();
    col.row_count = values.len();
    for &s in values {
        col.data.push(ColumnValue::String(s.to_string()));
        col.null_bitmap.push(false);
    }
    col
}

#[test]
fn test_compress_decompress_int() {
    let col = make_int_column(&(0..1000).collect::<Vec<_>>());
    let config = CompressConfig::default();

    let compressed = compress_column(&col, &config).unwrap();
    assert!(compressed.ratio < 1.0);
    assert!(compressed.compressed_size < compressed.original_size);

    let decompressed = decompress_column(&compressed).unwrap();
    assert_eq!(decompressed.len(), 1000);
    for (i, cv) in decompressed.iter().enumerate() {
        assert_eq!(*cv, ColumnValue::Int64(i as i64));
    }
}

#[test]
fn test_compress_decompress_string() {
    let col = make_string_column(&["hello"; 500]);
    let config = CompressConfig::default();

    let compressed = compress_column(&col, &config).unwrap();
    assert!(compressed.ratio < 0.5, "ratio = {}", compressed.ratio);

    let decompressed = decompress_column(&compressed).unwrap();
    assert_eq!(decompressed.len(), 500);
}

#[test]
fn test_skip_small_column() {
    let col = make_int_column(&[1, 2, 3]);
    let config = CompressConfig::default();
    assert!(compress_column(&col, &config).is_none());
}

#[test]
fn test_disabled() {
    let col = make_int_column(&(0..10000).collect::<Vec<_>>());
    let config = CompressConfig::disabled();
    assert!(compress_column(&col, &config).is_none());
}

#[test]
fn test_compress_stats() {
    let cols = vec![
        make_int_column(&(0..1000).collect::<Vec<_>>()),
        make_string_column(&["hello"; 500]),
        make_int_column(&[1, 2, 3]),
    ];
    let config = CompressConfig::default();
    let results = compress_columns(&cols, &config);
    let stats = CompressStats::from_results(&results);

    assert_eq!(stats.total_columns, 3);
    assert_eq!(stats.compressed_columns, 2);
    assert!(stats.avg_ratio < 1.0);
}
