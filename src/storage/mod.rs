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
#[cfg(test)]
pub mod test_helpers;

pub mod adaptive_cache;
pub mod aeris_filter;
#[cfg(feature = "ai-native")]
pub mod agent_memory;
// auto_embed 始终编译：EmbedGlobalConfig/EmbedConfig 是 PksConfig 字段类型（纯数据结构，~1120行）
#[cfg(feature = "learned-index")]
pub mod alt_index;
#[cfg(feature = "approx-query")]
pub mod approx_query_cache;
#[cfg(feature = "approx-query")]
pub mod approximate_query;
pub mod auto_embed;

/// `ObserverSystem` 实现 pks-approx 的 `TableChangeNotifier` 窄 trait
/// （plan34 S3-d 孤儿规则落位：trait 在 pks-approx、类型在根包，impl 必须在
/// 根包。`&Arc<ObserverSystem>` 不能 blanket impl——Arc 覆盖本地类型，E0117；
/// 调用点统一 `arc.as_ref()` 传 `&ObserverSystem`）。
#[cfg(feature = "approx-query")]
mod approx_notifier_impl {
    use crate::storage::approx_query_cache::TableChangeNotifier;
    use crate::storage::observer::ObserverSystem;
    use pks_common::change_event::ChangeEvent;

    impl TableChangeNotifier for ObserverSystem {
        fn register_change_observer(
            &self,
            table: &str,
            callback: Box<dyn Fn(&ChangeEvent) + Send + Sync>,
        ) -> u64 {
            self.register_observer(table, move |event| callback(event))
        }

        fn unregister_change_observer(&self, observer_id: u64) -> bool {
            self.unregister_observer(observer_id)
        }
    }
}
pub mod binary_codec;
/// Plan34 S3-c 批2B：bitcask 家族+随行件已迁 crates/pks-bitcask，原位转发。
pub use pks_bitcask::bitcask;
pub use pks_bitcask::bitcask_backend;
pub use pks_bitcask::bloom;
#[cfg(feature = "fulltext")]
pub mod bm25;
pub use pks_bitcask::camal_tuner;
pub mod column_chunk_secure;
pub mod columnar_store;
/// 存储后端
pub use pks_bitcask::core;
pub use pks_bitcask::crdt;
pub use pks_bitcask::crdt_merge;
#[cfg(feature = "crypto-gm")]
#[cfg(feature = "crypto-gm")]
pub use pks_bitcask::crypto_guard;
#[cfg(feature = "vector-search")]
pub mod diskann;
pub mod field_index;
pub mod filter_optimizer;
pub use pks_bitcask::gc_worker;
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
pub mod observe;
pub mod observer;
pub mod pax_backend;
pub mod pax_compress;
pub mod pax_double_buffer;
pub mod pax_incremental;
pub mod pax_parallel;
pub mod pipeline;
pub mod pipeline_condition;
pub mod pipeline_core;
pub mod pks_backend;
/// 查询计划器（Plan34 S4-2/#3 破环：挪 executor 域——生产消费方仅 executor/select.rs，
/// 挪移后 storage→cache 环随行消除；别名保持 `crate::storage::planner` 零改动）。
pub use crate::executor::planner;
pub mod quotient_filter;
pub use pks_bitcask::region;
#[cfg(feature = "spatial")]
pub mod rtree;
pub mod saga;
pub mod sandbox;
pub mod secondary_index;
pub use pks_bitcask::secure_record;
pub mod snapshot;
pub use pks_bitcask::storage_strategy;
pub mod table;
pub mod text_dedup;
pub mod tiered_store;
#[cfg(feature = "fulltext")]
pub mod tokenizer;
pub mod ttl;
pub use pks_bitcask::value_compress;
// vector 始终编译（distance 模块供 config DistanceMetric 使用），
// 但内部重子模块在 vector/mod.rs 内按 vector-search feature 门控
pub mod io_util;
pub mod vector;
pub mod wal;
pub mod zone_map;
pub mod zset_view;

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
pub use secondary_index::{EqualityIndex, GlobalSecondaryIndex, RangeIndex};
pub use storage_strategy::{
    DeviceCapabilities, FlushStrategy, ResolvedConfig, StorageProfile, StorageType, global_config,
};
pub use tiered_store::{
    BlockHandle, BlockPersistence, Tier, TieredConfig, TieredStats, TieredStore, WarmBlock,
    estimate_blocks_size,
};
pub use zone_map::ZoneMap;

