//! 增量物化视图（基于 Observer 事件系统）
//!
//! 实现成熟度: [Partial]
//!
//! 架构说明：
//! - DBSP Z-set 代数层（zero/add/neg/integrate/differentiate）见 `zset_view.rs` [Full]
//! - 本模块基于 Observer 事件回调实现投影视图/过滤视图/聚合视图的增量维护
//! - W5 后：DsqpExecutor 持有实例级 `ZSetView`（表级基数统计），
//!   本模块负责 view 级别的数据投影/聚合（projection/filter/aggregate）
//!
//! 基于 Observe/Subscribe 事件系统实现增量视图维护：
//! 1. 定义视图（查询规则 + 聚合/投影）
//! 2. 注册 observer 监听源表变更
//! 3. 变更事件触发增量更新视图（而非全量重算）
//!
//! 支持：
//! - 投影视图（字段筛选）
//! - 聚合视图（COUNT/SUM/AVG 增量维护）
//! - 过滤视图（条件匹配）

use crate::materialized_view_helpers::incremental_update;
use pks_approx::approx_query_cache::TableChangeNotifier;
use pks_common::value::CompactValue;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

/// 物化视图定义
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ViewDefinition {
    /// 视图名称
    pub name: String,
    /// 源表
    pub source_table: String,
    /// 视图类型
    pub view_type: ViewType,
    /// BATCH4-🔴-10 修复：源表主键字段名。
    /// 默认 "id"（PKS-DB 约定）；自定义主键表需显式指定。
    /// 投影/过滤视图用此字段定位行；聚合视图用此字段做 record_values key。
    #[serde(default = "default_pk_field")]
    pub primary_key: String,
}

fn default_pk_field() -> String {
    "id".to_string()
}

/// 视图类型
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ViewType {
    /// 投影视图：只保留指定字段
    Projection { fields: Vec<String> },
    /// 过滤视图：只保留满足条件的行
    Filter { condition: HashMap<String, Value> },
    /// 聚合视图：增量维护 COUNT/SUM/AVG
    Aggregate { field: String, function: AggFn },
}

/// 聚合函数
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum AggFn {
    Count,
    Sum,
    Avg,
}

/// 物化视图状态
struct MaterializedViewState {
    definition: ViewDefinition,
    observer_id: u64,
    data: ViewData,
}

/// 视图数据
///
/// H68 修复（铁律一·二进制优先）：内部存储使用 CompactValue 替代 serde_json::Value，
/// 消除堆分配开销，内存占用降低 3-5 倍。仅在查询输出边界转回 Value。
pub(crate) enum ViewData {
    /// 投影/过滤：行集合（CompactValue 紧凑存储）
    Rows(Vec<HashMap<String, CompactValue>>),
    /// 聚合：增量维护的计数器
    ///
    /// B109 修复：维护 key → value 映射，Update 时可获取旧值进行精确增量更新。
    Aggregate {
        count: u64,
        sum: f64,
        /// 每个记录的当前值（用于 Update 时获取旧值）
        /// key 是记录的 id，value 是聚合字段的当前值
        record_values: HashMap<String, f64>,
    },
}

/// S-3 FIXED: 实例级物化视图管理器 — 支持多实例隔离
pub struct MaterializedViewManager {
    views: Arc<RwLock<HashMap<String, MaterializedViewState>>>,
}

impl Default for MaterializedViewManager {
    fn default() -> Self {
        Self {
            views: Arc::new(RwLock::new(HashMap::new())),
        }
    }
}

impl MaterializedViewManager {
    /// 创建新的物化视图管理器
    pub fn new() -> Self {
        Self::default()
    }

    /// 创建物化视图
    pub fn create_view(
        &self,
        observers: &dyn TableChangeNotifier,
        definition: ViewDefinition,
    ) -> Result<String, String> {
        let view_name = definition.name.clone();
        let source_table = definition.source_table.clone();
        let view_type = definition.view_type.clone();

        // 初始化视图数据
        let initial_data = match &view_type {
            ViewType::Projection { .. } | ViewType::Filter { .. } => ViewData::Rows(Vec::new()),
            ViewType::Aggregate { .. } => ViewData::Aggregate {
                count: 0,
                sum: 0.0,
                record_values: HashMap::new(),
            },
        };

        // 注册 observer：源表变更时增量更新视图
        let obs_name = view_name.clone();
        let obs_view_type = view_type.clone();
        let obs_pk = definition.primary_key.clone();
        let views_lock = Arc::clone(&self.views);
        let observer_id = observers.register_change_observer(&source_table, Box::new(move |event| {
            if let Ok(mut views) = views_lock.write()
                && let Some(state) = views.get_mut(&obs_name)
            {
                incremental_update(&mut state.data, &obs_view_type, &obs_pk, event);
            }
        }));

        let state = MaterializedViewState {
            definition,
            observer_id,
            data: initial_data,
        };

        // 同名重建防泄漏：insert 覆盖前先注销旧 state 的 observer，
        // 否则旧 observer_id 丢失后永久泄漏（还在监听源表往同一视图名更新）。
        {
            let mut views = self.views.write().map_err(|e| e.to_string())?;
            if let Some(old) = views.insert(view_name.clone(), state) {
                observers.unregister_change_observer(old.observer_id);
            }
        }

        Ok(format!(
            "materialized view '{}' created successfully, listening on table '{}'",
            view_name, source_table
        ))
    }

