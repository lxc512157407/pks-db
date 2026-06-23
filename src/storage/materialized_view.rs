//! 增量物化视图（基于 Observer 事件系统）
//!
//! 实现成熟度: [Stub]
//!
//! 实现说明：使用 Observe/Subscribe 事件回调 + 计数器维护增量视图，
//! 非 DBSP Z-set 代数实现。DBSP (VLDB 2025) 提供了差分计算的理论框架，
//! 但本模块仅为命令式增量维护，无 Z-set/差分运算/integrate/differentiate。
//! DBSP Z-set 代数的真正实现见 `src/storage/zset_view.rs`（成熟度: [Partial]）。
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

use crate::storage::materialized_view_helpers::incremental_update;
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

/// 全局视图注册表
// S-3 TODO: instance-ize — global static 破坏多实例隔离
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
        // B122: 锁失败时记录 error，而非静默忽略导致视图更新丢失
        let mut views = match VIEWS.write() {
            Ok(v) => v,
            Err(e) => {
                tracing::error!(error = %e, "B122: 物化视图 write 锁中毒，增量更新丢失");
                return;
            }
        };
        if let Some(state) = views.get_mut(&obs_name) {
            incremental_update(&mut state.data, &obs_view_type, event);
        }
    });

    let state = MaterializedViewState {
        definition,
        observer_id,
        data: initial_data,
    };

    // B122: 锁失败时记录 error，而非静默忽略导致视图创建丢失
    let mut views = match VIEWS.write() {
        Ok(v) => v,
        Err(e) => {
            tracing::error!(error = %e, "B122: 物化视图 create_view write 锁中毒");
            return Ok(format!("警告: 物化视图 '{}' 创建失败（锁中毒）", view_name));
        }
    };
    views.insert(view_name.clone(), state);

    Ok(format!(
        "物化视图 '{}' 创建成功，监听表 '{}'",
        view_name, source_table
    ))
}

/// 查询物化视图
///
/// H68: 查询输出时将 CompactValue 转回 serde_json::Value（输出边界转换）
pub fn query_view(name: &str) -> Option<ViewQueryResult> {
    // B122: 锁失败时记录 error 并返回 None，而非静默忽略
    let views = match VIEWS.read() {
        Ok(v) => v,
        Err(e) => {
            tracing::error!(error = %e, view = name, "B122: 物化视图 query_view read 锁中毒");
            return None;
        }
    };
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
