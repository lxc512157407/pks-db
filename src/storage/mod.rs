//! 存储层核心模块
//!
//! 🟡-3 审计备注（batch 15）：`src/storage/` 下存在 80+ 测试文件（round*_boundary_tests.rs、
//! bughunt*_boundary_tests.rs 等），属刻意设计。AGENTS.md 铁律 16/17 要求 AAA + 精确断言，
//! 测试按模块/场景拆分保持单一职责，便于定位失败场景；合并同类测试会增加无关测试的编译
//! 依赖、增大单文件体积、降低可读性。当前架构符合项目规范，不建议合并。
//!
//! --- 第三批审核排除备注（测试卫生类）---
//! 第三批审核报告（50+ 测试文件深度审核）经逐项源码核实，结论如下：
//!
//! 已修复（勿重复统计）：
//! - 🔴5 ssrf_bypass_attack "无断言" → 失实，所有攻击测试均有 assert!(is_err())（BATCH12-🔴-6）
//! - 🔴6 sm2_gpu "#[ignore] 无原因" → 失实，每个 ignore 带原因字符串；mod_test 无 ignore
//! - 🔴7 should_panic "无 expected" → 失实，全仓 storage 测试 0 个缺 expected
//! - simple_handle_tests "无断言" → 失实，有 assert!(handle != 0)
//!
//! 已修复（本轮 BATCH12-🔴-4/5）：
//! - 🔴3/🔴4 round39+round40 恒真断言 + 假并发 → 已改为具体断言 + Arc 共享 engine
//! - 🔴1 simple_actuate_debug → 已删除（src/storage 死文件 + tests/ 调试脚本）
//!
//! 刻意设计（勿重复统计）：
//! - 🔴2 camal_tuner 全注释 → 引用私有类型，刻意注释保留
//! - 🟠8/🟡 重复 round* 文件 → 见上述 🟡-3，按场景拆分是刻意设计
//! - 🟠10 性能阈值 <10s → 内存引擎冒烟测试非基准测试，用 criterion 是独立工程
//! - 🟠11 secure_pax 环境变量 → 见 storage_column_chunk_secure_tests.rs 顶部 BATCH12 审计备注

/// 测试公共辅助（setup_test_engine），从 50+ 文件提取的重复定义统一到此处。
pub use pks_storage::adaptive_cache;
pub use pks_storage::aeris_filter;
#[cfg(feature = "ai-native")]
pub mod agent_memory;
// auto_embed 始终编译：EmbedGlobalConfig/EmbedConfig 是 PksConfig 字段类型（纯数据结构，~1120行）
#[cfg(feature = "learned-index")]
pub use pks_storage::alt_index;
#[cfg(feature = "approx-query")]
pub mod approx_query_cache;
#[cfg(feature = "approx-query")]
pub mod approximate_query;
pub mod auto_embed;

