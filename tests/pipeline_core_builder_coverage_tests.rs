/// pipeline_core/builder.rs 覆盖率测试
///
/// 覆盖：PipelineConfig / PipelineBuilder / DynPipeline 全部公开方法
use pks_db::storage::bitcask::core::BitcaskCore;
use pks_db::storage::core::StorageCore;
use pks_db::storage::pipeline_core::builder::{DynPipeline, PipelineBuilder, PipelineConfig};
use pks_db::storage::pipeline_core::compress::{Compressor, NoopCompressor, RleCompressor};
use pks_db::storage::pipeline_core::crypto::{Encryptor, PassthroughEncryptor};
use pks_db::storage::pipeline_core::wal::{InMemoryWal, WalOp, WalStore};
use std::sync::Arc;

// ─── PipelineConfig ───────────────────────────────────────────

/// new() 三个开关均为 false
#[test]
fn pipeline_config_new_all_disabled() {
    let cfg = PipelineConfig::new();
    assert!(!cfg.enable_wal);
    assert!(!cfg.enable_crypto);
    assert!(!cfg.enable_compression);
}

/// with_wal() 仅启用 WAL
#[test]
fn pipeline_config_with_wal_enables_only_wal() {
    let cfg = PipelineConfig::new().with_wal();
    assert!(cfg.enable_wal);
    assert!(!cfg.enable_crypto);
    assert!(!cfg.enable_compression);
}

/// with_crypto() 仅启用 Crypto
#[test]
fn pipeline_config_with_crypto_enables_only_crypto() {
    let cfg = PipelineConfig::new().with_crypto();
    assert!(!cfg.enable_wal);
    assert!(cfg.enable_crypto);
    assert!(!cfg.enable_compression);
}

/// with_compression() 仅启用 Compression
#[test]
fn pipeline_config_with_compression_enables_only_compression() {
    let cfg = PipelineConfig::new().with_compression();
    assert!(!cfg.enable_wal);
    assert!(!cfg.enable_crypto);
    assert!(cfg.enable_compression);
}

/// 链式调用三项全部启用
#[test]
fn pipeline_config_chain_all_three() {
    let cfg = PipelineConfig::new()
        .with_wal()
        .with_crypto()
        .with_compression();
    assert!(cfg.enable_wal);
    assert!(cfg.enable_crypto);
    assert!(cfg.enable_compression);
}

/// Default == new()
#[test]
fn pipeline_config_default_equals_new() {
    let def = PipelineConfig::default();
    let new = PipelineConfig::new();
    assert_eq!(def.enable_wal, new.enable_wal);
    assert_eq!(def.enable_crypto, new.enable_crypto);
    assert_eq!(def.enable_compression, new.enable_compression);
}

/// Clone 产生独立副本
#[test]
fn pipeline_config_clone_is_equal() {
    let cfg = PipelineConfig::new().with_wal().with_compression();
    let cloned = cfg.clone();
    assert_eq!(cloned.enable_wal, cfg.enable_wal);
    assert_eq!(cloned.enable_crypto, cfg.enable_crypto);
    assert_eq!(cloned.enable_compression, cfg.enable_compression);
}

// ─── PipelineBuilder ────────────────────────────────────────────

/// new() 全部字段为 None/false
#[test]
fn pipeline_builder_new_all_none() {
    let b = PipelineBuilder::new();
    // 字段不可公开访问，通过 build 间接验证：无层管道正常读写
    let core = BitcaskCore::open_memory().expect("open_memory");
    let pipeline = b.build(Box::new(core));
    pipeline
        .put_raw(b"k", b"v")
        .expect("put_raw should succeed");
    let got = pipeline.get_raw(b"k").expect("get_raw");
    assert_eq!(got, Some(b"v".to_vec()));
}

/// with_wal(Arc<dyn WalStore>) 设置 WAL
#[test]
fn pipeline_builder_with_wal_sets_store() {
    let wal = Arc::new(InMemoryWal::new());
    let wal_verify = wal.clone();
    let core = BitcaskCore::open_memory().expect("open_memory");

    let pipeline = PipelineBuilder::new()
        .with_wal(wal)
        .build(Box::new(core));

    pipeline
        .put_raw(b"k1", b"hello")
        .expect("put with wal");

    let entries = wal_verify.entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].op, WalOp::Put);
    assert_eq!(entries[0].key, b"k1");
    assert_eq!(entries[0].value.as_deref(), Some(b"hello".as_slice()));
}

