/// DSQP 执行器 v0.4 - 智能适配器模式 (Smart Adapter Pattern)
///
/// 设计思想:
/// 1. 外部极简：上层只需调用 execute(req) 即可完成所有操作
/// 2. 内部智能：自动路由到最优执行路径（向量/文本/图/列存）
/// 3. 模块化：每个功能模块独立文件，保持单文件 ≤300 行
use std::sync::atomic::{AtomicU64, Ordering};

// 引入子模块（拆分的功能模块）
// actuate: 暂需 pub 以供 tests/ 边界测试访问 ActionType（WIP 重构过渡期）
pub mod actuate;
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
mod dispatch_guard;
mod dispatch_post;
mod dispatch_validate;
pub mod field_security;
mod graph_ops;
mod graph_rag;
/// 混合检索统一入口 — 集成测试通过 pks_db::executor::hybrid_search 访问
pub mod hybrid_search;
pub mod intent;
mod insert;
mod join;
/// JOIN 规约（execute_vectorized_join/execute_smart_join 的入参聚合，需对外可见以供调用方构造）
pub use join::JoinSpec;
mod kg_ops;
mod kg_reasoning;
/// 表级学习状态管理 — 集成测试通过 pks_db::executor::learning 访问
pub mod learning;
mod paper_ops;
mod pipeline;
mod select;
mod select_gsi;
mod select_postprocess;
mod state;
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
// STATIC_OK: 原子事务ID计数器，线程安全递增
static TXN_ID_COUNTER: AtomicU64 = AtomicU64::new(1);

/// L8: 事务 TTL（秒）。僵尸事务阈值，超过则拒绝 commit/rollback。
pub(crate) const TXN_TTL_SECS: u64 = 30;