    /// 查询物化视图
    ///
    /// H68: 查询输出时将 CompactValue 转回 serde_json::Value（输出边界转换）
    pub fn query_view(&self, name: &str) -> Option<ViewQueryResult> {
        match self.views.read() {
            Ok(views) => {
                views.get(name).map(|state| match &state.data {
                    ViewData::Rows(rows) => {
                        // H68: CompactValue → Value（输出边界）
                        let json_rows: Vec<HashMap<String, Value>> = rows
                            .iter()
                            .map(|row| {
                                row.iter()
                                    .map(|(k, cv)| (k.clone(), cv.to_json_value()))
                                    .collect()
                            })
                            .collect();
                        ViewQueryResult::Rows(json_rows)
                    }
                    ViewData::Aggregate { count, sum, .. } => {
                        let mut result = HashMap::new();
                        result.insert("count".into(), Value::from(*count));
                        result.insert("sum".into(), Value::from(*sum));
                        if *count > 0 {
                            result.insert("avg".into(), Value::from(*sum / *count as f64));
                        }
                        ViewQueryResult::Aggregate(result)
                    }
                })
            }
            _ => None,
        }
    }

    /// 删除物化视图
    pub fn drop_view(&self, observers: &dyn TableChangeNotifier, name: &str) -> bool {
        match self.views.write() {
            Ok(mut views) => {
                if let Some(state) = views.remove(name) {
                    observers.unregister_change_observer(state.observer_id);
                    true
                } else {
                    false
                }
            }
            Err(e) => {
                tracing::error!(error = ?e, view = name, "B122: drop_view write lock poisoned, view not deleted");
                false
            }
        }
    }

    /// 列出所有视图
    pub fn list_views(&self) -> Vec<ViewDefinition> {
        match self.views.read() {
            Ok(views) => views.values().map(|s| s.definition.clone()).collect(),
            Err(e) => {
                tracing::error!(error = ?e, "B122: list_views read lock poisoned, returning empty list");
                vec![]
            }
        }
    }
}

/// 查询结果
#[derive(Debug)]
pub enum ViewQueryResult {
    Rows(Vec<HashMap<String, Value>>),
    Aggregate(HashMap<String, Value>),
}

// D3：生产路径物化视图已实例化（executor.view_manager，消除多实例串扰）。
// 下列 free fn 保留为**测试兼容 shim**（委托静态 MaterializedViewManager），仅供遗留单实例测试；
// 生产代码已改走 `self.{executor.}view_manager.<method>()`。同 audit/RESULT_BUFFER 模式。
//
// --- BATCH11-🔴-2 审计备注（GLOBAL_VIEW_MANAGER 多实例串扰） ---
// 审计报告指出：多个 PksDb 实例共享同一个 GLOBAL_VIEW_MANAGER，视图定义会相互覆盖；
// drop_view/list_views 锁中毒时返回 false/空列表，静默降级。
// 当前状态：D3 已修复生产路径（实例级 view_manager），但 free fn 仍暴露给测试/遗留调用方，
// 存在被误用的风险。短期不改动（测试依赖该 shim），留待 D3 完全收口后移除。
static GLOBAL_VIEW_MANAGER: once_cell::sync::Lazy<MaterializedViewManager> =
    once_cell::sync::Lazy::new(MaterializedViewManager::new);

/// 创建物化视图（测试兼容 shim）
pub fn create_view(
    observers: &dyn TableChangeNotifier,
    definition: ViewDefinition,
) -> Result<String, String> {
    GLOBAL_VIEW_MANAGER.create_view(observers, definition)
}

/// 查询物化视图（测试兼容 shim）
pub fn query_view(name: &str) -> Option<ViewQueryResult> {
    GLOBAL_VIEW_MANAGER.query_view(name)
}

/// 删除物化视图（测试兼容 shim）
pub fn drop_view(observers: &dyn TableChangeNotifier, name: &str) -> bool {
    GLOBAL_VIEW_MANAGER.drop_view(observers, name)
}

/// 列出所有视图（测试兼容 shim）
pub fn list_views() -> Vec<ViewDefinition> {
    GLOBAL_VIEW_MANAGER.list_views()
}


#[cfg(test)]
mod tests;
