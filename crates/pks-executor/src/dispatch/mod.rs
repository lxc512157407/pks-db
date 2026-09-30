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
///
/// codeview 2026-09-29 补全（P1 闸门枚举缺口）：图/记忆/向量索引族的写入
/// 此前游离于写闸门外（同族 SpatialBuildIndex 已在名单，内聚性自证残缺）——
/// GraphAddEdge/KgAddTriple/GraphRagInsert（图写入）、Remember/Forget
/// （记忆写入/删除——Forget 是删除操作且此前不走意图闸门）、AutoEmbed/
/// VectorMerge（向量写入）、Observe（观测数据摄取）、DedupCheck（读入文本
/// + 写 dedup 索引，写面入闸）、AltIndexBuild（建索引）、CamalTune（调优
/// 状态写入）。守卫测试 `dispatch_gate_classification` 强制每个变体显式
/// 分类，新增操作漏登记 = 编译期测试红。
pub(crate) fn is_write_op(op: &DsqpOperation) -> bool {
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
            | DsqpOperation::GraphAddEdge
            | DsqpOperation::GraphRagInsert
            | DsqpOperation::KgAddTriple
            | DsqpOperation::Remember
            | DsqpOperation::Forget
            | DsqpOperation::AutoEmbed
            | DsqpOperation::AutoEmbedConfig
            | DsqpOperation::VectorMerge
            | DsqpOperation::Observe
            | DsqpOperation::DedupCheck
            | DsqpOperation::AltIndexBuild
            | DsqpOperation::CamalTune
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
///
/// codeview 2026-09-29 补全：Subscribe（watch 订阅持续推送表变更流 =
/// 持续读，此前游离于读闸门外）。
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
            | DsqpOperation::Subscribe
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

#[cfg(test)]
mod gate_classification_tests {
    //! P1-H1 守卫：每个 DsqpOperation 变体必须显式归入 写闸门 / 读闸门 /
    //! 豁免名单 之一。新增枚举变体漏分类 = 本测试红——堵住"新增读路径
    //! 静默游离于钩子体系外"的复发模式（P1-H1 教训）。
    use super::{is_read_op, is_write_op};
    use crate::protocol::DsqpOperation;

    /// 豁免名单：不进任何闸门的操作，每个都有明确理由。
    /// - 事务控制（Begin/Commit/Rollback/Saga）：无数据访问，资源门在 txn 层
    /// - 状态/指标（Metrics/CamalStatus/VectorStats/AutoEmbedStatus/AltIndexStats）：
    ///   不读用户数据，进读闸门只产生审计噪声与限流误扣
    /// - 管理/治理（Admin/Actuate/Call/Pipeline）：Admin 有 execute_admin 内
    ///   超管校验；Actuate/Call 是外部动作执行面（TECH_DEBT #72 登记的独立
    ///   鉴权债务，插件化时一并解决）；Pipeline 是操作编排器，子操作各自过闸
    const GATE_EXEMPT: &[DsqpOperation] = &[
        DsqpOperation::Begin,
        DsqpOperation::Commit,
        DsqpOperation::Rollback,
        DsqpOperation::Savepoint,
        DsqpOperation::RollbackToSavepoint,
        DsqpOperation::ReleaseSavepoint,
        DsqpOperation::Saga,
        DsqpOperation::Metrics,
        DsqpOperation::CamalStatus,
        DsqpOperation::VectorStats,
        DsqpOperation::AutoEmbedStatus,
        DsqpOperation::AltIndexStats,
        DsqpOperation::Admin,
        DsqpOperation::Actuate,
        DsqpOperation::Call,
        DsqpOperation::Pipeline,
    ];

    #[test]
    fn dispatch_gate_classification_is_exhaustive() {
        let mut unclassified: Vec<String> = Vec::new();
        for op in DsqpOperation::ALL {
            if is_write_op(op) || is_read_op(op) || GATE_EXEMPT.contains(&op) {
                continue;
            }
            unclassified.push(format!("{op:?}"));
        }
        assert!(
            unclassified.is_empty(),
            "以下操作未归入 写闸门/读闸门/豁免名单 之一（游离于钩子体系外）: {unclassified:?}"
        );
    }

    /// 写/读两名单不得重叠——操作只会走先命中的闸门，重叠 = 语义歧义。
    #[test]
    fn write_and_read_lists_are_disjoint() {
        for op in DsqpOperation::ALL {
            assert!(
                !(is_write_op(op) && is_read_op(op)),
                "{op:?} 同时出现在写与读名单"
            );
        }
    }

    /// codeview 2026-09-29 补全的回归锚：此前游离于闸门外的操作。
    #[test]
    fn previously_uncovered_ops_are_gated() {
        for op in [
            DsqpOperation::GraphAddEdge,
            DsqpOperation::GraphRagInsert,
            DsqpOperation::KgAddTriple,
            DsqpOperation::Remember,
            DsqpOperation::Forget,
            DsqpOperation::AutoEmbed,
            DsqpOperation::AutoEmbedConfig,
            DsqpOperation::VectorMerge,
            DsqpOperation::Observe,
            DsqpOperation::DedupCheck,
            DsqpOperation::AltIndexBuild,
            DsqpOperation::CamalTune,
        ] {
            assert!(is_write_op(&op), "{op:?} 应入写闸门");
        }
        assert!(is_read_op(&DsqpOperation::Subscribe));
        assert!(is_read_op(&DsqpOperation::Recall));
    }
}

#[path = "dispatch_cov_tests.rs"]
#[cfg(test)]
mod dispatch_cov_tests;
#[cfg(test)]
mod dispatch_route_tests;
#[cfg(test)]
mod dispatch_txn_route_tests;
