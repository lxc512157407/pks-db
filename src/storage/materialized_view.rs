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
use crate::storage::pks_backend::CompactValue;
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
///
/// H68 修复（铁律一·二进制优先）：内部存储使用 CompactValue 替代 serde_json::Value，
/// 消除堆分配开销，内存占用降低 3-5 倍。仅在查询输出边界转回 Value。
enum ViewData {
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
        ViewType::Aggregate { .. } => ViewData::Aggregate {
            count: 0,
            sum: 0.0,
            record_values: HashMap::new(),
        },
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

    Ok(format!(
        "物化视图 '{}' 创建成功，监听表 '{}'",
        view_name, source_table
    ))
}

/// 增量更新视图数据
fn incremental_update(
    data: &mut ViewData,
    view_type: &ViewType,
    event: &crate::protocol::ChangeEvent,
) {
    use crate::protocol::ChangeEventType;

    match (data, view_type) {
        // 投影视图：Insert 时追加，Delete 时移除，Update 时替换
        // H68: 存储时将 Value 转为 CompactValue（紧凑二进制表示）
        (ViewData::Rows(rows), ViewType::Projection { fields }) => match event.event_type {
            ChangeEventType::Insert => {
                let projected: HashMap<String, CompactValue> = fields
                    .iter()
                    .filter_map(|f| {
                        event.data.get(f).map(|v| (f.clone(), CompactValue::from_json_value(v.clone())))
                    })
                    .collect();
                if !projected.is_empty() {
                    rows.push(projected);
                }
            }
            ChangeEventType::Delete => {
                if let Some(id_val) = event.data.get("id") {
                    rows.retain(|r| r.get("id").map(|cv| cv.to_json_value()) != Some(id_val.clone()));
                }
            }
            // B109: Update 事件 — 更新投影行
            ChangeEventType::Update => {
                let id_val = event.data.get("id");
                if let Some(id_val) = id_val {
                    if let Some(row) = rows.iter_mut().find(|r| r.get("id").map(|cv| cv.to_json_value()) == Some(id_val.clone())) {
                        for f in fields {
                            if let Some(v) = event.data.get(f) {
                                row.insert(f.clone(), CompactValue::from_json_value(v.clone()));
                            }
                        }
                    } else {
                        // 不在视图中（可能之前字段为空），按 Insert 处理
                        let projected: HashMap<String, CompactValue> = fields
                            .iter()
                            .filter_map(|f| {
                                event.data.get(f).map(|v| (f.clone(), CompactValue::from_json_value(v.clone())))
                            })
                            .collect();
                        if !projected.is_empty() {
                            rows.push(projected);
                        }
                    }
                }
            }
        },
        // 过滤视图：Insert 时条件检查后追加
        // H68: 存储时将 Value 转为 CompactValue
        (ViewData::Rows(rows), ViewType::Filter { condition }) => match event.event_type {
            ChangeEventType::Insert => {
                let matches = condition.iter().all(|(k, v)| event.data.get(k) == Some(v));
                if matches {
                    let row: HashMap<String, CompactValue> = event
                        .data
                        .iter()
                        .map(|(k, v)| (k.clone(), CompactValue::from_json_value(v.clone())))
                        .collect();
                    rows.push(row);
                }
            }
            ChangeEventType::Delete => {
                if let Some(id_val) = event.data.get("id") {
                    rows.retain(|r| r.get("id").map(|cv| cv.to_json_value()) != Some(id_val.clone()));
                }
            }
            // B109: Update 事件 — 重新评估过滤条件
            ChangeEventType::Update => {
                let id_val = event.data.get("id").cloned();
                let now_matches = condition.iter().all(|(k, v)| event.data.get(k) == Some(v));
                if let Some(id_val) = &id_val {
                    let existed = rows.iter().any(|r| r.get("id").map(|cv| cv.to_json_value()) == Some(id_val.clone()));
                    if now_matches && existed {
                        // 已在视图中且仍匹配 → 更新行数据
                        if let Some(row) = rows.iter_mut().find(|r| r.get("id").map(|cv| cv.to_json_value()) == Some(id_val.clone())) {
                            *row = event.data.iter()
                                .map(|(k, v)| (k.clone(), CompactValue::from_json_value(v.clone())))
                                .collect();
                        }
                    } else if now_matches && !existed {
                        // 不在视图中但现在匹配 → 插入
                        let row: HashMap<String, CompactValue> = event
                            .data
                            .iter()
                            .map(|(k, v)| (k.clone(), CompactValue::from_json_value(v.clone())))
                            .collect();
                        rows.push(row);
                    } else if !now_matches && existed {
                        // 在视图中但不再匹配 → 移除
                        rows.retain(|r| r.get("id").map(|cv| cv.to_json_value()) != Some(id_val.clone()));
                    }
                }
            }
        },
        // 聚合视图：增量更新计数器
        // B109 修复：维护 record_values 映射，Update 时可获取旧值进行精确增量更新
        (ViewData::Aggregate { count, sum, record_values }, ViewType::Aggregate { field, function }) => {
            let record_id = event.data.get("id")
                .and_then(|v| v.as_str().map(|s| s.to_string()))
                .or_else(|| event.data.get("id").map(|v| v.to_string()))
                .unwrap_or_default();

            match event.event_type {
                ChangeEventType::Insert => {
                    *count += 1;
                    if let Some(v) = event.data.get(field).and_then(|v| v.as_f64()) {
                        *sum += v;
                        record_values.insert(record_id, v);
                    }
                }
                ChangeEventType::Delete => {
                    if let Some(old_val) = record_values.remove(&record_id) {
                        *count = count.saturating_sub(1);
                        *sum -= old_val;
                    }
                }
                // B109: Update 事件 — 通过 record_values 获取旧值，精确增量更新
                ChangeEventType::Update => {
                    let new_val = event.data.get(field).and_then(|v| v.as_f64()).unwrap_or(0.0);
                    if let Some(old_val) = record_values.insert(record_id, new_val) {
                        // 已有记录：减去旧值，加上新值
                        *sum = *sum - old_val + new_val;
                    } else {
                        // 新记录（之前不在视图中）
                        *count += 1;
                        *sum += new_val;
                    }
                }
            }
            let _ = function; // 用于选择输出格式
        }
        _ => {}
    }
}

/// 查询物化视图
///
/// H68: 查询输出时将 CompactValue 转回 serde_json::Value（输出边界转换）
pub fn query_view(name: &str) -> Option<ViewQueryResult> {
    if let Ok(views) = VIEWS.read() {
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