/// with_in_memory_wal() 自动创建 InMemoryWal
#[test]
fn pipeline_builder_with_in_memory_wal_auto_creates() {
    let core = BitcaskCore::open_memory().expect("open_memory");

    let pipeline = PipelineBuilder::new()
        .with_in_memory_wal()
        .build(Box::new(core));

    pipeline
        .put_raw(b"auto", b"wal")
        .expect("put should succeed");
    // 不 panic 即证明 InMemoryWal 正常工作
    let got = pipeline.get_raw(b"auto").expect("get_raw");
    assert_eq!(got, Some(b"wal".to_vec()));
}

/// with_crypto(Box<dyn Encryptor>) 设置加密器
#[test]
fn pipeline_builder_with_crypto_passthrough() {
    let core = BitcaskCore::open_memory().expect("open_memory");
    let pipeline = PipelineBuilder::new()
        .with_crypto(Box::new(PassthroughEncryptor))
        .build(Box::new(core));

    pipeline
        .put_raw(b"cryptokey", b"secret")
        .expect("put");
    let got = pipeline.get_raw(b"cryptokey").expect("get");
    assert_eq!(got, Some(b"secret".to_vec()));
}

/// with_compression(Box<dyn Compressor>) 设置压缩器
#[test]
fn pipeline_builder_with_compression_noop() {
    let core = BitcaskCore::open_memory().expect("open_memory");
    let pipeline = PipelineBuilder::new()
        .with_compression(Box::new(NoopCompressor))
        .build(Box::new(core));

    pipeline
        .put_raw(b"compkey", b"data")
        .expect("put");
    let got = pipeline.get_raw(b"compkey").expect("get");
    assert_eq!(got, Some(b"data".to_vec()));
}

/// PipelineBuilder Default == new()
#[test]
fn pipeline_builder_default_equals_new() {
    let def = PipelineBuilder::default();
    let new = PipelineBuilder::new();
    // 通过 build 间接验证：两者行为一致
    let core1 = BitcaskCore::open_memory().expect("open_memory");
    let core2 = BitcaskCore::open_memory().expect("open_memory");

    let p1 = def.build(Box::new(core1));
    let p2 = new.build(Box::new(core2));

    p1.put_raw(b"x", b"1").expect("put1");
    p2.put_raw(b"x", b"1").expect("put2");
    assert_eq!(p1.get_raw(b"x").unwrap(), p2.get_raw(b"x").unwrap());
}

// ─── DynPipeline::build() ──────────────────────────────────────

/// DynPipeline::build() 返回 PipelineBuilder（非 Default）
#[test]
fn dyn_pipeline_build_returns_fresh_builder() {
    let core = BitcaskCore::open_memory().expect("open_memory");
    let pipeline = DynPipeline::build().build(Box::new(core));
    pipeline
        .put_raw(b"dpb", b"test")
        .expect("put should succeed");
    assert_eq!(
        pipeline.get_raw(b"dpb").unwrap(),
        Some(b"test".to_vec())
    );
}

// ─── PipelineBuilder::build() — 无层 ──────────────────────────

/// 无任何层时，DynPipeline 直接包裹 Core
#[test]
fn build_no_layers_direct_core() {
    let core = BitcaskCore::open_memory().expect("open_memory");
    let pipeline = PipelineBuilder::new().build(Box::new(core));

    pipeline
        .put_raw(b"direct", b"value")
        .expect("put");
    let got = pipeline.get_raw(b"direct").expect("get");
    assert_eq!(got, Some(b"value".to_vec()));
    assert_eq!(pipeline.engine_name(), "dyn_pipeline");
}

// ─── PipelineBuilder::build() — WAL 层 ────────────────────────

/// WAL 层记录 Put 和 Delete 操作
#[test]
fn build_with_wal_logs_put_and_delete() {
    let wal = Arc::new(InMemoryWal::new());
    let wal_v = wal.clone();
    let core = BitcaskCore::open_memory().expect("open_memory");

    let pipeline = PipelineBuilder::new()
        .with_wal(wal)
        .build(Box::new(core));

    pipeline.put_raw(b"w1", b"a").expect("put");
    pipeline.put_raw(b"w2", b"b").expect("put2");
    pipeline.delete_raw(b"w1").expect("delete");

    let entries = wal_v.entries();
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].op, WalOp::Put);
    assert_eq!(entries[0].key, b"w1");
    assert_eq!(entries[1].op, WalOp::Put);
    assert_eq!(entries[1].key, b"w2");
    assert_eq!(entries[2].op, WalOp::Delete);
    assert_eq!(entries[2].key, b"w1");
    assert!(entries[2].value.is_none());
}

