//! 增量物化视图（DBSP — VLDB 2025 理论基础）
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

use crate::storage::observer::{register_observer, unregister_observer};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::RwLock;

/// 物化视图定义
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ViewDefinition {
    /// 视图名称
    pub name: String,
    /// 源表
    pub source_table: String,
    /// 视图类型
    pub view_type: ViewType,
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
enum ViewData {
    /// 投影/过滤：行集合
    Rows(Vec<HashMap<String, Value>>),
    /// 聚合：增量维护的计数器
    Aggregate {
        count: u64,
        sum: f64,
    },
}

/// 全局视图注册表
static VIEWS: once_cell::sync::Lazy<RwLock<HashMap<String, MaterializedViewState>>> =
    once_cell::sync::Lazy::new(|| RwLock::new(HashMap::new()));

/// 创建物化视图
pub fn create_view(definition: ViewDefinition) -> Result<String, String> {
    let view_name = definition.name.clone();
    let source_table = definition.source_table.clone();
    let view_type = definition.view_type.clone();

    // 初始化视图数据
    let initial_data = match &view_type {
        ViewType::Projection { .. } | ViewType::Filter { .. } => ViewData::Rows(Vec::new()),
        ViewType::Aggregate { .. } => ViewData::Aggregate { count: 0, sum: 0.0 },
    };

    // 注册 observer：源表变更时增量更新视图
    let obs_name = view_name.clone();
    let obs_view_type = view_type.clone();
    let observer_id = register_observer(&source_table, move |event| {
        if let Ok(mut views) = VIEWS.write() {
            if let Some(state) = views.get_mut(&obs_name) {
                incremental_update(&mut state.data, &obs_view_type, event);
            }
        }
    });

    let state = MaterializedViewState {
        definition,
        observer_id,
        data: initial_data,
    };

    if let Ok(mut views) = VIEWS.write() {
        views.insert(view_name.clone(), state);
    }

    Ok(format!("物化视图 '{}' 创建成功，监听表 '{}'", view_name, source_table))
}

/// 增量更新视图数据
fn incremental_update(data: &mut ViewData, view_type: &ViewType, event: &crate::protocol::ChangeEvent) {
    use crate::protocol::ChangeEventType;

    match (data, view_type) {
        // 投影视图：Insert 时追加，Delete 时移除
        (ViewData::Rows(rows), ViewType::Projection { fields }) => {
            match event.event_type {
                ChangeEventType::Insert => {
                    let projected: HashMap<String, Value> = fields.iter()
                        .filter_map(|f| event.data.get(f).map(|v| (f.clone(), v.clone())))
                        .collect();
                    if !projected.is_empty() {
                        rows.push(projected);
                    }
                }
                ChangeEventType::Delete => {
                    if let Some(id_val) = event.data.get("_id") {
                        rows.retain(|r| r.get("_id") != Some(id_val));
                    }
                }
                _ => {}
            }
        }
        // 过滤视图：Insert 时条件检查后追加
        (ViewData::Rows(rows), ViewType::Filter { condition }) => {
            match event.event_type {
                ChangeEventType::Insert => {
                    let matches = condition.iter()
                        .all(|(k, v)| event.data.get(k) == Some(v));
                    if matches {
                        rows.push(event.data.clone());
                    }
                }
                ChangeEventType::Delete => {
                    if let Some(id_val) = event.data.get("_id") {
                        rows.retain(|r| r.get("_id") != Some(id_val));
                    }
                }
                _ => {}
            }
        }
        // 聚合视图：增量更新计数器
        (ViewData::Aggregate { count, sum }, ViewType::Aggregate { field, function }) => {
            match event.event_type {
                ChangeEventType::Insert => {
                    *count += 1;
                    if let Some(v) = event.data.get(field).and_then(|v| v.as_f64()) {
                        *sum += v;
                    }
                }
                ChangeEventType::Delete => {
                    *count = count.saturating_sub(1);
                    if let Some(v) = event.data.get(field).and_then(|v| v.as_f64()) {
                        *sum -= v;
                    }
                }
                _ => {}
            }
            let _ = function; // 用于选择输出格式
        }
        _ => {}
    }
}

/// 查询物化视图
pub fn query_view(name: &str) -> Option<ViewQueryResult> {
    if let Ok(views) = VIEWS.read() {
        views.get(name).map(|state| {
            match &state.data {
                ViewData::Rows(rows) => ViewQueryResult::Rows(rows.clone()),
                ViewData::Aggregate { count, sum } => {
                    let mut result = HashMap::new();
                    result.insert("count".into(), Value::from(*count));
                    result.insert("sum".into(), Value::from(*sum));
                    if *count > 0 {
                        result.insert("avg".into(), Value::from(*sum / *count as f64));
                    }
                    ViewQueryResult::Aggregate(result)
                }
            }
        })
    } else {
        None
    }
}

/// 查询结果
#[derive(Debug)]
pub enum ViewQueryResult {
    Rows(Vec<HashMap<String, Value>>),
    Aggregate(HashMap<String, Value>),
}

/// 删除物化视图
pub fn drop_view(name: &str) -> bool {
    if let Ok(mut views) = VIEWS.write() {
        if let Some(state) = views.remove(name) {
            unregister_observer(state.observer_id);
            true
        } else {
            false
        }
    } else {
        false
    }
}

/// 列出所有视图
pub fn list_views() -> Vec<ViewDefinition> {
    if let Ok(views) = VIEWS.read() {
        views.values().map(|s| s.definition.clone()).collect()
    } else {
        vec![]
    }
}
