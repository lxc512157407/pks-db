//! PG wire handlers：认证 + 简单/扩展查询。
//!
//! 所有查询复用 `PksSessionContext`（先 plan 拿 schema 再执行拿行）——零新执行
//! 路径，这是本模块"不重复造轮子"的核心约束。

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use futures::stream;
use pgwire::api::auth::cleartext::CleartextPasswordAuthStartupHandler;
use pgwire::api::auth::{AuthSource, LoginInfo, Password, ServerParameterProvider, StartupHandler};
use pgwire::api::portal::{Format, Portal};
use pgwire::api::query::{ExtendedQueryHandler, SimpleQueryHandler};
use pgwire::api::results::{DataRowEncoder, FieldFormat, FieldInfo, QueryResponse, Response, Tag};
use pgwire::api::stmt::QueryParser;
use pgwire::api::PgWireServerHandlers;
use pgwire::error::{ErrorInfo, PgWireError, PgWireResult};
use postgres_types::Type as PgType;

use crate::auth::principal_context;
use crate::auth::Principal;
use crate::datafusion::{PksSessionContext, PksSqlRouter};
use crate::engine::PksDb;
use crate::pgwire::encode::{record_batches_to_data_rows, schema_to_field_infos};
/// SQLSTATE：语法/解析错误（PG 附录 A errcodes）
// ===== 模块拆分（2026-09-26，自原 1353 行单文件按层拆出）=====
// 错误构造/SQL 分类/execute_write/plan_and_execute/query_response
mod core_exec;
// PksPgWireHandlers + PgWireServerHandlers + SimpleQueryHandler + route_and_execute
// （catalog 网关/is_session_command/is_catalog_query/事务命令执行同在此文件；
// 原 catalog_gateway.rs 为 B49 拆分残留的死副本，G-17 v2 时已删除）
mod handlers_impl;
// QueryParser/ExtendedQueryHandler trait 实现 + PksPrepared
mod prepared;
// 占位符计数/替换/二进制解码
mod placeholder;
// 参数化骨架 + AST 回填（v7：Bind 参数结构化下推，替代文本代入）
mod skeleton;
// SHOW 命令网关（plan62 F-03③）：SHOW TABLES/SCHEMAS/<var> 快照直出
mod show_gateway;
// COPY 子协议（plan64 切片1）：COPY ... FROM STDIN 流式导入 + 连接级会话槽
mod copy_impl;

pub use handlers_impl::*;
pub use placeholder::*;
pub(crate) use copy_impl::*;
pub(crate) use core_exec::*;
pub(crate) use prepared::*;
pub(crate) use show_gateway::handle_show_command;

#[cfg(test)]
mod pure_fn_tests;
#[cfg(test)]
mod classify_sql_tests;
#[cfg(test)]
mod pgwire_frame_proptests;
#[cfg(test)]
mod txn_semantics_tests;
