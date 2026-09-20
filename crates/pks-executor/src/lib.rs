//! pks-executor — PKS-DB 查询执行器域（Plan34 S4-批C）
//!
//! 原 src/executor 整域迁入（127 文件 + secondary_index 随迁件）。
//! root 侧 src/executor/mod.rs 薄转发保全库 `crate::executor::X` 零改动。

// ============================================================================
// Plan34 S4-批C 跨 crate 别名区（零改动迁移关键）
//
// 域内 127 文件的 `crate::storage::X` / `crate::error::X` / `crate::protocol::X`
// 等 root 时代路径原样解析——原 root 域模块在此以 pub mod re-export 呈现。
// storage 别名面 = root src/storage/mod.rs 的压缩同构（executor 引用的 41 子域）。
// ============================================================================

/// 根包版本常量等价物（root src/lib.rs PKS_DB_VERSION 的 crate 内呈现）。
pub const PKS_DB_VERSION: &str = env!("CARGO_PKG_VERSION");

pub mod storage {
    // —— pks-storage 直转（常编）——
    pub use pks_storage::adaptive_cache;
    pub use pks_storage::observe::ChangeOp;
    pub use pks_storage::observe::ChangeBus;
    pub use pks_common::value::Row;
    pub use pks_storage::aeris_filter;
    pub use pks_storage::column_chunk_secure;
    pub use pks_storage::columnar_store;
    pub use pks_storage::compact;
    pub use pks_storage::field_index;
    pub use pks_storage::filter_optimizer;
    pub use pks_storage::observe;
    pub use pks_storage::observer;
    pub use pks_storage::pax_backend;
    pub use pks_storage::pax_compress;
    pub use pks_storage::pax_double_buffer;
    pub use pks_storage::pax_incremental;
    pub use crate::planner;
    pub use pks_storage::pax_parallel;
    pub use pks_storage::persistence;
    pub use pks_storage::pipeline_core;
    pub use pks_storage::saga;
    pub use pks_storage::sandbox;
    pub use pks_storage::table;
    pub use pks_storage::text_dedup;
    pub use pks_storage::tiered_store;
    pub use pks_storage::ttl;
    pub use pks_storage::wal;
    pub use pks_storage::zone_map;
    pub use pks_storage::zset_view;
    // —— pks-bitcask 直转 ——
    pub use pks_bitcask::bitcask;
    pub use pks_bitcask::bitcask_backend;
    pub use pks_bitcask::bloom;
    pub use pks_bitcask::camal_tuner;
    pub use pks_bitcask::core;
    pub use pks_bitcask::crdt;
    pub use pks_bitcask::crdt_merge;
    pub use pks_bitcask::gc_worker;
    pub use pks_bitcask::region;
    pub use pks_bitcask::secure_record;
    pub use pks_bitcask::storage_strategy;
    pub use pks_bitcask::value_compress;
    // —— pks_common 转发（root storage 同构 shim）——
    pub use pks_common::binary_codec;
    pub use pks_common::io_util;
    pub use pks_common::types::DistanceMetric;
    pub mod pipeline {
        pub use pks_common::pipeline_types::*;
    }
    pub mod pipeline_condition {
        pub use pks_common::pipeline_types::*;
    }
    // —— pks_backend（StorageBackend/Row/CompactValue/utils/decimal）——
    pub mod pks_backend {
        pub mod types {
            pub use pks_common::value::{CompactValue, Row, SmallStr};
        }
        pub use pks_common::storage_backend::*;
        pub use pks_common::value::{CompactValue, Row, SmallStr};
        pub mod utils {
            pub use pks_common::backend_utils::utils::*;
        }
        pub use pks_common::backend_utils::{serialize, timestamp};
        pub use pks_common::backend_utils::transaction;
        pub use pks_common::backend_utils::TimestampOracle;
        pub use pks_common::backend_utils::{Transaction, TransactionStatus};
        pub mod decimal {
            pub use pks_common::decimal::*;
        }
    }
    // —— feature crate 面（cfg 门与 root 对齐）——
    #[cfg(feature = "ai-native")]
    pub mod agent_memory {
        pub use pks_ai::agent_memory::*;
    }
    #[cfg(feature = "learned-index")]
    pub mod alt_index {
        pub use pks_storage::alt_index::*;
    }
    #[cfg(feature = "approx-query")]
    pub mod approx_query_cache {
        pub use pks_approx::approx_query_cache::*;
    }
    #[cfg(feature = "approx-query")]
    pub mod approximate_query {
        pub use pks_approx::approximate_query::*;
    }
    // auto_embed 类型面常编（config 层 EmbedGlobalConfig 依赖；getter 无 ai-native 专属逻辑）
    pub mod auto_embed {
        pub use pks_graph::storage::auto_embed::*;
    }
    #[cfg(feature = "fulltext")]
    pub mod bm25 {
        pub use pks_fulltext::bm25::*;
    }
    #[cfg(feature = "crypto-gm")]
    pub mod crypto_guard {
        pub use pks_bitcask::crypto_guard::*;
    }
    #[cfg(feature = "vector-search")]
    pub mod diskann {
        pub use pks_vector::diskann::*;
    }
    #[cfg(feature = "vector-search")]
    pub mod hnsw_persist {
        pub use pks_vector::hnsw_persist::*;
    }
    #[cfg(feature = "graph")]
    pub mod graph_rag {
        pub use pks_graph::storage::graph_rag::*;
    }
    #[cfg(feature = "graph")]
    pub mod graph_store {
        pub use pks_graph::storage::graph_store::*;
    }
    #[cfg(feature = "graph")]
    pub mod graph_stream {
        pub use pks_graph::storage::graph_stream::*;
    }
    #[cfg(feature = "graph")]
    pub mod kg_reasoner {
        pub use pks_graph::storage::kg_reasoner::*;
    }
    #[cfg(feature = "learned-index")]
    pub mod learned_index {
        pub use pks_learned_index::learned_index::*;
    }
    #[cfg(feature = "learned-index")]
    pub mod learned_index_pla {
        pub use pks_learned_index::learned_index_pla;
    }
    #[cfg(feature = "mat-view")]
    pub mod materialized_view {
        pub use pks_matview::materialized_view::*;
    }
    #[cfg(feature = "mat-view")]
    pub mod materialized_view_helpers {
        // 路径兼容锚点（当前库内无消费者，迁移期保留）
        #[allow(unused_imports)]
        pub use pks_matview::materialized_view_helpers::*;
    }
    #[cfg(feature = "spatial")]
    pub mod rtree {
        pub use pks_spatial::rtree::*;
    }
    #[cfg(feature = "fulltext")]
    pub mod tokenizer {
        pub use pks_fulltext::tokenizer::*;
    }
    #[cfg(feature = "vector-search")]
    pub mod vector {
        pub use pks_vector::vector::*;
    }
    #[cfg(feature = "vector-search")]
    pub mod quotient_filter {
        pub use pks_vector::quotient_filter::*;
    }
    // —— 本 crate 随迁域（root 实码随 executor 迁入）——
    pub mod secondary_index {
        pub use crate::secondary_index::*;
    }
    // —— gpu（root 门面 → pks_gpu；2026-09-05 pks-gpu 改 optional，gpu feature 关闭时不导出）
    #[cfg(feature = "gpu")]
    pub mod gpu {
        pub use pks_gpu::gpu::*;
    }
}