#[cfg(test)]
mod actuate_boundary_tests;

#[cfg(test)]
mod actuate_public_boundary_tests;

#[cfg(test)]
mod actuate_table_bug_verification_tests;

#[cfg(test)]
mod aeris_filter_hardening_tests;

#[cfg(test)]
mod aeris_filter_tests;

#[cfg(test)]
mod agent_memory_tests;

#[cfg(test)]
mod aggregate_deep_tests;

#[cfg(test)]
mod alt_index_art_tests;

#[cfg(test)]
mod alt_index_boundary_tests;

#[cfg(test)]
mod alt_index_gpl_tests;

#[cfg(test)]
mod alt_index_index_tests;

#[cfg(test)]
mod alt_index_manager_tests;

#[cfg(test)]
mod audit_log_helpers_tests;

#[cfg(test)]
mod auto_embed_presets_tests;

#[cfg(test)]
mod auto_embed_provider_boundary_tests;

#[cfg(test)]
mod basic_crud_tests;

#[cfg(test)]
mod batch_decode_boundary_tests;

#[cfg(test)]
mod batch_insert_tests;

#[cfg(test)]
mod binary_codec_decoding_tests;

#[cfg(test)]
mod binary_codec_encoding_invariant_tests;

#[cfg(test)]
mod binary_codec_encoding_tests;

#[cfg(test)]
mod bloom_filter_deep_tests;

#[cfg(test)]
mod bloom_invariant_tests;

#[cfg(test)]
mod bloom_tests;

#[cfg(test)]
mod bm25_approx_boundary_tests;

#[cfg(test)]
mod bm25_predictor_tests;

#[cfg(test)]
mod bm25_tests;

#[cfg(test)]

#[cfg(test)]

#[cfg(test)]

#[cfg(test)]

#[cfg(test)]

#[cfg(test)]

#[cfg(test)]

#[cfg(test)]

#[cfg(test)]

#[cfg(test)]

#[cfg(test)]

#[cfg(test)]

#[cfg(test)]

#[cfg(test)]

#[cfg(test)]

#[cfg(test)]

#[cfg(test)]

#[cfg(test)]

#[cfg(test)]

#[cfg(test)]

#[cfg(test)]

#[cfg(test)]

#[cfg(test)]

#[cfg(test)]

#[cfg(test)]

#[cfg(test)]

#[cfg(test)]

#[cfg(test)]

#[cfg(test)]

#[cfg(test)]

#[cfg(test)]
mod cios_tests;

#[cfg(test)]
mod column_chunk_secure_tests;

#[cfg(test)]
mod columnar_manager_tests;

#[cfg(test)]
mod columnar_store_block_tests;

#[cfg(test)]
mod columnar_store_manager_tests;

#[cfg(test)]
mod columnar_store_types_invariant_tests;

#[cfg(test)]
mod columnar_store_types_tests;

#[cfg(test)]
mod compressor_bug_verification_tests;

#[cfg(test)]
mod compressor_tests;

#[cfg(test)]
mod concurrency_deep_tests;

#[cfg(test)]
mod crack_ivf_core_tests;

#[cfg(test)]
mod crack_ivf_tests;

// crash 注入测试：仅在 failpoints feature 下编译（cargo test --features failpoints）
#[cfg(all(test, feature = "failpoints"))]
mod crash_injection_tests;

#[cfg(test)]
mod crash_recovery_tests;

#[cfg(test)]
mod crdt_edge_branch_tests;

#[cfg(test)]
mod crdt_lww_orset_tests;

#[cfg(test)]
mod crdt_merge_data_tests;

#[cfg(test)]
mod crdt_orset_merge_tests;

#[cfg(test)]
mod delta_silent_corruption_regression_tests;

#[cfg(test)]
mod delta_tests;

#[cfg(test)]
mod dedup_boundary_tests;

#[cfg(test)]
mod direct_scan_helpers_tests;

#[cfg(test)]
mod diskann_index_tests;

#[cfg(test)]
mod diskann_kmeans_boundary_tests;