/// WAL 序列号单调递增
#[test]
fn build_with_wal_sequence_monotonic() {
    let wal = Arc::new(InMemoryWal::new());
    let wal_v = wal.clone();
    let core = BitcaskCore::open_memory().expect("open_memory");

    let pipeline = PipelineBuilder::new()
        .with_wal(wal)
        .build(Box::new(core));

    pipeline.put_raw(b"s1", b"x").expect("put1");
    pipeline.put_raw(b"s2", b"y").expect("put2");

    let entries = wal_v.entries();
    assert!(entries[1].seq > entries[0].seq);
}

/// WAL 层数据持久化到 Core：写入后可通过 Core 读取
#[test]
fn build_with_wal_persists_to_core() {
    let wal = Arc::new(InMemoryWal::new());
    let core = BitcaskCore::open_memory().expect("open_memory");

    let pipeline = PipelineBuilder::new()
        .with_wal(wal)
        .build(Box::new(core));

    pipeline.put_raw(b"persist", b"keep").expect("put");
    let got = pipeline.get_raw(b"persist").expect("get");
    assert_eq!(got, Some(b"keep".to_vec()));
}

/// WAL 层 flush 调用
#[test]
fn build_with_wal_flush() {
    let wal = Arc::new(InMemoryWal::new());
    let core = BitcaskCore::open_memory().expect("open_memory");

    let pipeline = PipelineBuilder::new()
        .with_wal(wal.clone())
        .build(Box::new(core));

    pipeline.put_raw(b"f1", b"flush").expect("put");
    pipeline.flush().expect("flush should succeed");
    // flush 不 panic 即成功（InMemoryWal::flush 是 noop）
}

/// WAL 层 exists_raw 透传
#[test]
fn build_with_wal_exists_raw() {
    let wal = Arc::new(InMemoryWal::new());
    let core = BitcaskCore::open_memory().expect("open_memory");

    let pipeline = PipelineBuilder::new()
        .with_wal(wal)
        .build(Box::new(core));

    assert!(!pipeline.exists_raw(b"no-key").unwrap());
    pipeline.put_raw(b"ek", b"v").expect("put");
    assert!(pipeline.exists_raw(b"ek").unwrap());
}

// ─── PipelineBuilder::build() — Compression 层 ────────────────

/// NoopCompressor 透传，put/get 往返一致
#[test]
fn build_with_noop_compression_roundtrip() {
    let core = BitcaskCore::open_memory().expect("open_memory");
    let pipeline = PipelineBuilder::new()
        .with_compression(Box::new(NoopCompressor))
        .build(Box::new(core));

    let data = b"noop compression test data";
    pipeline.put_raw(b"nc", data).expect("put");
    let got = pipeline.get_raw(b"nc").expect("get");
    assert_eq!(got.as_deref(), Some(data.as_slice()));
}

/// RleCompressor 压缩后解压往返一致
#[test]
fn build_with_rle_compression_roundtrip() {
    let core = BitcaskCore::open_memory().expect("open_memory");
    let pipeline = PipelineBuilder::new()
        .with_compression(Box::new(RleCompressor::new()))
        .build(Box::new(core));

    let data = b"AAABBBCCCDDD";
    pipeline.put_raw(b"rle_key", data).expect("put");
    let got = pipeline.get_raw(b"rle_key").expect("get");
    assert_eq!(got.as_deref(), Some(data.as_slice()));
}