pub mod config {
    // root crate::config 压缩面：executor 域仅消费 AuditConfig（S4-批A 已下沉）
    pub use pks_common::audit_config::AuditConfig;
}

pub mod error {
    pub use pks_common::error::*;
}

pub mod entity {
    pub use pks_common::entity::*;
}

pub mod lock_util {
    pub use pks_common::lock_util::*;
}

pub mod protocol {
    pub use pks_protocol::*;
    pub use pks_common::protocol_types::*;
    pub use pks_common::change_event::{ChangeEvent, ChangeEventType};
    pub mod event {
        pub use pks_common::change_event::*;
    }
    pub mod audit_log {
        pub use crate::audit::audit_log::*;
    }
}

pub mod auth {
    pub use pks_auth::*;
}

/// plan40 P0 RLS 读侧迁出：列级安全 on_result 钩子（原 select 主路径
/// `column_security.filter_response` 直调的插件化，纯搬运）。
pub mod column_security_hook;

pub mod hooks {
    pub use pks_hooks::*;
}

pub mod monitoring {
    pub use pks_obs::monitoring::*;
}

pub mod net_guard {
    pub use pks_obs::net_guard::*;
}

pub mod crypto {
    pub use pks_crypto::crypto::*;
}

#[cfg(feature = "distributed")]
pub mod distributed {
    pub use pks_distributed::*;
}