#[cfg(test)]
mod diskann_tests;

#[cfg(test)]
mod distance_gpu_tests;

#[cfg(test)]
mod distance_neon_bug_hunting_tests;

#[cfg(test)]
mod distance_pipeline_perf_tests;

#[cfg(test)]
mod drift_adwin_boundary_tests;

#[cfg(test)]
mod drift_adwin_bug_verification_tests;

#[cfg(test)]
mod empty_key_behavior_tests;

#[cfg(test)]
mod ensemble_bloom_learner_tests;

#[cfg(test)]
mod error_coverage_supplement_tests;

#[cfg(test)]
mod error_handling_boundary_tests;

#[cfg(test)]
mod error_tests;

#[cfg(test)]
mod event_tests;

#[cfg(test)]
mod execution_boundary_tests;

#[cfg(test)]
mod execution_ffx_core_boundary_tests;

#[cfg(test)]
mod execution_ffx_tests;

#[cfg(test)]
mod ffi_tests;

#[cfg(test)]
mod field_index_bitmap_tests;

#[cfg(test)]
mod field_index_index_tests;

#[cfg(test)]
mod field_index_tests;

#[cfg(test)]
mod field_tests;

#[cfg(test)]
mod filter_optimizer_scalar_tests;

#[cfg(test)]
mod filter_plan_invariant_tests;

#[cfg(test)]
mod filter_safety_regression_tests;

#[cfg(test)]
mod fingerprint_invariants_tests;

#[cfg(test)]
mod fingerprint_tests;

#[cfg(test)]
mod format_constants_tests;

#[cfg(test)]
mod format_decode_tests;

#[cfg(test)]
mod format_encode_invariant_tests;

#[cfg(test)]
mod frame_reader_invariant_tests;

#[cfg(test)]
mod frame_reader_tests;

#[cfg(test)]
mod gc_worker_tests;

#[cfg(test)]
mod global_secondary_index_invariant_tests;

#[cfg(test)]
mod global_secondary_index_tests;

#[cfg(test)]
mod gptuner_tests;

#[cfg(test)]
mod gpu_detection_tests;

#[cfg(test)]
mod gpu_fence_sync_tests;

#[cfg(test)]
mod gpu_pipeline_tests;

#[cfg(test)]
mod gpu_pipelined_tests;

#[cfg(test)]
mod gpu_tests;



#[cfg(test)]
mod graph_via_bug_verification_tests;

#[cfg(test)]
mod hash_collision_attack_tests;

#[cfg(test)]
mod hash_index_deep_tests;

#[cfg(test)]
mod hash_index_overflow_bug_tests;

#[cfg(test)]
mod hash_index_tests;

#[cfg(test)]
mod hmac_kat_tests;

#[cfg(test)]
mod http_session_tests;

#[cfg(test)]
mod hybrid_search_tests;

#[cfg(test)]
mod id_compression_tests;

#[cfg(test)]
mod intent_bug_hunting_tests;

#[cfg(test)]
mod journal_tests;

#[cfg(test)]
mod kdf_kat_tests;

#[cfg(test)]
mod kv_separation_tests;

#[cfg(test)]
mod large_key_behavior_tests;

#[cfg(test)]
mod learned_router_boundary_tests;

#[cfg(test)]
mod learning_bug_hunting_tests;

#[cfg(test)]
mod lock_util_bug_hunting_tests;

#[cfg(test)]
mod lock_util_tests;

#[cfg(test)]
mod materialized_view_tests;

#[cfg(test)]
mod metrics_invariant_tests;

#[cfg(test)]
mod namespace_tests;

#[cfg(test)]
mod net_guard_ssrf_bug_verification_tests;

#[cfg(test)]
mod net_guard_ssrp_comprehensive_tests;

#[cfg(test)]
mod nonexistent_path_tests;

#[cfg(test)]
mod nul_key_behavior_tests;

#[cfg(test)]
mod observe_tests;

#[cfg(test)]
mod operation_tests;

#[cfg(test)]
mod pax_compress_codec_tests;

#[cfg(test)]
mod pax_double_buffer_tests;

#[cfg(test)]
mod pax_incremental_tests;

#[cfg(test)]
mod pax_parallel_tests;