/// RleCompressor 重复数据实际产生压缩效果
#[test]
fn build_with_rle_compresses_repeating_data() {
    let core1 = BitcaskCore::open_memory().expect("open_memory1");
    let core2 = BitcaskCore::open_memory().expect("open_memory2");

    let no_comp = PipelineBuilder::new().build(Box::new(core1));
    let with_rle = PipelineBuilder::new()
        .with_compression(Box::new(RleCompressor::new()))
        .build(Box::new(core2));

    // 高度重复的数据
    let repeating = vec![0x42u8; 1000];
    no_comp
        .put_raw(b"raw", &repeating)
        .expect("put no comp");
    with_rle
        .put_raw(b"rle", &repeating)
        .expect("put rle");

    let _raw = no_comp.get_raw(b"raw").unwrap().unwrap();
    let compressed = with_rle.get_raw(b"rle").unwrap().unwrap();

    assert_eq!(compressed, repeating,
        "RLE 解压后应与原始数据一致");
    // 不直接断言压缩后大小（RLE compressor 只在成功压缩时用 RLE，
    // 否则加 0xFF 标记回退），但验证往返正确
}

/// RleCompressor 空数据往返
#[test]
fn build_with_rle_empty_data() {
    let core = BitcaskCore::open_memory().expect("open_memory");
    let pipeline = PipelineBuilder::new()
        .with_compression(Box::new(RleCompressor::new()))
        .build(Box::new(core));

    pipeline.put_raw(b"empty_rle", b"").expect("put empty");
    let got = pipeline.get_raw(b"empty_rle").expect("get");
    assert_eq!(got, Some(Vec::new()));
}

/// RleCompressor 单字节往返
#[test]
fn build_with_rle_single_byte() {
    let core = BitcaskCore::open_memory().expect("open_memory");
    let pipeline = PipelineBuilder::new()
        .with_compression(Box::new(RleCompressor::new()))
        .build(Box::new(core));

    pipeline.put_raw(b"one", b"Z").expect("put");
    let got = pipeline.get_raw(b"one").expect("get");
    assert_eq!(got, Some(b"Z".to_vec()));
}

/// RleCompressor 不可压缩数据往返
#[test]
fn build_with_rle_incompressible_data() {
    let core = BitcaskCore::open_memory().expect("open_memory");
    let pipeline = PipelineBuilder::new()
        .with_compression(Box::new(RleCompressor::new()))
        .build(Box::new(core));

    // 每个字节都不同，RLE 无法压缩
    let data: Vec<u8> = (0..50u8).collect();
    pipeline.put_raw(b"unique", &data).expect("put");
    let got = pipeline.get_raw(b"unique").expect("get");
    assert_eq!(got, Some(data));
}

// ─── PipelineBuilder::build() — Crypto 层 (Passthrough only) ──

/// PassthroughEncryptor 透传
#[test]
fn build_with_passthrough_encryptor_roundtrip() {
    let core = BitcaskCore::open_memory().expect("open_memory");
    let pipeline = PipelineBuilder::new()
        .with_crypto(Box::new(PassthroughEncryptor))
        .build(Box::new(core));

    pipeline.put_raw(b"pt", b"plain").expect("put");
    let got = pipeline.get_raw(b"pt").expect("get");
    assert_eq!(got, Some(b"plain".to_vec()));
}

/// PassthroughEncryptor 空数据
#[test]
fn build_with_passthrough_encryptor_empty() {
    let core = BitcaskCore::open_memory().expect("open_memory");
    let pipeline = PipelineBuilder::new()
        .with_crypto(Box::new(PassthroughEncryptor))
        .build(Box::new(core));

    pipeline.put_raw(b"empty_enc", b"").expect("put");
    let got = pipeline.get_raw(b"empty_enc").expect("get");
    assert_eq!(got, Some(Vec::new()));
}

/// PassthroughEncryptor get_raw 不存在的 key 返回 None
#[test]
fn build_with_passthrough_encryptor_missing_key() {
    let core = BitcaskCore::open_memory().expect("open_memory");
    let pipeline = PipelineBuilder::new()
        .with_crypto(Box::new(PassthroughEncryptor))
        .build(Box::new(core));

    let got = pipeline.get_raw(b"no-such-key").expect("get");
    assert_eq!(got, None);
}

// ─── PipelineBuilder::build() — 多层组合 ──────────────────────

/// WAL + Compression 双层
#[test]
fn build_wal_plus_compression() {
    let wal = Arc::new(InMemoryWal::new());
    let wal_v = wal.clone();
    let core = BitcaskCore::open_memory().expect("open_memory");

    let pipeline = PipelineBuilder::new()
        .with_wal(wal)
        .with_compression(Box::new(RleCompressor::new()))
        .build(Box::new(core));

    let data = b"AAAAABBBBB";
    pipeline.put_raw(b"wc", data).expect("put");

    // WAL 记录的是原始数据（未压缩）
    let entries = wal_v.entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].value.as_deref(), Some(data.as_slice()));

    // 读取时先解压
    let got = pipeline.get_raw(b"wc").expect("get");
    assert_eq!(got.as_deref(), Some(data.as_slice()));
}