pub mod executor {
    // 自指别名：域内 `crate::executor::X` root 时代路径零改动。
    // glob（pub use crate::*）自引用会与模块名冲突被丢弃，显式列符号。
    pub use crate::{DsqpExecutor, JoinSpec, load_auto_id_from_file, save_auto_id_to_file};
    #[cfg(feature = "distributed")]
    pub use crate::DISTRIBUTED_HLC;
    pub use crate::actuate::ActionType;
    pub use crate::{aggregate, audit, cache, columnar_ops, compound, dedup_graph_altindex_camal, execution, planner};
    pub use crate::join;
    pub use crate::{entity_persist, field_security, paper_ops, pipeline, secondary_index, uid};
    #[cfg(feature = "vector-search")]
    pub use crate::vector_ops;
    #[cfg(feature = "vector-search")]
    pub use crate::learning;
    #[cfg(feature = "graph")]
    pub use crate::{graph_ops, graph_query, graph_rag, kg_ops, kg_reasoning};
    #[cfg(feature = "fulltext")]
    pub use crate::hybrid_search;
    #[cfg(feature = "spatial")]
    pub use crate::spatial_ops;
    #[cfg(feature = "ai-native")]
    pub use crate::agent_memory;
}
pub mod plugin {
    // root crate::plugin → pks_plugin_core（契约）+ pks_graph（embedding_impl）
    pub use pks_plugin_core::*;
    pub use pks_plugin_core::index::*;
    pub use pks_plugin_core::registry;
    pub use pks_plugin_core::types;
    pub use pks_plugin_core::embedding;
    // embedding_impl 无门常编（pks-graph 侧无 cfg；auto_embed 的 ai-native 面依赖，
    // root 时代 src/plugin/embedding_impl 同样无门）
    pub use pks_graph::plugin::embedding_impl;
    #[cfg(feature = "spatial")]
    pub use pks_spatial::rtree_plugin::RTreeIndexPlugin;
}


#[cfg(feature = "distributed")]
use std::sync::Arc;
/// DSQP 执行器 v0.4 - 智能适配器模式 (Smart Adapter Pattern)
///
/// 设计思想:
/// 1. 外部极简：上层只需调用 execute(req) 即可完成所有操作
/// 2. 内部智能：自动路由到最优执行路径（向量/文本/图/列存）
/// 3. 模块化：每个功能模块独立文件，保持单文件 ≤300 行
use std::sync::atomic::Ordering;

// 引入子模块（拆分的功能模块）
// actuate: 模块已收紧为私有，仅导出 ActionType 供边界测试使用。
pub mod actuate;