#[cfg(test)]
mod pax_scan_filter_tests;

#[cfg(test)]
mod pax_table_scan_tests;

#[cfg(test)]
mod pdx_layout_tests;

#[cfg(test)]
mod pdx_pruning_tests;

#[cfg(test)]
mod pk_behavior_analysis_tests;

#[cfg(test)]
mod pks_backend_transaction_tests;

#[cfg(test)]
mod pks_codec_tests;

#[cfg(test)]
mod pla_tests;

#[cfg(test)]
mod plan0_bm25_equiv_tests;

#[cfg(test)]
mod plan0_bm25_tests;

#[cfg(test)]
mod plan0_crud_coverage_phase2_tests;

#[cfg(test)]
mod plan0_ivf_pq_tests;

#[cfg(test)]
mod plan0_zone_map_tests;

#[cfg(test)]
mod plan18_p20_gpu_golden_tests;

#[cfg(test)]
mod plugin_storage_tests;

#[cfg(test)]
mod pq_codec_tests;

#[cfg(test)]
mod primary_key_bug_tests;

#[cfg(test)]
mod quake_adaptive_selector_tests;

#[cfg(test)]
mod quake_adaptive_tests;

#[cfg(test)]
mod quake_selector_tests;

#[cfg(test)]
mod quotient_filter_tests;

#[cfg(test)]
mod r17_approximate_query_bug_verification_tests;

#[cfg(test)]
mod r17_binary_codec_bug_verification_tests;

#[cfg(test)]
mod r18_alt_index_bug_verification_tests;

#[cfg(test)]
mod range_index_tests;

#[cfg(test)]
mod response_batch_tests;

#[cfg(test)]
mod response_error_code_tests;

#[cfg(test)]
mod response_error_tests;

#[cfg(test)]
mod response_warning_tests;

#[cfg(test)]
mod rle_boundary_mutation_tests;

#[cfg(test)]
mod rng_tests;

#[cfg(test)]
mod round1_sm3_tests;

#[cfg(test)]
mod round16_mutation_bloom_tests;

#[cfg(test)]
mod round16_mutation_condition_tests;

#[cfg(test)]
mod round16_mutation_hash_tests;

#[cfg(test)]
mod round16_mutation_zset_tests;

#[cfg(test)]
mod round16_pipeline_condition_bug_tests;

#[cfg(test)]
mod round2_sm3_boundary_tests;

#[cfg(test)]
mod round21_field_index_boundary_tests;

#[cfg(test)]
mod round22_auto_embed_boundary_tests;

#[cfg(test)]
mod round22_storage_get_boundary_tests;

#[cfg(test)]
mod round23_filter_boundary_tests;

#[cfg(test)]
mod round23_graph_and_aggregate_tests;

#[cfg(test)]
mod round25_bloom_boundary_tests;

#[cfg(test)]
mod round25_sm2_boundary_tests;

#[cfg(test)]
mod round26_rbac_privilege_leak_tests;

#[cfg(test)]
mod round26_text_search_boundary_tests;

#[cfg(test)]
mod round27_batch_operations_boundary_tests;

#[cfg(test)]
mod round27_pax_block_dirty_tests;

#[cfg(test)]
mod round27_sm9_boundary_tests;

#[cfg(test)]
mod round27_tokenizer_boundary_tests;

#[cfg(test)]
mod round28_wal_boundary_tests;

#[cfg(test)]
mod round30_transaction_boundary_tests;

#[cfg(test)]
mod round31_materialized_view_boundary_tests;

#[cfg(test)]
mod round31_saga_simple_tests;

#[cfg(test)]
mod round32_schema_boundary_tests;

#[cfg(test)]
mod round33_saga_operations_boundary_tests;

#[cfg(test)]
mod round34_dsqp_operation_boundary_tests;

#[cfg(test)]
mod round36_bloom_filter_boundary_tests;

#[cfg(test)]
mod round37_error_boundary_tests;

#[cfg(test)]
mod round37_hash_index_boundary_tests;

#[cfg(test)]
mod round38_direct_index_boundary_tests;

#[cfg(test)]
mod round39_namespace_boundary_tests;

#[cfg(test)]
mod round40_pax_backend_boundary_tests;