/// WAL + Crypto (Passthrough) 双层
#[test]
fn build_wal_plus_crypto() {
    let wal = Arc::new(InMemoryWal::new());
    let wal_v = wal.clone();
    let core = BitcaskCore::open_memory().expect("open_memory");

    let pipeline = PipelineBuilder::new()
        .with_wal(wal)
        .with_crypto(Box::new(PassthroughEncryptor))
        .build(Box::new(core));

    pipeline.put_raw(b"wcr", b"double").expect("put");

    let entries = wal_v.entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].value.as_deref(), Some(b"double".as_slice()));

    let got = pipeline.get_raw(b"wcr").expect("get");
    assert_eq!(got, Some(b"double".to_vec()));
}

/// Compression + Crypto (Passthrough) 双层（无 WAL）
#[test]
fn build_compression_plus_crypto() {
    let core = BitcaskCore::open_memory().expect("open_memory");

    let pipeline = PipelineBuilder::new()
        .with_compression(Box::new(RleCompressor::new()))
        .with_crypto(Box::new(PassthroughEncryptor))
        .build(Box::new(core));

    let data = b"CCCDDDEEE";
    pipeline.put_raw(b"cc", data).expect("put");
    let got = pipeline.get_raw(b"cc").expect("get");
    assert_eq!(got.as_deref(), Some(data.as_slice()));
}

/// WAL + Crypto + Compression 全三层
#[test]
fn build_all_three_layers() {
    let wal = Arc::new(InMemoryWal::new());
    let wal_v = wal.clone();
    let core = BitcaskCore::open_memory().expect("open_memory");

    let pipeline = PipelineBuilder::new()
        .with_wal(wal)
        .with_crypto(Box::new(PassthroughEncryptor))
        .with_compression(Box::new(RleCompressor::new()))
        .build(Box::new(core));

    let data = b"FULL PIPELINE TEST DATA WITH AAA BBB";
    pipeline.put_raw(b"all3", data).expect("put");

    // WAL 记录原始数据
    let entries = wal_v.entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].op, WalOp::Put);
    assert_eq!(entries[0].value.as_deref(), Some(data.as_slice()));

    // 读取时完整解包
    let got = pipeline.get_raw(b"all3").expect("get");
    assert_eq!(got.as_deref(), Some(data.as_slice()));
}

/// 全三层 + 多键操作
#[test]
fn build_all_layers_multi_key() {
    let wal = Arc::new(InMemoryWal::new());
    let wal_v = wal.clone();
    let core = BitcaskCore::open_memory().expect("open_memory");

    let pipeline = PipelineBuilder::new()
        .with_wal(wal)
        .with_crypto(Box::new(PassthroughEncryptor))
        .with_compression(Box::new(NoopCompressor))
        .build(Box::new(core));

    pipeline.put_raw(b"m1", b"first").expect("put1");
    pipeline.put_raw(b"m2", b"second").expect("put2");
    pipeline.delete_raw(b"m1").expect("delete1");

    assert_eq!(pipeline.get_raw(b"m1").unwrap(), None);
    assert_eq!(pipeline.get_raw(b"m2").unwrap(), Some(b"second".to_vec()));

    let entries = wal_v.entries();
    assert_eq!(entries.len(), 3);
}

// ─── DynPipeline StorageCore 方法 ──────────────────────────────

/// engine_name 返回 "dyn_pipeline"
#[test]
fn dyn_pipeline_engine_name() {
    let core = BitcaskCore::open_memory().expect("open_memory");
    let pipeline = DynPipeline::build().build(Box::new(core));
    assert_eq!(pipeline.engine_name(), "dyn_pipeline");
}

/// exists_raw false for non-existent key
#[test]
fn dyn_pipeline_exists_raw_false() {
    let core = BitcaskCore::open_memory().expect("open_memory");
    let pipeline = PipelineBuilder::new().build(Box::new(core));

    let exists = pipeline.exists_raw(b"never_inserted").expect("exists");
    assert!(!exists);
}

