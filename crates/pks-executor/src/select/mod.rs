use super::DsqpExecutor;
/// 查询模块 - 负责处理 Select 操作
///
/// 职责：
/// 1. 解析查询条件（过滤、排序、分页）
/// 2. 执行数据扫描（全表扫描或索引点查）
/// 3. 投影（只返回需要的字段）
///
/// 设计模式：
/// - 职责链模式：按顺序执行多个处理步骤
/// - 短路优化：遇到主键点查直接返回
use super::field_security::FieldSecurity;
// F6: get_filter_plan / prepare_filter 迁移到实例级 self.cache_manager（见 resolve_filters）
use crate::error::PksResult;
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::select_gsi::gsi_field_key;
use crate::storage::pks_backend::Row;
use crate::storage::pks_backend::types::CompactValue;
use crate::storage::pks_backend::utils::filter::filter_rows;
use crate::storage::planner::QueryPlanner;
use serde_json::Value;
use std::collections::HashMap;

// A39: 实例级查询计划缓存已迁移至 DsqpExecutor.plan_cache（B81 实例化）
// A59: 实例级全局二级索引已迁移至 DsqpExecutor.gsi（B81 实例化）
// GSI 辅助函数（gsi_record_ptr / build_gsi_records）已统一至 select_gsi.rs

// ===== 模块拆分（2026-09-26，自原 1590 行单文件按层拆出）=====
// SELECT 主流程（execute_select/plan/filters/gsi/fetch）
mod select_core;
// 快路径（Arrow 直通/后处理/去重）
mod select_fast;
// PK 点查与 workspace 合并族
mod select_pk;
// 响应组装与过滤扫描
mod select_free;
mod select_resp;

pub(crate) use select_core::*;
pub(crate) use select_fast::*;
pub(crate) use select_pk::*;
pub(crate) use select_free::*;
pub(crate) use select_resp::*;

#[cfg(test)]
mod filter_optimizer_wiring_tests;
#[cfg(test)]
mod select_deep_tests;
#[cfg(test)]
mod select_index_projection_tests;
#[cfg(test)]
mod select_more_tests;
#[cfg(test)]
mod select_route_tests;
#[cfg(test)]
mod select_pk_projection_tests;
