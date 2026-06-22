use pks_db::storage::bitcask::core::BitcaskCore;
use pks_db::storage::core::StorageCore;
use pks_db::storage::pax_backend::core::PaxCore;
use pks_db::storage::pipeline_core::builder::{DynPipeline, PipelineBuilder};
use pks_db::storage::pipeline_core::compress::{Compressor, RleCompressor};
use pks_db::storage::pipeline_core::crypto::Sm4CbcEncryptor;
use pks_db::storage::pipeline_core::wal::{InMemoryWal, WalLayer, WalOp, WalStore};
use std::sync::Arc;

/// 验证 pipeline_core 的完整管道能在真实 StorageCore 上保持读写等价。
#[test]
fn pipeline_core_roundtrip_with_bitcask_core() {
    // Arrange
    let core = BitcaskCore::open_memory().expect("创建 BitcaskCore 失败");
    let pipeline = DynPipeline::build()
        .with_in_memory_wal()
        .with_crypto(Box::new(
            Sm4CbcEncryptor::new(b"plan5-key-16byte", &[0u8; 16])
                .expect("测试密钥 16 字节 + IV 16 字节"),
        ))
        .with_compression(Box::new(RleCompressor::new()))
        .build(Box::new(core));

    // Act
    pipeline
        .put_raw(b"user:1", b"aaaaabbbbcccc")
        .expect("管道写入应成功");
    let value = pipeline.get_raw(b"user:1").expect("管道读取应成功");

    // Assert
    assert_eq!(value, Some(b"aaaaabbbbcccc".to_vec()));
    assert!(pipeline.exists_raw(b"user:1").expect("exists 应成功"));
}

/// 验证 PipelineBuilder 是外部可调用的生产级组装入口。
#[test]
fn pipeline_builder_composes_pax_core() {
    // Arrange
    let pipeline = PipelineBuilder::new()
        .with_in_memory_wal()
        .build(Box::new(PaxCore::new()));

    // Act
    pipeline
        .put_raw(b"metric:1", b"value")
        .expect("写入 PAX core 管道应成功");
    let value = pipeline.get_raw(b"metric:1").expect("读取应成功");

    // Assert
    assert_eq!(value, Some(b"value".to_vec()));
}

/// 验证 PaxCore 的基础读写、扫描和删除行为。
#[test]
fn pax_core_supports_raw_crud_and_scan() {
    // Arrange
    let core = PaxCore::new();

    // Act
    core.put_raw(b"k1", b"v1").expect("写入 k1 应成功");
    core.put_raw(b"k2", b"v2").expect("写入 k2 应成功");
    let mut rows = core.scan_raw().expect("扫描应成功");
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    core.delete_raw(b"k1").expect("删除 k1 应成功");

    // Assert
    assert_eq!(
        core.get_raw(b"k2").expect("读取 k2 应成功"),
        Some(b"v2".to_vec())
    );
    assert_eq!(
        rows,
        vec![
            (b"k1".to_vec(), b"v1".to_vec()),
            (b"k2".to_vec(), b"v2".to_vec())
        ]
    );
    assert_eq!(core.get_raw(b"k1").expect("读取 k1 应成功"), None);
}

/// 验证 RLE 压缩器对重复数据有真实压缩和无损解压。
#[test]
fn rle_compressor_compresses_repetitive_data() {
    // Arrange
    let compressor = RleCompressor::new();
    let input = vec![b'A'; 1000];

    // Act
    let compressed = compressor.compress(&input).expect("压缩应成功");
    let restored = compressor.decompress(&compressed).expect("解压应成功");

    // Assert
    assert!(compressed.len() < input.len(), "重复数据应被压缩");
    assert_eq!(restored, input);
}

/// 验证 WAL 层在写入和删除前都记录日志。
#[test]
fn wal_layer_records_put_and_delete() {
    // Arrange
    let wal = Arc::new(InMemoryWal::new());
    let layer = WalLayer::new(
        Box::new(PaxCore::new()),
        Arc::clone(&wal) as Arc<dyn WalStore>,
    );

    // Act
    layer.put_raw(b"k", b"v").expect("写入应成功");
    layer.delete_raw(b"k").expect("删除应成功");
    let entries = wal.entries();

    // Assert
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].op, WalOp::Put);
    assert_eq!(entries[0].key, b"k");
    assert_eq!(entries[1].op, WalOp::Delete);
}
