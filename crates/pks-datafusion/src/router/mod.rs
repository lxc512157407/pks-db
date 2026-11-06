//! `PksSqlRouter` — DSQP / DataFusion 双路由（核心设计）+ 执行缓存。
//!
//! 路由规则（docs/plan-datafusion-integration.md §2.3）：
//! 0. **执行缓存命中**（复杂查询重复执行）→ 直接返回缓存结果，跳过 DataFusion。
//! 1. 尝试转译为 DSQP；**成功**（简单 CRUD）→ [`PksDb::execute_async`] DSQP 直译路径。
//! 2. **转译失败**（JOIN/子查询/聚合等）→ DataFusion 执行，**结果写入执行缓存**。
//!
//! 存储与查询解耦：DSQP 与 DataFusion 都只通过 `PksDb` 公开访问器读写，互不侵入。
//! 执行缓存仅作用于复杂（DataFusion）路径；简单查询由引擎自身 `CacheManager` 负责。

use crate::datafusion::cache::DataFusionCache;
use crate::datafusion::context::PksSessionContext;
use crate::datafusion::foreign_provider::{ExternalSourceKind, ForeignTableMeta};
use crate::engine::PksDb;
use crate::protocol::DsqpResponse;
use datafusion::arrow::record_batch::RecordBatch;
use std::sync::Arc;
use thiserror::Error;

// 重新导出辅助函数（来自兄弟模块 router_utils）
pub use super::router_utils::{
    InvalidationScope, collect_table, expr_has_function, expr_has_subquery, extract_pitr_version,
    extract_where_clause, is_complex_statement, leaf_name, proj_has_function,
    statement_table_names, write_invalidation_for_stmt,
};

// KNN 路径 profiling 探针：测试（knn_bridge_probe_tests）需要 drain 取回累计数据。
pub(crate) use route::knn_profile_drain;

/// 工作项1：成本感知路由的大表阈值。
///
/// 当查询**未命中 PK/indexed 等值**且表行数 ≥ 此值时，走 DataFusion（避免大表
/// 无索引全扫的潜在负优化）。命中 PK/indexed 或小表则走 DSQP。
///
/// 取值：保守的工程经验值。同后端下 DSQP 直调 `storage.scan` 通常 ≤ DataFusion
/// （少了逻辑/物理计划优化开销），故阈值取偏大的保守值，让绝大多数查询仍走 DSQP。
/// datafusion 47+arrow 55 的 release 编译在本机过重，未能用 criterion 实测精确
/// 交叉点；生产环境应根据真实查询延迟观测后调整（后续可经 config 暴露）。
const ROW_THRESHOLD: u64 = 100_000;

/// 路由执行结果：标记走了哪条路径，便于上层处理与观测。
#[derive(Debug, Clone)]
pub enum RouteResult {
    /// 走了 DSQP 直译路径（简单查询）。
    Dsqp(DsqpResponse),
    /// 走了 DataFusion 路径（复杂查询：JOIN/子查询/聚合等）。
    DataFusion(Vec<RecordBatch>),
    /// 命中执行缓存（复杂查询重复执行，跳过 DataFusion）。
    DataFusionCacheHit(Vec<RecordBatch>),
    /// G-09：存储过程 `CALL` 返回的**多结果集**（过程体内有多条 SELECT，每条
    /// 各成一个结果集——MySQL 存储过程语义）。
    ///
    /// 只在结果集 **≥2** 时才产出本变体；单结果集仍走上面三种原始形态，
    /// 既有消费方（pgwire / HTTP / 测试断言）零感知零回归。内部元素可以是
    /// 上述任意形态（各结果集独立走自己的执行路径）。
    Multi(Vec<RouteResult>),
}

