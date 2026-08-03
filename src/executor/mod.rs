/// DSQP 执行器 v0.4 - 智能适配器模式 (Smart Adapter Pattern)
///
/// 设计思想:
/// 1. 外部极简：上层只需调用 execute(req) 即可完成所有操作
/// 2. 内部智能：自动路由到最优执行路径（向量/文本/图/列存）
/// 3. 模块化：每个功能模块独立文件，保持单文件 ≤300 行
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(feature = "distributed")]
use std::sync::Arc;

// 引入子模块（拆分的功能模块）
// actuate: 模块已收紧为私有，仅导出 ActionType 供边界测试使用。
mod actuate;
pub use actuate::ActionType;
mod actuate_helpers;
mod admin;
mod agent_memory;
mod agent_memory_helpers;
mod aggregate;
mod auto_embed;
mod backup_helpers;
mod backup_ops;
mod backup_v3_sections;
mod call;
// 铁律 16/17：columnar_join 集成测试需要外部访问，故 columnar_ops 提升为 pub
pub mod columnar_ops;
mod compound;
mod dedup_graph_altindex_camal;
mod delete;
mod diskann_ops;
mod dispatch;
// mod dispatch_optimized; // 🔴 暂时禁用：未完成的性能优化版本，有编译错误
mod dispatch_guard;
mod dispatch_post;
mod dispatch_validate;
pub mod field_security;
mod graph_ops;
mod graph_query;
mod graph_rag;
/// 混合检索统一入口 — 集成测试通过 pks_db::executor::hybrid_search 访问
pub mod hybrid_search;
mod insert;
pub mod intent;
mod join;
pub mod uid;
/// JOIN 规约（execute_vectorized_join/execute_smart_join 的入参聚合，需对外可见以供调用方构造）
pub use join::JoinSpec;
mod kg_ops;
mod kg_reasoning;
/// 统一学习器接口 — BugHunt-19 深度边界测试需要访问
pub mod learner;
/// 表级学习状态管理 — 集成测试通过 pks_db::executor::learning 访问
pub mod learning;
mod paper_ops;
mod pipeline;
mod select;
mod select_gsi;
mod select_postprocess;
mod spatial_ops;
mod state;
mod table_lock;
mod transaction;
mod update;
mod utils;
mod vector_ops;
mod vector_search;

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
// STATIC_OK: 原子计数器，线程安全递增
static AUTO_ID: AtomicU64 = AtomicU64::new(1);

/// 恢复 AUTO_ID：reopen 持久化库后，将计数器推过已存在最大 id，避免 id 冲突覆盖。
/// 传 0 或小于当前值的值无效果（fetch_max 只增不减）。
pub fn recover_auto_id(max_existing: u64) {
    AUTO_ID.fetch_max(max_existing.saturating_add(1), Ordering::SeqCst);
}

/// 获取当前 AUTO_ID 值（用于持久化）
pub fn current_auto_id() -> u64 {
    AUTO_ID.load(Ordering::SeqCst)
}

/// 从持久化文件恢复 AUTO_ID，避免启动时全表扫描
///
/// 如果文件存在且值有效，直接恢复；否则返回 None，调用方需走全表扫描逻辑。
pub fn load_auto_id_from_file(persist_dir: &std::path::Path) -> Option<u64> {
    let path = persist_dir.join("auto_id.dat");
    if !path.exists() {
        return None;
    }
    match std::fs::read_to_string(&path) {
        Ok(content) => {
            let val = content.trim().parse::<u64>().ok()?;
            if val > 0 {
                recover_auto_id(val);
                Some(val)
            } else {
                None
            }
        }
        Err(_) => None,
    }
}

/// 将当前 AUTO_ID 值持久化到文件
///
/// 在 create_table / drop_table / insert 等变更操作后调用，确保重启后不丢失。
pub fn save_auto_id_to_file(persist_dir: &std::path::Path) -> std::io::Result<()> {
    let path = persist_dir.join("auto_id.dat");
    let current = current_auto_id();
    std::fs::write(&path, current.to_string())
}
// STATIC_OK: 原子事务ID计数器，线程安全递增
// 分布式模式（feature=distributed）下由 HLC 全局时钟接管，见 next_txn_id()
static TXN_ID_COUNTER: AtomicU64 = AtomicU64::new(1);

/// 全局 HLC 时钟句柄（分布式模式下初始化，未初始化时回退到本地计数器）
#[cfg(feature = "distributed")]
static DISTRIBUTED_HLC: once_cell::sync::OnceCell<Arc<crate::distributed::HlcClock>> =
    once_cell::sync::OnceCell::new();

/// 初始化分布式 HLC 时钟（分布式集群启动时调用一次）
#[cfg(feature = "distributed")]
pub fn init_distributed_hlc(hlc: Arc<crate::distributed::HlcClock>) {
    let _ = DISTRIBUTED_HLC.set(hlc);
}

/// 生成下一个全局 txn_id
///
/// - 分布式模式且 HLC 已初始化：使用 HLC 时钟（plans/分布式.md §三-3.4）
/// - 其他情况：使用本地 AtomicU64 计数器（现有行为，零开销）
#[inline]
pub(crate) fn next_txn_id() -> u64 {
    #[cfg(feature = "distributed")]
    if let Some(hlc) = DISTRIBUTED_HLC.get() {
        return hlc.now().encode();
    }
    TXN_ID_COUNTER.fetch_add(1, Ordering::SeqCst)
}

/// L8: 事务 TTL（秒）。僵尸事务阈值，超过则拒绝 commit/rollback。
pub(crate) const TXN_TTL_SECS: u64 = 30;

#[cfg(test)]
mod executor_boundary_tests;

#[cfg(test)]
mod concurrency_pk_toctou_tests;

#[cfg(test)]
mod concurrency_cache_poisoning_tests;

#[cfg(test)]
mod concurrency_dirty_read_tests;

#[cfg(test)]
mod executor_concurrent_tests;

#[cfg(test)]
mod executor_exception_tests;

#[cfg(test)]
mod executor_field_security_tests;

#[cfg(test)]
mod executor_integration_tests;

#[cfg(test)]
mod executor_kg_reasoning_tests;

#[cfg(test)]
mod executor_learning_tests;

#[cfg(test)]
mod executor_module_tests;

#[cfg(test)]
mod gpu_executor_tests;

#[cfg(test)]
mod round79_saga_executor_boundary_tests;

#[cfg(test)]
mod saga_executor_tests;