#[cfg(test)]
mod round41_wal_boundary_tests;

#[cfg(test)]
mod round42_columnar_boundary_tests;

#[cfg(test)]
mod round43_filter_optimizer_boundary_tests;

#[cfg(test)]
mod round44_secondary_index_boundary_tests;

#[cfg(test)]
mod round45_query_planner_boundary_tests;

#[cfg(test)]
mod round46_gc_worker_boundary_tests;

#[cfg(test)]
mod round47_tiered_store_boundary_tests;

#[cfg(test)]
mod round50_diskann_boundary_tests;

#[cfg(test)]
mod round52_auto_embed_boundary_tests;

#[cfg(test)]
mod round53_approx_query_boundary_tests;

#[cfg(test)]
mod round54_crdt_boundary_tests;

#[cfg(test)]
mod round55_observe_boundary_tests;

#[cfg(test)]
mod round56_bm25_boundary_tests;

#[cfg(test)]
mod round57_field_index_boundary_tests;

#[cfg(test)]
mod round58_vlog_boundary_tests;

#[cfg(test)]
mod round59_zone_map_boundary_tests;

#[cfg(test)]
mod round60_quotient_filter_boundary_tests;

#[cfg(test)]
mod round61_secondary_index_types_boundary_tests;

#[cfg(test)]
mod round62_storage_strategy_boundary_tests;

#[cfg(test)]
mod round63_net_guard_boundary_tests;

#[cfg(test)]
mod round66_pax_incremental_boundary_tests;

#[cfg(test)]
mod round67_pax_compress_boundary_tests;

#[cfg(test)]
mod round68_pax_double_buffer_boundary_tests;

#[cfg(test)]
mod round69_pax_parallel_boundary_tests;

#[cfg(test)]
mod round70_binary_codec_boundary_tests;

#[cfg(test)]
mod round71_region_manager_boundary_tests;

#[cfg(test)]
mod round72_field_index_manager_boundary_tests;

#[cfg(test)]
mod round73_vlog_manager_boundary_tests;

#[cfg(test)]
mod round74_journal_boundary_tests;

#[cfg(test)]
mod round75_checkpoint_boundary_tests;

#[cfg(test)]
mod round76_wal_reader_boundary_tests;

#[cfg(test)]
mod round77_recovery_boundary_tests;

#[cfg(test)]
mod round78_group_commit_boundary_tests;

#[cfg(test)]
mod round8_p2_security_tests;

#[cfg(test)]
mod round80_change_observer_boundary_tests;

#[cfg(test)]
mod round81_bitmap_boundary_tests;

#[cfg(test)]
mod round82_binary_codec_invariant_tests;

#[cfg(test)]
mod round84_zone_map_invariant_tests;

#[cfg(test)]
mod round85_bloom_filter_no_false_negative_tests;

#[cfg(test)]
mod router_core_tests;

#[cfg(test)]
mod safegcd_tests;

#[cfg(test)]
mod sandbox_tests;

#[cfg(test)]
mod secondary_index_equality_tests;

#[cfg(test)]
mod secondary_index_range_tests;

#[cfg(test)]
mod secondary_index_types_tests;

#[cfg(test)]
mod secure_record_internal_provider_tests;

#[cfg(test)]
mod select_pagination_deep_tests;

#[cfg(test)]
mod simple_handle_tests;

#[cfg(test)]
mod sm2_solinas_tests;

#[cfg(test)]
mod sm3_avx2_multibuffer_tests;

#[cfg(test)]
mod sm3_kat_tests;

#[cfg(test)]
mod sm4_avx2_ct_tests;

#[cfg(test)]
mod sm4_avx2_tests;

#[cfg(test)]
mod sm4_kat_tests;

#[cfg(test)]
mod sm4_padding_boundary_tests;

#[cfg(test)]
mod sm4_sbox_bitsliced_tests;

#[cfg(test)]
mod sm4_xts_kat_tests;

#[cfg(test)]
mod sm9_cp_abe_tests;

#[cfg(test)]
mod sm9_hash_tests;

#[cfg(test)]
mod sm9_jacobian_tests;

#[cfg(test)]
mod special_chars_behavior_tests;

#[cfg(test)]
mod ssrf_bypass_attack_tests;

