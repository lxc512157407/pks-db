/// MCP Tool 实现：DSQP v1.5 智能路由层
///
/// 职责：
/// 1. 将 AI 传入的 9 个高层操作（operation）路由到 60 个内部 DsqpOperation
/// 2. 翻译 DSQP 数学运算符（> >= < <= = !=）为内部 $ 运算符（$gt $gte ...）
/// 3. 解析 select 点号跨表语法为内部 fields HashMap
/// 4. 向后兼容旧的底层操作名称（select, vector_search 等 51 个）
///
/// 模块拆分结构：
/// - 本文件：call_dsqp（统一入口）+ build_request_v2（v2 请求构建）
/// - tools_transact：事务（saga/pipeline）字段填充 + legacy 请求构建
/// - tools_admin：管理/运维工具方法（create_table/list_tables/get_stats/admin）
/// - tools_route：9 个 DSQP 操作 → 内部 DsqpOperation 的智能路由
/// - tools_translate：过滤器翻译、select 解析、聚合函数解析、legacy 操作解析等辅助函数
use crate::protocol::{
    AggregateField, AggregateFunction, AggregateSpec, DsqpOperation, DsqpRequest, OrderBy,
    Pagination, SortDirection,
};
use serde_json::{Value, json};
use std::collections::HashMap;

use super::tools_route::route_operation;
use super::tools_translate::{parse_agg_func, parse_select, translate_filters};

// ===== 模块拆分（2026-09-26，自原 876 行单文件按层拆出）=====
// call_dsqp 主入口
mod tools_entry;
// 请求构建（build_request_v2/公共可选字段）
mod tools_request;
// 查询修饰（分页/排序/聚合）
mod tools_query;
// v1.5 扩展字段
mod tools_v15;