/// 审计日志域（#12 破环自 protocol 挪入；见 audit/mod.rs 域注释）。
pub mod audit;
/// 意图闸门（DSQP v1.6 §10.3.16，plan37）：三层判定横切组件。
pub mod intent_gate;
pub use actuate::ActionType;
pub mod actuate_helpers;
mod admin;
#[cfg(feature = "ai-native")]
pub mod agent_memory;
#[cfg(feature = "ai-native")]
mod agent_memory_helpers;
pub mod aggregate;
#[cfg(feature = "ai-native")]
mod auto_embed;
mod backup_helpers;
mod backup_ops;
mod backup_v3_sections;
mod call;
// 铁律 16/17：columnar_join 集成测试需要外部访问，故 columnar_ops 提升为 pub
pub mod columnar_ops;
pub mod compound;
pub mod dedup_graph_altindex_camal;
mod delete;
#[cfg(feature = "vector-search")]
mod diskann_ops;
mod dispatch;
// 🟡-18.16：dispatch_optimized.rs 已删除（未完成性能优化版本，有编译错误 + 调试残留）。
// mod dispatch_optimized;
mod dispatch_guard;
mod dispatch_post;
mod arrow_util;
mod dispatch_validate;
/// Entity 定义持久化（plan34 #8 破环自 engine 挪入：engine 与 executor 均消费，
/// 挪入 executor 后依赖方向 engine→executor 合法，反向环消除）
pub mod entity_persist;
pub mod field_security;
/// 查询缓存域（Plan34 S4-2 折叠入：cache→storage 零生产依赖，planner 归位后
/// L2→L3 反向消除；lib.rs 处 `pub use executor::cache` 保持全库旧路径零改动）
/// 全局二级索引（Plan34 S4-批C 随迁：原 src/storage/secondary_index，
/// 生产消费方仅本域 state.rs/select_gsi.rs；root storage 原位转发保零改动）。
pub mod secondary_index;
pub mod cache;
/// FFX 执行引擎（Plan34 S4-2 折叠入 executor）
pub mod execution;
/// 查询计划器（Plan34 S4-2/#3 破环自 storage 挪入：生产消费方仅本域 select.rs）
pub mod planner;
#[cfg(feature = "graph")]
pub mod graph_ops;
#[cfg(feature = "graph")]
pub mod graph_query;
#[cfg(feature = "graph")]
pub mod graph_rag;
/// 混合检索统一入口 — 集成测试通过 pks_db::executor::hybrid_search 访问
#[cfg(feature = "fulltext")]
pub mod hybrid_search;
mod insert;
pub mod join;
pub mod trace_id;
pub mod uid;
/// JOIN 规约（execute_vectorized_join/execute_smart_join 的入参聚合，需对外可见以供调用方构造）
pub use join::JoinSpec;
#[cfg(feature = "graph")]
pub mod kg_ops;
#[cfg(feature = "graph")]
pub mod kg_reasoning;
/// 统一学习器接口 — BugHunt-19 深度边界测试需要访问
#[cfg(feature = "vector-search")]
// Plan34 S4-批A：learner 已迁 engine 侧（消费面全在 engine 域，mod learner 挂载在 engine/mod.rs）；
// 此处原位转发保持 crate::executor::learner::X 引用零改动。
// （转发已移除：crate 不可依赖 root engine。root 侧 pks_db::executor::learner
// 由 root src/executor 转发层再转 engine::learner。）
/// 表级学习状态管理 — 集成测试通过 pks_db::executor::learning 访问
#[cfg(feature = "vector-search")]
pub mod learning;
pub mod paper_ops;
pub mod pipeline;
mod select;
mod select_gsi;
mod select_postprocess;
#[cfg(feature = "spatial")]
pub mod spatial_ops;
mod state;
mod table_lock;
mod transaction;
mod update;
mod utils;
#[cfg(feature = "vector-search")]
pub mod vector_ops;
#[cfg(feature = "vector-search")]
mod vector_search;
mod write_buffer;

// 从 state.rs 导出 DsqpExecutor
pub use state::DsqpExecutor;

// S-3 instance-ize: SANDBOX/CRYPTO_GUARD/LAST_INTEGRITY_HASH 已迁移为
// DsqpExecutor 实例字段（sandbox/crypto_guard/last_integrity_hash）。
// 测试通过 executor.sandbox / executor.last_integrity_hash() 直接访问。

// 全局静态变量设计决策（H1/ENT1/CA1 重构已完成，Plan 4 Phase 2）
//
// 【保留为进程全局】
//   AUTO_ID, TXN_ID_COUNTER — 原子计数器，多实例共享无竞争，适合保持 static。
//
// 【已移入 DsqpExecutor 实例字段（Plan 4 Phase 2 完成）】
//   TXN_START_TIMES, VECTOR_STORES, TEXT_INDEXES, DEDUP_INDEXES, GRAPH_INDEXES,
//   ALT_INDEXES, CAMAL_TUNERS, IDEMPOTENCY_CACHE, INDEX_REBUILD_LOCK, KG_GRAPHS,
//   GRAPH_RAG_ENGINES, COLUMNAR_TABLES, EMBED_MANAGER, EMBED_CONFIG — 以上
//   全部迁移至 DsqpExecutor 实例字段，支持多租户/并发测试隔离。
// 🟡-2: AUTO_ID 也已移入 DsqpExecutor.auto_id_table (per-table DashMap)，
//       recover_auto_id/current_auto_id 全局函数废弃，改用 executor 方法。
// TXN_ID_COUNTER 已迁移为 DsqpExecutor 实例字段（state.rs），
// 非分布式模式下 next_txn_id() 使用实例级计数器；分布式模式由 HLC 接管。