/// 路由执行错误。
#[derive(Debug, Error)]
pub enum RouterError {
    #[error("DSQP execution failed: {0}")]
    Dsqp(#[from] crate::error::PksError),
    #[error("DataFusion execution failed: {0}")]
    DataFusion(#[from] datafusion::common::DataFusionError),
}

/// 外部表本地化进度信息（供 Dashboard API 序列化）。
#[derive(Debug, Clone, serde::Serialize)]
pub struct ForeignLocalizationInfo {
    pub name: String,
    pub source: String,
    pub localized: bool,
    pub rows_copied: i64,
    pub row_count: i64,
    pub last_query_at: Option<String>,
    pub last_copy_at: Option<String>,
    /// 外部源完整 JSON（供编辑预填）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind_json: Option<String>,
    /// 脱敏连接串（密码替换为 `***`）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub masked_conn_str: Option<String>,
}

/// DSQP / DataFusion 双路由器。
pub struct PksSqlRouter {
    db: Arc<PksDb>,
    ctx: Arc<PksSessionContext>,
    cache: DataFusionCache,
    /// P0-X2：CTAS 物化前按【源列】裁列的列安全执行器。
    ///
    /// 物化的新表**无自身列安全策略**，`SELECT salary AS x` 若不在写入前按源列
    /// 裁定、按输出列丢弃，受保护列会以别名落入新表绕过 ColumnSecurity。
    /// None 时回退进程级 `global_column_security()`（executor 装配点
    /// `state_builders.rs` 写入）；两者皆缺省 = 不裁剪（原行为）。
    column_security: Option<crate::auth::column_security::ColumnSecurity>,
    /// B-8：当前连接/会话的活跃事务 id（跨请求事务由 `TxnSessionRegistry` 持有
    /// context，本字段仅记录"本 router 实例属于哪个事务"）。自动提交模式为 `None`。
    /// SAVEPOINT / ROLLBACK TO / RELEASE 以及 DML 缓冲都据此把写请求挂到对应
    /// 事务工作集上。
    active_txn_id: parking_lot::Mutex<Option<String>>,
    /// plan64 收尾批：SQL 文本级 PREPARE 语句注册表（PG 兼容）。
    /// `PREPARE name AS <stmt>` 存原文（名称小写规范化，PG 同款大小写不敏感）；
    /// `EXECUTE name[(args)]` 取出重走 route（MVP：参数代入挂账——PG 的 $1
    /// 参数替换需要 AST 级 placeholder 绑定，先用零参形态，带参 PREPARE 诚实
    /// 报"not yet supported"）；`DEALLOCATE name` 移除。会话级（随 router
    /// 实例生命周期，pgwire 每连接独立 router——语义恰好正确）。
    prepared_statements: parking_lot::Mutex<std::collections::HashMap<String, String>>,
    /// plan64 收尾批：SQL LISTEN 通道注册表（PG 兼容）。通道名（小写）→
    /// ObserverSystem push subscription_id。NOTIFY 把通道名当 table 键投
    /// ChangeEvent（id=0，data.payload 携带载荷），LISTEN 建的 push 队列
    /// 自然收到；客户端经 `GET /dsqp/events/{subscription_id}` SSE 拉取
    /// （复用 DSQP §2.8 出口）。pgwire A 帧下发随 pgwire 面接线（本批先
    /// 落 SQL 语义 + HTTP/SSE 出口）。
    listen_channels: parking_lot::Mutex<std::collections::HashMap<String, u64>>,
    /// EXECUTE 重入深度护栏（防 PREPARE x AS EXECUTE x 无限循环）。
    execute_depth: std::sync::atomic::AtomicUsize,
    /// PG `lastval()`：本会话最近一次 nextval 返回的值（setval/currval 不改变它，
    /// 序列被 DROP 后仍按 PG 会话语义保留）。随 router 实例生命周期，pgwire
    /// 每连接独立 router——会话隔离恰与 PG 一致。
    session_lastval: parking_lot::Mutex<Option<i64>>,
    /// 挂账①（plan64 附加批）：事务内 NOTIFY 缓冲队列——PG 语义是通知
    /// 随**事务提交**投递（回滚则丢弃）。当前实现写后即投，事务内的
    /// NOTIFY 会在 ROLLBACK 后仍被监听者收到（语义违规）。本队列在事务
    /// 活跃期接管 NOTIFY 入队，COMMIT 成功后 flush 投递、ROLLBACK 清空。
    /// 元素 = 完整构造好的 ChangeEvent（投递时零再解析）。
    pending_notifications:
        parking_lot::Mutex<Vec<pks_common::change_event::ChangeEvent>>,
    /// #7 端到端鉴权联动开关：开启后 `route()` 在每条 DML/查询执行前，按当前
    /// task-local `Principal`（来自 `scope_principal`）对照 `RoleRegistry` 做
    /// RBAC 校验——GRANT 后放行、REVOKE 后拒绝。默认关闭，避免影响既有测试
    /// （它们多以匿名/超管身份直跑）；SQL 兼容测试套件用 `new_enforcing()` 开启
    /// 以验证「GRANT 后查询真放行」的端到端链路。
    rbac_enforced: bool,
    /// G-08 触发器递归深度：触发器体 route 再入时 >0，DML 触发器挂接点直接
    /// 跳过（防触发器互写爆栈）。原 depth 参数恒 0 未生效，此为真正生效版。
    trigger_depth: parking_lot::Mutex<u32>,
    /// G-08 持久化：持久化触发器重注册守卫（router 生命周期只重放一次）。
    /// route 开头 swap(true) 后再重放，重放递归进入 route 时不会再入。
    triggers_reregistered: std::sync::atomic::AtomicBool,
    /// G-15 深语义：会话 id——临时表物理名的命名空间分片（`pg_temp_<sid>_<name>`）。
    /// 未显式绑定时 `new()` 自动分配，作用域即本 router 实例生命周期；pgwire 用
    /// `with_session_id(conn_id)` 绑成连接级。
    session_id: String,
    /// G-15 深语义：会话级临时表映射（逻辑名小写 → 会话私有物理名）。
    /// 空映射时名称解析整段短路（见 `temp_tables::resolve_temp_names`），
    /// 既有路径零开销零行为差。
    temp_tables: parking_lot::Mutex<TempTableMap>,
}

/// 将连接串中的密码替换为 `***`，用于列表展示。
///
/// 输入格式：`postgres://user:password@host:port/db`
/// 输出格式：`postgres://user:***@host:port/db`
///
/// 文件路径（无 `://`）原样返回。
pub fn mask_conn_str(conn_str: &str) -> String {
    // 非 URL 格式（如 SQLite 路径）直接返回
    if !conn_str.contains("://") {
        return conn_str.to_string();
    }
    let scheme_end = conn_str.find("://").unwrap();
    let scheme = &conn_str[..scheme_end + 3];
    let rest = &conn_str[scheme_end + 3..];

    // 查找 @ 分隔符（userinfo 和 host 之间）
    if let Some(at_pos) = rest.rfind('@') {
        let userinfo = &rest[..at_pos];
        let host_part = &rest[at_pos..];

        // 在 userinfo 中找密码分隔符
        if let Some(colon_pos) = userinfo.find(':') {
            let user = &userinfo[..colon_pos];
            return format!("{}{}:***{}", scheme, user, host_part);
        } else {
            // 无密码（只有 user）
            return format!("{}{}{}", scheme, userinfo, host_part);
        }
    }
    // 无 @：ODBC DSN（odbc://dsn-only）等无 userinfo 形态。保守整段掩码——
    // 分号式凭证串（odbc://dsn;uid=sa;pwd=x）同样无 @，原样返回会把明文凭证
    // 泄进日志/panic。与 foreign_provider 的降级遮蔽版语义对齐：Debug 掩码
    // 宁多掩不漏掩，且两实现不得因 feature 组合不同而输出分歧
    // （conn_without_at_sign 曾因此呈现"假 flaky"）。
    format!("{scheme}***")
}

mod apis;
mod df_compat;
mod df_jsonop;
/// PG `AT TIME ZONE` 双向转换改写（plan65 S1 残差，BATCH-115）。
mod df_attimezone;
/// 裸别名折叠（plan65 S14）：表函数别名当标量（x→x.value）+ 子查询别名
/// 复合行展开（row_to_json(q)/json[b]_agg(q) → 命名内部函数）。
mod df_aliasrow;
mod df_vectorop;
mod df_decorrelate;
mod df_enumop;
/// 视图 DML 改写（批 B：information_schema 可更新性判定共用 table_factor_name）。
pub(crate) mod df_view_dml;
/// plan62 F-04 第一步：JSON 操作符 ExprPlanner（迁移面，df_jsonop 保留 fallback）
pub mod pks_expr_planner;
mod judge;
mod pivot;
mod domains;
// plan64：COPY 子协议（pgwire 侧）跨 crate 查询生成列（COPY 进含生成列表拒绝）
pub mod procedural;
mod route;
mod schemas;
mod temp_tables;
/// KNN post-filter 第二阶段的候选行谓词求值（避开 DataFusion 全表扫）。
mod knn_predicate;

pub(crate) use temp_tables::{TempTableMap, next_session_id};

#[cfg(test)]
mod cost_routing_tests;
#[cfg(test)]
mod knn_bridge_probe_tests;
#[cfg(test)]
mod analyze_stats_tests;
#[cfg(test)]
mod wire_compat_tests;
#[cfg(test)]
mod timestamp_literal_tests;
#[cfg(test)]
mod foreign_table_routing_tests;
#[cfg(test)]
mod alter_table_tests;
#[cfg(test)]
mod inherits_tests;
#[cfg(test)]
mod mask_conn_str_tests;
#[cfg(test)]
mod ctas_ndjson_null_tests;
#[cfg(test)]
mod ctas_column_security_tests;
#[cfg(test)]
mod create_view_tests;
#[cfg(test)]
mod slow_query_metrics_tests; // BATCH-109：路由层监控埋点
#[cfg(test)]
mod set_transaction_tests;
#[cfg(test)]
mod grant_revoke_tests;
#[cfg(test)]
mod user_mgmt_ddl_tests;
#[cfg(test)]
mod policy_tests;
#[cfg(test)]
mod update_returning_tests;
mod update_view_tests;
mod fn_tail_tests;
mod inlist_expr_tests;
#[cfg(test)]
mod update_order_by_tests;
#[cfg(test)]
mod savepoint_tests;
#[cfg(test)]
mod schema_tests;
#[cfg(test)]
mod domain_type_tests;
#[cfg(test)]
mod update_from_tests;
#[cfg(test)]
mod merge_tests;
#[cfg(test)]
mod sequence_tests;
#[cfg(test)]
mod alter_drop_column_tests;
#[cfg(test)]
mod index_tests;
#[cfg(test)]
mod range_index_tests;
#[cfg(test)]
mod sql_compat_integration_tests;
#[cfg(test)]
mod information_schema_tests;
#[cfg(test)]
mod default_expr_tests;
#[cfg(test)]
mod temp_table_tests;
#[cfg(test)]
mod pivot_tests;
#[cfg(test)]
mod call_multi_result_tests;
#[cfg(test)]
mod trigger_old_new_tests;