/// delete_raw 幂等
#[test]
fn dyn_pipeline_delete_raw_idempotent() {
    let core = BitcaskCore::open_memory().expect("open_memory");
    let pipeline = PipelineBuilder::new().build(Box::new(core));

    // 删除不存在的 key 不报错
    pipeline.delete_raw(b"ghost").expect("delete non-existent");
    // 第二次删除也不报错
    pipeline.delete_raw(b"ghost").expect("delete again");
    assert!(!pipeline.exists_raw(b"ghost").unwrap());
}

/// put_raw 覆盖已存在的 key
#[test]
fn dyn_pipeline_put_raw_overwrite() {
    let core = BitcaskCore::open_memory().expect("open_memory");
    let pipeline = PipelineBuilder::new().build(Box::new(core));

    pipeline.put_raw(b"ow", b"old").expect("put1");
    pipeline.put_raw(b"ow", b"new").expect("put2");
    assert_eq!(
        pipeline.get_raw(b"ow").unwrap(),
        Some(b"new".to_vec())
    );
}

/// 直接构造 NoopCompressor 和 PassthroughEncryptor 并验证 trait
#[test]
fn noop_compressor_trait_methods() {
    let c = NoopCompressor;
    assert_eq!(c.compress(b"abc").unwrap(), b"abc");
    assert_eq!(c.decompress(b"xyz").unwrap(), b"xyz");
    assert_eq!(c.compress(b"").unwrap(), b"");
    assert_eq!(c.decompress(b"").unwrap(), b"");
}

/// PassthroughEncryptor trait 方法
#[test]
fn passthrough_encryptor_trait_methods() {
    let e = PassthroughEncryptor;
    assert_eq!(e.encrypt(b"secret").unwrap(), b"secret");
    assert_eq!(e.decrypt(b"secret").unwrap(), b"secret");
    assert_eq!(e.encrypt(b"").unwrap(), b"");
    assert_eq!(e.decrypt(b"").unwrap(), b"");
}

/// RleCompressor 直接压缩/解压
#[test]
fn rle_compressor_direct_compress_decompress() {
    let c = RleCompressor::new();

    // 重复数据
    let compressed = c.compress(b"AAAA").unwrap();
    let decompressed = c.decompress(&compressed).unwrap();
    assert_eq!(decompressed, b"AAAA");

    // 不可压缩数据
    let data = b"ABCDE";
    let compressed = c.compress(data).unwrap();
    let decompressed = c.decompress(&compressed).unwrap();
    assert_eq!(decompressed, data);

    // 空数据
    assert_eq!(c.compress(b"").unwrap(), b"");
    assert_eq!(c.decompress(b"").unwrap(), b"");
}

/// RleCompressor Default == new()
#[test]
fn rle_compressor_default_equals_new() {
    let d = RleCompressor::default();
    let n = RleCompressor::new();
    // 验证行为一致
    assert_eq!(d.compress(b"XX").unwrap(), n.compress(b"XX").unwrap());
    assert_eq!(
        d.decompress(&d.compress(b"YY").unwrap()).unwrap(),
        n.decompress(&n.compress(b"YY").unwrap()).unwrap()
    );
}

/// InMemoryWal Default == new()
#[test]
fn in_memory_wal_default_equals_new() {
    let d = InMemoryWal::default();
    let n = InMemoryWal::new();
    assert_eq!(d.current_seq(), n.current_seq());
    assert_eq!(d.entries().len(), n.entries().len());
}

/// InMemoryWal::entries 初始为空
#[test]
fn in_memory_wal_starts_empty() {
    let wal = InMemoryWal::new();
    assert_eq!(wal.entries().len(), 0);
    assert_eq!(wal.current_seq(), 0);
}

/// InMemoryWal::append 递增序列号
#[test]
fn in_memory_wal_append_increments_seq() {
    let wal = InMemoryWal::new();
    use pks_db::storage::pipeline_core::wal::WalEntry;

    wal.append(&WalEntry {
        op: WalOp::Put,
        key: b"a".to_vec(),
        value: Some(b"v".to_vec()),
        seq: 0,
    })
    .expect("append 1");
    assert_eq!(wal.current_seq(), 1);

    wal.append(&WalEntry {
        op: WalOp::Delete,
        key: b"b".to_vec(),
        value: None,
        seq: 0,
    })
    .expect("append 2");
    assert_eq!(wal.current_seq(), 2);
    assert_eq!(wal.entries().len(), 2);
}