#[cfg(test)]
mod storage_aeris_filter_invariant_tests;

#[cfg(test)]
mod storage_aeris_filter_tests;

#[cfg(test)]
mod storage_agent_memory_tests;

#[cfg(test)]
mod storage_auto_embed_tests;

#[cfg(test)]
mod storage_bitcask_delete_comprehensive_tests;

#[cfg(test)]
mod storage_bitcask_engine_field_query_tests;

#[cfg(test)]
mod storage_bitcask_format_frame_tests;

#[cfg(test)]
mod storage_bitcask_index_direct_tests;

#[cfg(test)]
mod storage_bitcask_index_hash_index_tests;

#[cfg(test)]
mod storage_bitcask_index_hash_tests;

#[cfg(test)]
mod storage_bitcask_index_stress_tests;

#[cfg(test)]
mod storage_bitcask_journal_basic_tests;

#[cfg(test)]
mod storage_bitcask_journal_stress_tests;

#[cfg(test)]
mod storage_bitcask_posting_tests;

#[cfg(test)]
mod storage_bitcask_sorted_index_tests;

#[cfg(test)]
mod storage_bitcask_vlog_advanced_tests;

#[cfg(test)]
mod storage_bitcask_vlog_tests;

#[cfg(test)]
mod storage_bloom_codec_boundary_tests;

#[cfg(test)]
mod storage_bm25_rrf_tests;

#[cfg(test)]
mod storage_boundary_tests;

#[cfg(test)]
mod storage_camal_tuner_tests;

#[cfg(test)]
mod storage_column_chunk_secure_tests;

#[cfg(test)]
mod storage_core_bug_hunting_tests;

#[cfg(test)]
mod storage_crdt_merge_tests;

#[cfg(test)]
mod storage_crdt_tests;

#[cfg(test)]
mod storage_engine_deep_tests;

#[cfg(test)]
mod storage_equality_index_tests;

#[cfg(test)]
mod storage_field_index_storage_tests;

#[cfg(test)]
mod storage_global_secondary_index_tests;

#[cfg(test)]
mod storage_graph_stream_tests;

#[cfg(test)]
mod storage_hnsw_persist_tests;

#[cfg(test)]
mod storage_observe_tests;

#[cfg(test)]
mod storage_pax_compress_boundary_tests;

#[cfg(test)]
mod storage_pax_compress_tests;

#[cfg(test)]
mod storage_pax_incremental_block_dirty_stats_tests;

#[cfg(test)]
mod storage_pax_incremental_boundary_tests;

#[cfg(test)]
mod storage_pax_incremental_double_buffer_tests;

#[cfg(test)]
mod storage_pax_parallel_tests;

#[cfg(test)]
mod storage_pipeline_condition_tests;

#[cfg(test)]
mod storage_pipeline_tests;

#[cfg(test)]
mod storage_quotient_filter_tests;

#[cfg(test)]
mod storage_saga_tests;

#[cfg(test)]
mod storage_sandbox_tests;

#[cfg(test)]
mod storage_secure_record_codec_tests;

#[cfg(test)]
mod storage_snapshot_tests;

#[cfg(test)]
mod storage_sorted_index_float_boundary_tests;

#[cfg(test)]
mod storage_strategy_tests;

#[cfg(test)]
mod storage_text_dedup_tests;

#[cfg(test)]
mod storage_tokenizer_char_util_tests;

#[cfg(test)]
mod storage_value_compress_tests;

#[cfg(test)]
mod storage_wal_group_commit_tests;

#[cfg(test)]
mod storage_wal_reader_tests;

#[cfg(test)]
mod storage_wal_tests;

#[cfg(test)]
mod storage_zone_map_tests;

#[cfg(test)]
mod svfusion_async_prefetch_tests;

#[cfg(test)]
mod table_handles_tests;

#[cfg(test)]
mod tiered_store_core_tests;

#[cfg(test)]
mod tokenizer_tests;

#[cfg(test)]
mod tools_translate_tests;

#[cfg(test)]
mod transql_inference_tests;

#[cfg(test)]
mod transql_intent_tests;

#[cfg(test)]
mod ttl_tests;

#[cfg(test)]
mod turbo_quant_compressor_boundary_tests;