pub mod binary_codec;
/// Plan34 S3-c 批2B：bitcask 家族+随行件已迁 crates/pks-bitcask，原位转发。
pub use pks_bitcask::bitcask;
pub use pks_bitcask::bitcask_backend;
pub use pks_bitcask::bloom;
#[cfg(feature = "fulltext")]
pub mod bm25;
pub use pks_bitcask::camal_tuner;
pub use pks_storage::column_chunk_secure;
pub use pks_storage::columnar_store;
pub use pks_storage::compact;
pub use pks_storage::persistence;
/// 存储后端
pub use pks_bitcask::core;
pub use pks_bitcask::crdt;
pub use pks_bitcask::crdt_merge;
#[cfg(feature = "crypto-gm")]
#[cfg(feature = "crypto-gm")]
pub use pks_bitcask::crypto_guard;
#[cfg(feature = "vector-search")]
pub mod diskann;
pub use pks_storage::field_index;
pub use pks_storage::filter_optimizer;
pub use pks_bitcask::gc_worker;
/// GPU 加速门面（2026-09-05 pks-gpu 改 optional，随 gpu feature 门控；
/// bench bin（bench_gpu_vector/bench_binary）均要求 gpu feature）
#[cfg(feature = "gpu")]
pub mod gpu;
#[cfg(feature = "graph")]
pub mod graph_rag;
#[cfg(feature = "graph")]
pub mod graph_store;
#[cfg(feature = "graph")]
pub mod graph_stream;
#[cfg(feature = "vector-search")]
pub mod hnsw_persist;
#[cfg(feature = "graph")]
pub mod kg_reasoner;
#[cfg(feature = "learned-index")]
pub mod learned_index;
#[cfg(feature = "learned-index")]
pub mod learned_index_pla;
#[cfg(feature = "mat-view")]
pub mod materialized_view;
#[cfg(feature = "mat-view")]
pub mod materialized_view_helpers;
pub use pks_storage::observe;
pub use pks_storage::observer;
pub use pks_storage::pax_backend;
pub use pks_storage::pax_compress;
pub use pks_storage::pax_double_buffer;
pub use pks_storage::pax_incremental;
pub use pks_storage::pax_parallel;
pub mod pipeline;
pub mod pipeline_condition;
pub use pks_storage::pipeline_core;
pub mod pks_backend;
/// 查询计划器（Plan34 S4-2/#3 破环：挪 executor 域——生产消费方仅 executor/select.rs，
/// 挪移后 storage→cache 环随行消除；别名保持 `crate::storage::planner` 零改动）。
pub use crate::executor::planner;
pub mod quotient_filter;
pub use pks_bitcask::region;
#[cfg(feature = "spatial")]
pub mod rtree;
pub use pks_storage::saga;
pub use pks_storage::sandbox;
// Plan34 S4-批C：secondary_index 已随 executor 迁 crates/pks-executor（生产
// 消费方仅 executor 域 state.rs/select_gsi.rs）；原位转发保零改动。
pub use pks_executor::secondary_index;
pub use pks_bitcask::secure_record;
pub mod snapshot;
pub use pks_bitcask::storage_strategy;
pub use pks_storage::table;
pub use pks_storage::text_dedup;
pub use pks_storage::tiered_store;
#[cfg(feature = "fulltext")]
pub mod tokenizer;
pub use pks_storage::ttl;
pub use pks_bitcask::value_compress;
// vector 始终编译（distance 模块供 config DistanceMetric 使用），
// 但内部重子模块在 vector/mod.rs 内按 vector-search feature 门控
pub mod io_util;
pub mod vector;
pub use pks_storage::wal;
pub use pks_storage::zone_map;
pub use pks_storage::zset_view;

// auto_embed 重导出始终可用（config 层依赖 EmbedGlobalConfig/EmbedConfig）
pub use auto_embed::{
    AutoEmbedManager, DummyProvider, EmbedConfig, EmbeddingProvider, PassthroughProvider,
};
pub use bitcask_backend::BitcaskBackend;
pub use bloom::{BloomFilter, FieldBloomFilters};
#[cfg(feature = "crypto-gm")]
pub use crypto_guard::{CryptoGuard, IntegrityRecord, SM2_SIG_SIZE, SM3_HASH_SIZE};
#[cfg(feature = "vector-search")]
pub use diskann::{
    DiskAnnIndex, PqCodec, PqConfig, VamanaConfig, VamanaGraph, VectorIndexType, select_index_type,
};
pub use field_index::{Bitmap, FieldIndex};
pub use filter_optimizer::{
    FilterCondition, FilterGroup, FilterOptimizer, FilterStats, FilterStrategy, TableFilterContext,
    evaluate_condition, filter_rows, select_strategy,
};
pub use gc_worker::{GcWorker, NoopGcWorker};
#[cfg(feature = "graph")]
pub use graph_rag::{
    Community, EntityExtractor, GraphRagEngine, GraphRagResult, detect_communities, graph_rerank,
    semantic_ripple,
};
#[cfg(feature = "vector-search")]
pub use hnsw_persist::{load_vectors, rebuild_hnsw_from_vectors, save_vectors};
pub use observe::{ChangeBus, ChangeEvent, ChangeObserver, ChangeOp};
pub use pax_backend::PaxBackend;
pub use pax_compress::{CompressConfig, CompressStats, compress_column, decompress_column};
pub use pax_double_buffer::{CheckpointPolicy, DirtyBitmap};
pub use pax_incremental::{
    BlockDirtyMap, DoubleBuffer, DoubleBufferState, IncrementalCheckpoint, IncrementalStats,
};
pub use pax_parallel::{adaptive_threshold, parallel_scan_blocks, parallel_scan_filtered_blocks};
pub use pks_backend::{Row, StorageBackend};
pub use planner::{QueryPlan, QueryPlanner};
pub use region::{RegionManager, RegionMeta, RegionState, StripeStats, ZoneMapCondition};
pub use secondary_index::{EqualityIndex, GlobalSecondaryIndex, OrderedFloat, RangeIndex, RecordPtr};
pub use storage_strategy::{
    DeviceCapabilities, FlushStrategy, ResolvedConfig, StorageProfile, StorageType, global_config,
};
pub use tiered_store::{
    BlockHandle, BlockPersistence, Tier, TieredConfig, TieredStats, TieredStore, WarmBlock,
    estimate_blocks_size,
};
pub use zone_map::ZoneMap;
