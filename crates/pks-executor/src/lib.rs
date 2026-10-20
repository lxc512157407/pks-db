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

pub mod storage;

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

pub mod protocol;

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

pub mod executor;
pub mod plugin;


/// DSQP 执行器 v0.4 - 智能适配器模式 (Smart Adapter Pattern)
///
/// 设计思想:
/// 1. 外部极简：上层只需调用 execute(req) 即可完成所有操作
/// 2. 内部智能：自动路由到最优执行路径（向量/文本/图/列存）
/// 3. 模块化：每个功能模块独立文件，保持单文件 ≤300 行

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
/// SQL 二级索引的惰性内存哈希索引（#3 索引 MVP）。
pub mod sql_index;
pub mod sql_index_expr;
/// 父表侧外键参照动作强制（ON DELETE / ON UPDATE，#45 FK 体系的父表半边）。
/// router（pks-datafusion）MERGE 直写分支也走同闸门，故 pub。
pub mod referential;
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
#[cfg(test)]
mod table_lock_fastlane_contract_tests;
#[cfg(test)]
mod table_lock_fastlane_tests;
mod transaction;
#[cfg(test)]
mod occ_fastpath_tests;
mod update;
#[cfg(test)]
mod update_delete_fastlane_tests;
mod utils;
#[cfg(feature = "vector-search")]
pub mod vector_ops;
#[cfg(feature = "vector-search")]
mod vector_search;
/// plan64 切片3b：工作集类型面转 pub（TxnWorkspace/PendingWrite 经
/// engine::executor::write_buffer 导出给 pks-datafusion overlay 消费）。
pub mod write_buffer;

// 从 state.rs 导出 DsqpExecutor
pub use state::DsqpExecutor;

/// G-18：全文索引字段白名单（单一事实来源）。
///
/// 写路径按此清单自动维护 TextPostingIndex（`index_text_if_present`），
/// 重启重建共用同一清单。SQL DDL 层（FULLTEXT 约束注册）据此判定
/// "声明列是否有真索引在背后"——清单内容见 utils.rs 注释。
pub use utils::TEXT_INDEX_FIELDS;

mod globals;
pub use globals::{load_auto_id_from_file, save_auto_id_to_file};
#[cfg(feature = "distributed")]
pub use globals::{DISTRIBUTED_HLC, init_distributed_hlc};
pub(crate) use globals::TXN_TTL_SECS;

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
mod dispatch_read_gate_tests;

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
mod auto_id_persist_tests;