/// 从持久化文件恢复 per-table AUTO_ID，避免启动时全表扫描。
///
/// 格式：JSON HashMap `{"table1": max_id1, "table2": max_id2}`
/// 兼容旧格式（单值 u64 字符串）：迁移为 `{"_default": value}`。
/// 返回 true 表示成功加载，false 表示文件不存在或格式无法解析。
pub fn load_auto_id_from_file(executor: &DsqpExecutor, persist_dir: &std::path::Path) -> bool {
    let path = persist_dir.join("auto_id.dat");
    if !path.exists() {
        return false;
    }
    let content = match std::fs::read_to_string(&path) {
        Ok(c) => c,
        Err(_) => return false,
    };

    // 尝试新格式：JSON HashMap
    if let Ok(map) = serde_json::from_str::<std::collections::HashMap<String, u64>>(&content) {
        for (table, max_id) in map {
            if max_id > 0 {
                executor.recover_auto_id_for_table(&table, max_id);
            }
        }
        return true;
    }

    // 兼容旧格式：单值 u64 字符串
    if let Ok(val) = content.trim().parse::<u64>() {
        if val > 0 {
            // 迁移：所有未显式恢复的表回退到此值
            executor.recover_auto_id_for_table("_default", val);
        }
        return true;
    }

    false
}

/// 将 per-table AUTO_ID 计数器持久化到文件。
///
/// 格式：JSON HashMap `{"table1": current_max1, ...}`
/// 在 create_table / drop_table 等变更操作后调用，确保重启后不丢失。
pub fn save_auto_id_to_file(
    executor: &DsqpExecutor,
    persist_dir: &std::path::Path,
) -> std::io::Result<()> {
    let path = persist_dir.join("auto_id.dat");
    let mut map: std::collections::HashMap<String, u64> = std::collections::HashMap::new();
    for entry in executor.auto_id_table.iter() {
        let current = entry.value().load(Ordering::SeqCst);
        if current > 0 {
            map.insert(entry.key().clone(), current);
        }
    }
    let json = serde_json::to_string_pretty(&map).map_err(|e| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("failed to serialize auto_id: {}", e),
        )
    })?;
    crate::storage::io_util::pks_atomic_write(&path, json.as_bytes())
}

/// 全局 HLC 时钟句柄（分布式模式下初始化，未初始化时回退到本地计数器）
#[cfg(feature = "distributed")]
pub static DISTRIBUTED_HLC: once_cell::sync::OnceCell<Arc<crate::distributed::HlcClock>> =
    once_cell::sync::OnceCell::new();

/// 初始化分布式 HLC 时钟（分布式集群启动时调用一次）
#[cfg(feature = "distributed")]
pub fn init_distributed_hlc(hlc: Arc<crate::distributed::HlcClock>) {
    let _ = DISTRIBUTED_HLC.set(hlc);
}

/// L8: 事务 TTL（秒）。僵尸事务阈值，超过则拒绝 commit/rollback。
pub(crate) const TXN_TTL_SECS: u64 = 30;

#[cfg(test)]
mod executor_boundary_tests;

// plan41 §11.35：transaction.rs 突变杀手（响应字段 + 事务生命周期 + TTL/OCC 边界）
#[cfg(test)]
mod transaction_tests;

// SIFT1M 真实语料端到端：DSQP VectorSearch 全链路（建表→插入→搜索→召回）。
// 语料目录不存在时跳过（不进常规 CI）。
#[cfg(all(test, feature = "vector-search"))]
mod dsqp_vector_e2e_tests;

// ⚠️ S5 拆分遗留：测试体用 crate::engine::PksDb（executor 不依赖 engine，
// 单测 crate 时不可达）。这批是 PksDb 级并发语义测试，正确归属 pks-engine
// crate（搬迁留 engine 域收尾，台账 docs/reports/libtests_20260830.md）。
#[cfg(all(test, feature = "_engine-tests-migrated"))]
mod concurrency_pk_toctou_tests;

// ⚠️ S5 拆分遗留：测试体用 crate::engine::PksDb（executor 不依赖 engine，
// 单测 crate 时不可达）。这批是 PksDb 级并发语义测试，正确归属 pks-engine
// crate（搬迁留 engine 域收尾，台账 docs/reports/libtests_20260830.md）。
#[cfg(all(test, feature = "_engine-tests-migrated"))]
mod concurrency_cache_poisoning_tests;

