/// 请求分发模块 - 核心路由逻辑
///
/// 职责：
/// 1. 前置处理：幂等检查、缓存查询、表校验、确认
/// 2. 智能路由分发到各操作处理器
/// 3. 后置处理委托至 dispatch_post.rs
///
/// 安全守卫（沙箱 + 国密）见 `dispatch_guard.rs`
/// 校验子模块见 `dispatch_validate.rs`（dry_run / explain）
/// 后置处理见 `dispatch_post.rs`（缓存更新、审计日志、事件推送）
use super::DsqpExecutor;
use crate::cache;
use crate::error::PksResult;
use crate::protocol::idempotency_cache::IdempotencySentinelGuard;
use crate::protocol::{DsqpOperation, DsqpRequest, DsqpResponse, validate_request};
#[cfg(feature = "approx-query")]
use crate::storage::approx_query_cache;

// 🔴-17.6/18.116 修复：将 DsqpOperation 映射到 WalOpType，
// 使 HookRegistry::run_before_gate 能在 dispatch 路径正确求值。
fn dsqp_to_wal_op(op: &DsqpOperation) -> crate::storage::wal::WalOpType {
    use crate::storage::wal::WalOpType;
    match op {
        DsqpOperation::Insert
        | DsqpOperation::Upsert
        | DsqpOperation::BulkInsert
        | DsqpOperation::BulkUpsert => WalOpType::Insert,
        DsqpOperation::Update => WalOpType::Update,
        DsqpOperation::Delete => WalOpType::Delete,
        DsqpOperation::ColumnarCreate => WalOpType::CreateTable,
        DsqpOperation::DropTable | DsqpOperation::DropView => WalOpType::DropTable,
        DsqpOperation::CreateView => WalOpType::CreateTable,
        _ => WalOpType::Insert,
    }
}

/// 判断是否为写操作（需经过 AuthzHook.before_gate 闸门的操作）。
///
/// 读操作（Select/VectorSearch/...）由 `self.authorize(req)` 统一鉴权，
/// 不经过 HookRegistry before_gate（与 distributed leader_dml 路径一致——
/// 该路径只走写操作）。
///
/// P0 修复（扫描 #4）：补全原先漏掉的破坏性/持久化写操作——
/// Backup/Restore（备份恢复整库写）、VectorCompact/DedupVector（重写向量存储）、
/// SpatialBuildIndex/SpatialPersist（写索引文件）。角色管理操作（CreateRole/
/// GrantPermission 等）是 WalOpType 层专用 op，不经 DSQP dispatch，闸门在
/// distributed 侧由 on_batch_flushed 前置检查承担。
fn is_write_op(op: &DsqpOperation) -> bool {
    matches!(
        op,
        DsqpOperation::Insert
            | DsqpOperation::Upsert
            | DsqpOperation::BulkInsert
            | DsqpOperation::BulkUpsert
            | DsqpOperation::Update
            | DsqpOperation::Delete
            | DsqpOperation::ColumnarCreate
            | DsqpOperation::ColumnarInsert
            | DsqpOperation::DropTable
            | DsqpOperation::DropView
            | DsqpOperation::CreateView
            | DsqpOperation::Backup
            | DsqpOperation::Restore
            | DsqpOperation::VectorCompact
            | DsqpOperation::DedupVector
            | DsqpOperation::SpatialBuildIndex
            | DsqpOperation::SpatialPersist
    )
}

/// 读操作判定（P1-H1）：会**扫描/检索用户数据**的读操作集合。
///
/// 用于 dispatch 咽喉点统一触发读路径钩子（on_query + before_scan）。此前
/// 读钩子散落在 `select_core` 的个别分支里，Arrow 直通 / PK 点查 / compound
/// / Aggregate / Vector / Graph / Columnar 等路径全部绕过——Deny 防火墙
/// fail-open（报告 P1-H1）。收敛为显式名单，与 `is_write_op` 同一风格：
/// 状态/指标类查询（Metrics/CamalStatus/VectorStats/AutoEmbedStatus）不读
/// 用户数据，不进读闸门（避免审计噪声与限流误扣）。
fn is_read_op(op: &DsqpOperation) -> bool {
    matches!(
        op,
        DsqpOperation::Select
            | DsqpOperation::Aggregate
            | DsqpOperation::QueryView
            | DsqpOperation::ColumnarScan
            | DsqpOperation::ColumnarAggregate
            | DsqpOperation::ColumnarFilter
            | DsqpOperation::PaxQuery
            | DsqpOperation::VectorSearch
            | DsqpOperation::VectorRangeSearch
            | DsqpOperation::BatchVectorSearch
            | DsqpOperation::DiskAnnSearch
            | DsqpOperation::TextSearch
            | DsqpOperation::HybridSearch
            | DsqpOperation::GraphRagSearch
            | DsqpOperation::GraphRagBatchSearch
            | DsqpOperation::GraphRagCommunities
            | DsqpOperation::GraphQueryEdge
            | DsqpOperation::GraphQueryDegree
            | DsqpOperation::GraphTopNodes
            | DsqpOperation::GraphMatch
            | DsqpOperation::GraphKhop
            | DsqpOperation::GraphShortestPath
            | DsqpOperation::GraphPageRank
            | DsqpOperation::AltIndexLookup
            | DsqpOperation::KgQuery
            | DsqpOperation::KgPathQuery
            | DsqpOperation::KgTransitiveClosure
            | DsqpOperation::KgForwardReason
            | DsqpOperation::KgStats
            | DsqpOperation::DedupFind
            | DsqpOperation::SpatialSearch
            | DsqpOperation::SpatialKnn
            | DsqpOperation::Recall
    )
}

// ===== 模块拆分（2026-09-26，自原 1474 行单文件按层拆出）=====
// 入口分发（execute/execute_dispatch/access 记录/metrics/PITR）
mod dispatch_entry;
// 幂等缓存与实体校验
mod dispatch_gate;
// 意图闸门（intent gate）族
mod dispatch_intent;
// 操作路由
mod dispatch_route;

pub(crate) use dispatch_entry::*;
pub(crate) use dispatch_gate::*;
pub(crate) use dispatch_intent::*;
pub(crate) use dispatch_route::*;

#[path = "dispatch_cov_tests.rs"]
#[cfg(test)]
mod dispatch_cov_tests;
#[cfg(test)]
mod dispatch_route_tests;
#[cfg(test)]
mod dispatch_txn_route_tests;
