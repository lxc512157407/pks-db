//! 物化视图增量更新逻辑
//!
//! 从 materialized_view.rs 拆出，包含 `incremental_update` 函数。
//! 该函数负责根据 ChangeEvent（Insert/Delete/Update）增量维护视图数据。

use std::collections::HashMap;

use crate::storage::materialized_view::{ViewData, ViewType};
use crate::storage::pks_backend::CompactValue;

/// 增量更新视图数据
pub(crate) fn incremental_update(
    data: &mut ViewData,
    view_type: &ViewType,
    event: &crate::protocol::ChangeEvent,
) {
    use crate::protocol::ChangeEventType;

    match (data, view_type) {
        // 投影视图：Insert 时追加，Delete 时移除，Update 时替换
        // H68: 存储时将 Value 转为 CompactValue（紧凑二进制表示）
        (ViewData::Rows(rows), ViewType::Projection { fields }) => {
            match event.event_type {
                ChangeEventType::Insert => {
                    let projected: HashMap<String, CompactValue> = fields
                        .iter()
                        .filter_map(|f| {
                            event
                                .data
                                .get(f)
                                .map(|v| (f.clone(), CompactValue::from_json_value(v.clone())))
                        })
                        .collect();
                    if !projected.is_empty() {
                        rows.push(projected);
                    }
                }
                ChangeEventType::Delete => {
                    if let Some(id_val) = event.data.get("id") {
                        rows.retain(|r| {
                            r.get("id").map(|cv| cv.to_json_value()) != Some(id_val.clone())
                        });
                    }
                }
                // B109: Update 事件 — 更新投影行
                ChangeEventType::Update => {
                    let id_val = event.data.get("id");
                    if let Some(id_val) = id_val {
                        if let Some(row) = rows.iter_mut().find(|r| {
                            r.get("id").map(|cv| cv.to_json_value()) == Some(id_val.clone())
                        }) {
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
                                    event.data.get(f).map(|v| {
                                        (f.clone(), CompactValue::from_json_value(v.clone()))
                                    })
                                })
                                .collect();
                            if !projected.is_empty() {
                                rows.push(projected);
                            }
                        }
                    }
                }
            }
        }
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
                    rows.retain(|r| {
                        r.get("id").map(|cv| cv.to_json_value()) != Some(id_val.clone())
                    });
                }
            }
            // B109: Update 事件 — 重新评估过滤条件
            ChangeEventType::Update => {
                let id_val = event.data.get("id").cloned();
                let now_matches = condition.iter().all(|(k, v)| event.data.get(k) == Some(v));
                if let Some(id_val) = &id_val {
                    let existed = rows
                        .iter()
                        .any(|r| r.get("id").map(|cv| cv.to_json_value()) == Some(id_val.clone()));
                    if now_matches && existed {
                        // 已在视图中且仍匹配 → 更新行数据
                        if let Some(row) = rows.iter_mut().find(|r| {
                            r.get("id").map(|cv| cv.to_json_value()) == Some(id_val.clone())
                        }) {
                            *row = event
                                .data
                                .iter()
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
                        rows.retain(|r| {
                            r.get("id").map(|cv| cv.to_json_value()) != Some(id_val.clone())
                        });
                    }
                }
            }
        },
        // 聚合视图：增量更新计数器
        // B109 修复：维护 record_values 映射，Update 时可获取旧值进行精确增量更新
        (
            ViewData::Aggregate {
                count,
                sum,
                record_values,
            },
            ViewType::Aggregate { field, function },
        ) => {
            let record_id = event
                .data
                .get("id")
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
                    let new_val = event
                        .data
                        .get(field)
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.0);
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