// ⚠️ S5 拆分遗留：测试体用 crate::engine::PksDb（executor 不依赖 engine，
// 单测 crate 时不可达）。这批是 PksDb 级并发语义测试，正确归属 pks-engine
// crate（搬迁留 engine 域收尾，台账 docs/reports/libtests_20260830.md）。
#[cfg(all(test, feature = "_engine-tests-migrated"))]
mod concurrency_dirty_read_tests;

// ⚠️ S5 拆分遗留（BATCH-7 7-🟡-7，2026-09-20 定性）：测试体用 crate::engine::PksDb
// （executor 不依赖 engine，单测 crate 时不可达）——928 行从未进编译集。
// 正确归属 pks-engine（搬迁留 engine 域收尾）；同款断链孤儿另有多文件（BATCH-9 9-🟡-5 清单）。
#[cfg(all(test, feature = "_engine-tests-migrated"))]
mod executor_core_coverage_supplement_tests;

// ============================================================================
// BATCH-9 9-🟠-5 孤儿测试批量在册（2026-09-21 甄别处置，逐文件 API 依赖面实证）：
// 磁盘 20 个 *tests*.rs 无 mod 注册。分类：
//   A. PksDb 级（S5 断链同款）→ _engine-tests-migrated 门控（executor_bug_hunt_boundary / multi_instance）
//   B. crate 内 API（DsqpExecutor/BitcaskBackend 级）→ 直接注册（15 个）
//   C. failpoints 注入面 → failpoints 门控（state_batch_fp / transaction_state_fp）
//   D. select_gsi_cov_tests：同事 WIP 编辑中，本轮不处置（清册见 BATCH-9）
// 默认 `cargo test --lib` 即覆盖 B 类；A 类待 engine 搬迁；C 类随 failpoints 档（夜巡 failpoints 组）。
// ============================================================================

// —— A 类：S5 断链，_engine-tests-migrated 门控 ——
#[cfg(all(test, feature = "_engine-tests-migrated"))]
mod executor_bug_hunt_boundary_tests;

#[cfg(all(test, feature = "_engine-tests-migrated"))]
mod multi_instance_tests;

// —— C 类：failpoints 注入面 ——
#[cfg(all(test, feature = "failpoints"))]
mod state_batch_fp_tests;

#[cfg(all(test, feature = "failpoints"))]
mod transaction_state_fp_tests;

// —— B 类：crate 内 API，直接注册 ——
// （select_arrow_passthrough_tests / p0_passthrough_bench_tests 摘回：依赖的
//   arrow_ipc/arrow_array 不在 executor 依赖面 + crate::arrow_util::arrow_passthrough_type
//   已不存在——测试锚定的 arrow 透传接口面已被重构，重写前不注册，见 BATCH-9 9-🟠-5）
#[cfg(test)]
mod actuate_cov_tests;

// watch/subscribe 推拉面在 distributed 门控内（agent_memory_helpers impl 块同款 cfg）
#[cfg(all(test, feature = "distributed"))]
mod agent_memory_helpers_cov_tests;

#[cfg(test)]
mod dispatch_cov_tests;

#[cfg(test)]
mod dispatch_m_cov_tests;

#[cfg(test)]
mod dispatch_validate_cov_tests;

#[cfg(test)]
mod insert_b8_ttl_cov_tests;

#[cfg(test)]
mod occ_repro_probe_tests;

#[cfg(test)]
mod select_hooks_cov_tests;

#[cfg(test)]
mod select_insert_cov_tests;

#[cfg(test)]
mod state_cov_tests;

#[cfg(test)]
mod state_select_cov_tests;

#[cfg(test)]
mod trace_id_cov_tests;

#[cfg(test)]
mod transaction_txn_writes_tests;

#[cfg(test)]
mod executor_concurrent_tests;

#[cfg(test)]
mod executor_exception_tests;

#[cfg(test)]
mod executor_field_security_tests;

#[cfg(test)]
mod executor_integration_tests;

#[cfg(all(test, feature = "graph"))]
mod executor_kg_reasoning_tests;

// learning 域（vector-search 门）测试随 feature 门
#[cfg(all(test, feature = "vector-search"))]
mod executor_learning_tests;

#[cfg(test)]
mod executor_module_tests;