#[cfg(test)]
mod turbo_quant_compressor_tests;

#[cfg(test)]
mod value_compress_tests;

#[cfg(test)]
mod vlog_manager_tests;

#[cfg(test)]
mod vlog_tests;

#[cfg(test)]
mod vlog_types_tests;

#[cfg(test)]
mod wal_reader_tests;

#[cfg(test)]
mod wal_tests;

#[cfg(test)]
mod watermark_persistence_tests;

#[cfg(test)]
mod zone_map_bug_verification_tests;

#[cfg(test)]
mod zone_map_mutation_tests;

#[cfg(test)]
mod zone_map_tests;

#[cfg(test)]
mod zset_bug_verification_tests;

#[cfg(test)]
mod zset_view_boundary_tests;

#[cfg(test)]
mod zset_view_invariant_tests;

#[cfg(test)]
mod adaptive_cache_boundary_tests;

#[cfg(test)]
mod aeris_filter_boundary_tests;

#[cfg(test)]
mod aeris_filter_large_i64_precision_tests;

#[cfg(test)]
mod aggregation_boundary_tests;

#[cfg(test)]
mod basic_scan_boundary_tests;

#[cfg(test)]
mod batch_evaluate_filter_skip_tests;

#[cfg(test)]
mod binary_codec_boundary_tests;

#[cfg(test)]
mod bloom_aeris_cross_boundary_tests;

#[cfg(test)]
mod bloom_boundary_tests;

#[cfg(test)]
mod bloom_precision_boundary_tests;

#[cfg(test)]
mod columnar_store_boundary_tests;

#[cfg(test)]
mod cost_model_boundary_tests;

#[cfg(test)]
mod crdt_boundary_tests;

#[cfg(test)]
mod crdt_deep_boundary_tests;

#[cfg(test)]
mod dispatch_boundary_tests;

#[cfg(test)]
mod ffi_boundary_tests;

#[cfg(test)]
mod field_query_boundary_tests;

#[cfg(test)]
mod filter_boundary_tests;

#[cfg(test)]
mod filtered_scan_boundary_tests;

#[cfg(test)]
mod fingerprint_boundary_tests;

#[cfg(test)]
mod graph_ops_boundary_tests;


#[cfg(test)]
mod hybrid_search_boundary_tests;

#[cfg(test)]
mod join_compound_boundary_tests;

#[cfg(test)]
mod join_helpers_boundary_tests;

#[cfg(test)]
mod kg_ops_boundary_tests;

#[cfg(test)]
mod learner_boundary_tests;

#[cfg(test)]
mod net_guard_boundary_tests;

#[cfg(test)]
mod net_guard_ipv6_range_ssrf_tests;

#[cfg(test)]
mod net_guard_ipv6_uflow_tests;

#[cfg(test)]
mod pax_core_boundary_tests;

#[cfg(test)]
mod pipeline_condition_invariant_tests;

#[cfg(test)]
mod pla_boundary_tests;

#[cfg(test)]
mod quotient_filter_boundary_tests;

#[cfg(test)]
mod quotient_filter_shift_overflow_tests;

#[cfg(test)]
mod single_table_boundary_tests;

#[cfg(test)]
mod text_dedup_boundary_tests;

#[cfg(test)]
mod ttl_boundary_tests;

#[cfg(test)]
mod value_compress_boundary_tests;

#[cfg(test)]
mod watermark_boundary_tests;

#[cfg(test)]
mod zone_map_round09_boundary_tests;

#[cfg(test)]
mod zset_view_round16_boundary_tests;
#[cfg(test)]
mod vector_engine_vector_persist_tests;

#[cfg(test)]
mod vector_round24_dedup_vector_diskann_tests;

#[cfg(test)]
mod vector_round25_vector_search_boundary_tests;

#[cfg(test)]
mod vector_round5_vector_tests;

#[cfg(test)]
mod vector_vector_sq_tests;


#[cfg(all(test, feature = "graph"))]
mod graph_rag_round49_graph_rag_boundary_tests;

#[cfg(all(test, feature = "learned-index"))]
mod learned_index_pla_round51_boundary_tests;

#[cfg(all(test, feature = "learned-index"))]
mod learned_index_pla_round65_boundary_tests;
