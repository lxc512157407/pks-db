//! PostgreSQL wire 协议前端（pg-wire feature，v1.2：读 + 写 + 目录网关）。
//!
//! # 定位：生态接入，不是新执行引擎
//!
//! PG wire 是数据库生态接入的通用语：psql、psycopg2/3、JDBC、DBeaver、Metabase、
//! Superset、dbt 等工具默认只会说 PG 协议。本模块把 PKS-DB 现有的 SQL 双路由
//! （`PksSqlRouter`：简单→DSQP / 复杂→DataFusion）暴露成标准 PG v3 协议端点，
//! 零新执行路径——所有查询复用 `PksSessionContext::sql()`，与 rmcp 之于 MCP 的
//! 关系完全同构（协议引擎采用成熟 crate，只写 PKS 特有的编排层）。
//!
//! # 版本范围（v1.2 实况）
//!
//! - ✅ simple query（psql `psql -c`、BI 工具大量使用）
//! - ✅ extended query（tokio-postgres/psycopg3/JDBC 默认路径：Parse/Bind/Execute）
//! - ✅ cleartext 密码认证（密码 = `PKS_SERVER_API_KEY`，与 HTTP 入口同一凭证面；
//!   生产 TLS 部署由部署层做，pgwire 的 SCRAM/TLS 能力留 v2）
//! - ✅ v1.1 放行写语句：Query + DML（INSERT/UPDATE/DELETE/MERGE）+ DDL
//!   （CREATE TABLE / DROP / CREATE INDEX / ALTER TABLE）——plan60 §10.4 速修把
//!   MERGE 接进 classify_sql 的 Dml 臂（执行走 plugin.execute 的 MERGE 编排）
//! - ✅ v1.2 目录网关：pg_catalog / information_schema / version / SET
//! - ✅ G-17 v2 事务语义：BEGIN/COMMIT/ROLLBACK/SAVEPOINT/ROLLBACK TO/RELEASE
//!   经 per-connection `PksSqlRouter` 真执行——写缓冲挂 executor `txn_workspace`，
//!   ROLLBACK 真撤写、COMMIT 落盘、保存点可嵌套回滚；协议 TxnStatus 字节由
//!   框架按 Response 变体维护。事务内 SELECT 读己写已通（plan64 切片3，2026-10-18：
//!   单表 SELECT 在活跃事务内强制走 DSQP 工作集读——含 `SELECT *`；多表/JOIN
//!   SELECT 仍走 DF 原路无工作集可见性）；事务内 DDL 即时生效（ROLLBACK 不撤
//!   DDL）；连接断开未提交的工作集缓冲随 executor 生命周期清理
//! - ✅ COPY 子协议（plan64 切片1+2）：`COPY ... FROM STDIN` 文本/CSV 流式导入
//!   + `COPY ... TO STDOUT` 流式导出（游标挂起恢复 / 流复制仍为 NoopHandler）
//!
//! # 安全模型
//!
//! 认证成功后每连接以 super_admin 身份执行（`scope_with_auth`）——与 HTTP 入口
//! `PKS_SERVER_API_KEY` 持有者等价（单一 API Key = 全权凭证，现状契约）。细粒度
//! per-user RBAC 映射（BATCH-133）：`PgWireConfig.users` 凭证表 + 客户端证书
//! （client_ca 链校验/Required 闸门/指纹身份映射），认证身份经 principal_context
//! 注入执行面（RBAC fail-closed 闸门/RLS 租户过滤读到真实身份）。
//! SCRAM-SHA-256 / TLS 同留 v2（生产 TLS 由部署层终结）。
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
// datafusion → pks-datafusion（S5-批C 已立 crate，回挂时收编此别名）
pub use pks_datafusion as datafusion;
// pgwire 自指（域内 crate::pgwire::encode/serve/handlers 路径）
pub mod pgwire {
    pub use crate::encode;
    pub use crate::handlers;
    pub use crate::pg_catalog;
    pub use crate::serve;
}

pub mod encode;
pub mod handlers;
pub mod pg_catalog;
pub mod serve;

pub use handlers::PksPgWireHandlers;
pub use serve::{serve, PgWireAuthMode, PgWireConfig, PgWireTlsMaterial};