// FIX 2026-09-06: 09-05 pks-gpu 改 optional 后本测试未跟 feature 门 → 默认特性下 lib test E0432（crate::storage::gpu configured out）
// 连坐夜巡 module_tests；对齐 executor_learning_tests 的门控先例
#[cfg(all(test, feature = "gpu"))]
mod gpu_executor_tests;

#[cfg(test)]
mod round79_saga_executor_boundary_tests;

#[cfg(test)]
mod saga_executor_tests;

// ── 断链测试接回（CR-2026-09-06-OrphanResurrection）──

// （PksDb 级断链测试挂根 crate——executor 内 crate::PksDb 不可解析，
//  见 src/lib.rs 的 OrphanResurrection 区）

#[cfg(test)]
mod auto_id_persist_tests {
    //! lib.rs 的 load_auto_id_from_file / save_auto_id_to_file 持久化往返
    //! （Plan41 R9：全仓此前零覆盖——新 JSON 格式 / 旧单值迁移 / 坏格式拒）。
    use super::{load_auto_id_from_file, save_auto_id_to_file};
    use crate::DsqpExecutor;
    use crate::storage::pks_backend::StorageBackend;
    use std::sync::Arc;

    fn make_executor() -> DsqpExecutor {
        use crate::storage::bitcask_backend::BitcaskBackend;
        let storage: Arc<dyn StorageBackend> = Arc::new(BitcaskBackend::open_memory().expect("open_memory"));
        DsqpExecutor::new(storage)
    }

    /// save → load 往返：per-table 计数器经 JSON map 持久化后恢复，
    /// 重启后 next_auto_id 不回卷。
    #[test]
    fn auto_id_save_load_roundtrip_no_rollback() {
        let exec = make_executor();
        // 模拟两张表各自递增过
        exec.recover_auto_id_for_table("t1", 100);
        exec.recover_auto_id_for_table("t2", 5);
        let next_before = exec.next_auto_id("t1");

        let dir = tempfile::tempdir().expect("tempdir");
        save_auto_id_to_file(&exec, dir.path()).expect("save");

        // "重启"：新 executor 从文件恢复。
        // save 落盘的是 next_before 消耗后的当前值（101），recover 推到 max+1（102），
        // 恢复后下一次 next ≥ 102——不回卷到已分配过的 id。
        let exec2 = make_executor();
        assert!(load_auto_id_from_file(&exec2, dir.path()), "文件存在且合法 → true");
        assert!(
            exec2.next_auto_id("t1") > next_before,
            "恢复后 t1 计数器不回卷（next > 已分配过的 {next_before}）"
        );
        // t2 也独立恢复（max=5 → next ≥ 6）
        assert!(exec2.next_auto_id("t2") >= 6, "t2 恢复后 next ≥ 6");
    }

    /// 旧格式（单值 u64 字符串）迁移：迁移为 _default 表的回退值。
    #[test]
    fn auto_id_legacy_single_value_migrates_to_default() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("auto_id.dat"), "42").expect("write");

        let exec = make_executor();
        assert!(load_auto_id_from_file(&exec, dir.path()), "旧格式合法 → true");
        // _default 表恢复为 42 → next ≥ 43
        assert!(
            exec.next_auto_id("_default") >= 43,
            "旧格式迁移到 _default，next ≥ 43"
        );
    }

    /// 文件不存在 → false（首次启动，非错误）。
    #[test]
    fn auto_id_missing_file_false() {
        let dir = tempfile::tempdir().expect("tempdir");
        let exec = make_executor();
        assert!(!load_auto_id_from_file(&exec, dir.path()));
    }

    /// 坏格式（既非 JSON map 也非 u64）→ false。
    #[test]
    fn auto_id_corrupt_file_false() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("auto_id.dat"), "garbage-not-json-or-number")
            .expect("write");
        let exec = make_executor();
        assert!(
            !load_auto_id_from_file(&exec, dir.path()),
            "坏格式必须 false（不 panic）"
        );
    }

    /// save 空计数器（未递增过任何表）→ 空 map 文件，load true。
    #[test]
    fn auto_id_empty_counters_roundtrip() {
        let exec = make_executor(); // 未 recover 过任何表
        let dir = tempfile::tempdir().expect("tempdir");
        save_auto_id_to_file(&exec, dir.path()).expect("save empty");
        let exec2 = make_executor();
        assert!(load_auto_id_from_file(&exec2, dir.path()), "空 map 也是合法 JSON");
    }
}
