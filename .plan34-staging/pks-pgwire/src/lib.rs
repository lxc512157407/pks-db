//! PostgreSQL wire 协议前端（pg-wire feature，只读 v1）。
//!
//! # 定位：生态接入，不是新执行引擎
//!
//! PG wire 是数据库生态接入的通用语：psql、psycopg2/3、JDBC、DBeaver、Metabase、
//! Superset、dbt 等工具默认只会说 PG 协议。本模块把 PKS-DB 现有的 SQL 双路由
//! （`PksSqlRouter`：简单→DSQP / 复杂→DataFusion）暴露成标准 PG v3 协议端点，
//! 零新执行路径——所有查询复用 `PksSessionContext::sql()`，与 rmcp 之于 MCP 的
//! 关系完全同构（协议引擎采用成熟 crate，只写 PKS 特有的编排层）。
//!
//! # v1 范围（明示的边界）
//!
//! - ✅ simple query（psql `psql -c`、BI 工具大量使用）
//! - ✅ extended query（tokio-postgres/psycopg3/JDBC 默认路径：Parse/Bind/Execute）
//! - ✅ cleartext 密码认证（密码 = `PKS_SERVER_API_KEY`，与 HTTP 入口同一凭证面；
//!    生产 TLS 部署由部署层做，pgwire 的 SCRAM/TLS 能力留 v2）
//! - ❌ 写语句一律拒绝（0A000）：v1 是纯只读协议面（仅 `Statement::Query` 放行），
//!    参数化查询（Bind 参数）v1 不支持
//! - ❌ COPY 子协议 / 游标挂起恢复 / 流复制：NoopHandler（pgwire 默认 FATAL）
//!
//! # 安全模型
//!
//! 认证成功后每连接以 super_admin 身份执行（`scope_with_auth`）——与 HTTP 入口
//! `PKS_SERVER_API_KEY` 持有者等价（单一 API Key = 全权凭证，现状契约）。细粒度
//! per-user RBAC 映射（PG user → PKS Principal）留 v2（需 user 管理面）。
//!
//! # 模块结构
//!
//! - [`encode`]：Arrow `RecordBatch` → PG `DataRow`（类型映射 + 文本编码）
//! - [`handlers`]：`PgWireServerHandlers` 聚合实现 + 认证/查询 handlers
//! - [`serve`]：TCP 监听 + 启动入口 + 配置

#![cfg(feature = "pg-wire")]

// Plan34 别名区：域内文件 root 时代 crate:: 路径零改动
pub use pks_engine as engine;
pub use pks_auth as auth;
pub use pks_sql_compat as sql_compat;
// datafusion → root datafusion 域尚未 crate 化（S5-批C）。
// handlers 引 PksSessionContext——此处前向声明桥：批C 后改指 pks-datafusion。
// 过渡期该类型由本 crate 依赖注入不可行（会成环），改经 pks-engine 侧无法提供。
// 方案：pgwire 对 datafusion 域的依赖在 root 侧编译面由 facade 完成——
// 本 crate 的 datafusion 引用走 root feature 统一面（root 编译时 crate 内
// handlers 的 crate::datafusion 路径由下方桥模块接管，真身在 root src/datafusion，
// 批C 前 pgwire crate 仅作为 root 内嵌域编译目标存在）。
pub mod datafusion_bridge {}

pub mod encode;
pub mod handlers;
pub mod serve;

pub use handlers::PksPgWireHandlers;
pub use serve::{serve, PgWireConfig};
