//! 物化视图增量更新逻辑
//!
//! 从 materialized_view.rs 拆出，包含 `incremental_update` 函数。
//! 该函数负责根据 ChangeEvent（Insert/Delete/Update）增量维护视图数据。

use std::collections::HashMap;

use pks_common::change_event::ChangeEventType;
use crate::materialized_view::{ViewData, ViewType};
use pks_common::value::CompactValue;

/// 增量更新视图数据
pub(crate) fn incremental_update(
    data: &mut ViewData,
    view_type: &ViewType,
    pk_field: &str,
    event: &pks_common::change_event::ChangeEvent,
) {
    // H68: 存储时将 Value 转为 CompactValue（紧凑二进制表示）
    match (data, view_type) {
        // 投影视图：Insert 时追加，Delete 时移除，Update 时替换
        (ViewData::Rows(rows), ViewType::Projection { fields }) => {
            update_projection(rows, fields, pk_field, &event.event_type, &event.data);
        }
        // 过滤视图：Insert 时条件检查后追加
        (ViewData::Rows(rows), ViewType::Filter { condition }) => {
            update_filter(rows, condition, pk_field, &event.event_type, &event.data);
        }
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
            update_aggregate(
                count,
                sum,
                record_values,
                field,
                pk_field,
                &event.event_type,
                &event.data,
            );
            let _ = function; // 用于选择输出格式
        }
        _ => {}
    }
}

// ===================== 投影视图 =====================

/// 投影视图增量更新：按事件类型分发
fn update_projection(
    rows: &mut Vec<HashMap<String, CompactValue>>,
    fields: &[String],
    pk_field: &str,
    event_type: &ChangeEventType,
    data: &HashMap<String, serde_json::Value>,
) {
    match event_type {
        ChangeEventType::Insert => projection_insert(rows, fields, data),
        ChangeEventType::Delete => {
            if let Some(id_val) = data.get(pk_field) {
                delete_row_by_id(rows, pk_field, id_val);
            }
        }
        // B109: Update 事件 — 更新投影行
        ChangeEventType::Update => projection_update(rows, fields, pk_field, data),
    }
}

/// Insert：投影出指定字段并追加（投影为空则跳过）
fn projection_insert(
    rows: &mut Vec<HashMap<String, CompactValue>>,
    fields: &[String],
    data: &HashMap<String, serde_json::Value>,
) {
    let projected = project_row(fields, data);
    if !projected.is_empty() {
        rows.push(projected);
    }
}

/// Update：命中已有行则逐字段更新，否则按 Insert 处理
fn projection_update(
    rows: &mut Vec<HashMap<String, CompactValue>>,
    fields: &[String],
    pk_field: &str,
    data: &HashMap<String, serde_json::Value>,
) {
    if let Some(id_val) = data.get(pk_field) {
        if let Some(row) = rows
            .iter_mut()
            .find(|r| row_id_matches(r, pk_field, id_val))
        {
            update_projected_row_fields(row, fields, data);
        } else {
            // 不在视图中（可能之前字段为空），按 Insert 处理
            projection_insert(rows, fields, data);
        }
    }
}

/// 对已存在的投影行，按 fields 用事件数据逐字段更新
fn update_projected_row_fields(
    row: &mut HashMap<String, CompactValue>,
    fields: &[String],
    data: &HashMap<String, serde_json::Value>,
) {
    for f in fields {
        if let Some(v) = data.get(f) {
            row.insert(f.clone(), CompactValue::from_json_value(v.clone()));
        }
    }
}

// ===================== 过滤视图 =====================

/// 过滤视图增量更新：按事件类型分发
fn update_filter(
    rows: &mut Vec<HashMap<String, CompactValue>>,
    condition: &HashMap<String, serde_json::Value>,
    pk_field: &str,
    event_type: &ChangeEventType,
    data: &HashMap<String, serde_json::Value>,
) {
    match event_type {
        ChangeEventType::Insert => filter_insert(rows, condition, data),
        ChangeEventType::Delete => {
            if let Some(id_val) = data.get(pk_field) {
                delete_row_by_id(rows, pk_field, id_val);
            }
        }
        // B109: Update 事件 — 重新评估过滤条件
        ChangeEventType::Update => filter_update(rows, condition, pk_field, data),
    }
}

/// Insert：满足过滤条件则追加全字段行
fn filter_insert(
    rows: &mut Vec<HashMap<String, CompactValue>>,
    condition: &HashMap<String, serde_json::Value>,
    data: &HashMap<String, serde_json::Value>,
) {
    if condition_matches(condition, data) {
        rows.push(row_from_data(data));
    }
}

/// Update：根据"是否仍匹配"与"是否已存在"四种组合决定 更新/插入/移除
fn filter_update(
    rows: &mut Vec<HashMap<String, CompactValue>>,
    condition: &HashMap<String, serde_json::Value>,
    pk_field: &str,
    data: &HashMap<String, serde_json::Value>,
) {
    let Some(id_val) = data.get(pk_field).cloned() else {
        return;
    };
    let now_matches = condition_matches(condition, data);
    let existed = rows.iter().any(|r| row_id_matches(r, pk_field, &id_val));
    match (now_matches, existed) {
        // 已在视图中且仍匹配 → 更新行数据
        (true, true) => replace_row_by_id(rows, pk_field, &id_val, data),
        // 不在视图中但现在匹配 → 插入
        (true, false) => rows.push(row_from_data(data)),
        // 在视图中但不再匹配 → 移除
        (false, true) => delete_row_by_id(rows, pk_field, &id_val),
        (false, false) => {}
    }
}

/// 用事件数据整行替换匹配 id 的行
fn replace_row_by_id(
    rows: &mut [HashMap<String, CompactValue>],
    pk_field: &str,
    id_val: &serde_json::Value,
    data: &HashMap<String, serde_json::Value>,
) {
    if let Some(row) = rows
        .iter_mut()
        .find(|r| row_id_matches(r, pk_field, id_val))
    {
        *row = row_from_data(data);
    }
}

// ===================== 聚合视图 =====================

/// 聚合视图增量更新：维护 count/sum 与 record_values 映射
fn update_aggregate(
    count: &mut u64,
    sum: &mut f64,
    record_values: &mut HashMap<String, f64>,
    field: &String,
    pk_field: &str,
    event_type: &ChangeEventType,
    data: &HashMap<String, serde_json::Value>,
) {
    let record_id = extract_record_id(pk_field, data);
    match event_type {
        ChangeEventType::Insert => {
            // BugHunt-18 修复（铁律 9 真修）：始终登记 record_values，保持
            // `count == record_values.len()` 不变量——Delete/Update 都依赖它精确调整计数。
            //
            // 原实现仅在聚合字段为数值时登记 record_values，但 `*count += 1` 无条件执行。
            // 当插入行缺少/非数值聚合字段时：count 计了该行，record_values 却没有它的条目，
            // 二者不一致导致后续腐败：
            //   - Delete 该行 → record_values.remove 返回 None → noop → count 永久虚高（漂移）；
            //   - Update 该行 → record_values.insert 返回 None → 误判新记录 → count 再 +1（单行双计）；
            //   - avg = sum / count 分母被无字段行抬高 → 失真。
            //
            // 修复：缺失/非数值字段按 0.0 登记并计入 sum（对 sum 无影响），count 语义不变
            //（= 未删除记录数），仅消除不一致。既有行为「无字段行 count=1, sum=0」保留。
            //
            // --- BATCH11-🔴-3 审计备注（update_aggregate count 漂移） ---
            // 审计报告指出的"Insert 无条件 +1 但 record_values 条件插入"正是 BugHunt-18 修复的
            // 同一 bug。当前代码已修复：Insert/Update/Delete 三条路径均通过 record_values 保持
            // count == record_values.len() 不变量。Delete 时 record_values.remove 必存在（因 Insert
            // 始终登记），Update 时 record_values.insert 返回 Some(old) 必能精确调整 sum。
            // count 漂移、单行双计、avg 失真三条后果均被消除。
            let v = data.get(field).and_then(|val| val.as_f64()).unwrap_or(0.0);
            if let Some(&old_val) = record_values.get(&record_id) {
                // 与 Update 语义一致：已存在记录不重复计数，仅调整 sum。
                *sum = *sum - old_val + v;
            } else {
                *count += 1;
                *sum += v;
            }
            record_values.insert(record_id, v);
        }
        ChangeEventType::Delete => {
            if let Some(old_val) = record_values.remove(&record_id) {
                *count = count.saturating_sub(1);
                *sum -= old_val;
            }
        }
        // B109: Update 事件 — 通过 record_values 获取旧值，精确增量更新
        ChangeEventType::Update => {
            let new_val = data.get(field).and_then(|v| v.as_f64()).unwrap_or(0.0);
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
}

// ===================== 公共 helper =====================

/// 投影：从 data 中提取指定字段为 CompactValue 行
fn project_row(
    fields: &[String],
    data: &HashMap<String, serde_json::Value>,
) -> HashMap<String, CompactValue> {
    fields
        .iter()
        .filter_map(|f| {
            data.get(f)
                .map(|v| (f.clone(), CompactValue::from_json_value(v.clone())))
        })
        .collect()
}

/// 全字段行：将 data 每一项转为 CompactValue
fn row_from_data(data: &HashMap<String, serde_json::Value>) -> HashMap<String, CompactValue> {
    data.iter()
        .map(|(k, v)| (k.clone(), CompactValue::from_json_value(v.clone())))
        .collect()
}

// BATCH4-🔴-10 修复：所有 helper 现在接受 pk_field 参数，不再硬编码 "id"。
// pk_field 来自 ViewDefinition.primary_key（serde default = "id"，向后兼容）。

/// 按 pk 删除行（pk 不匹配的行保留）
fn delete_row_by_id(
    rows: &mut Vec<HashMap<String, CompactValue>>,
    pk_field: &str,
    id_val: &serde_json::Value,
) {
    rows.retain(|r| !row_id_matches(r, pk_field, id_val));
}

/// 判断行的 pk 是否等于给定值
fn row_id_matches(
    row: &HashMap<String, CompactValue>,
    pk_field: &str,
    id_val: &serde_json::Value,
) -> bool {
    row.get(pk_field).map(|cv| cv.to_json_value()) == Some(id_val.clone())
}

/// 判断 data 是否满足全部过滤条件（每个条件键值相等）
fn condition_matches(
    condition: &HashMap<String, serde_json::Value>,
    data: &HashMap<String, serde_json::Value>,
) -> bool {
    condition.iter().all(|(k, v)| data.get(k) == Some(v))
}

/// 提取记录 id：优先用字符串形式，否则用 Value 字符串化
fn extract_record_id(pk_field: &str, data: &HashMap<String, serde_json::Value>) -> String {
    data.get(pk_field)
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .or_else(|| data.get(pk_field).map(|v| v.to_string()))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::materialized_view::{AggFn, ViewDefinition};
    use pks_common::change_event::{ChangeEvent, ChangeEventType};

    /// json! 对象 → HashMap<String, Value>（ViewType::Filter 的 condition 形态）
    fn cond(v: serde_json::Value) -> HashMap<String, serde_json::Value> {
        serde_json::from_value(v).unwrap()
    }

    // === 辅助函数测试 ===

    #[test]
    fn test_condition_matches_exact() {
        let cond_map = cond(serde_json::json!({"status": "active", "type": "user"}));
        let data = cond(serde_json::json!({"status": "active", "type": "user", "extra": "field"}));
        assert!(condition_matches(&cond_map, &data));
    }

    #[test]
    fn test_condition_matches_partial() {
        let cond_map = cond(serde_json::json!({"status": "active"}));
        let data = cond(serde_json::json!({"status": "active", "name": "test"}));
        assert!(condition_matches(&cond_map, &data));
    }

    #[test]
    fn test_condition_matches_mismatch() {
        let cond_map = cond(serde_json::json!({"status": "active"}));
        let data = cond(serde_json::json!({"status": "inactive"}));
        assert!(!condition_matches(&cond_map, &data));
    }

    #[test]
    fn test_condition_matches_empty_condition() {
        let cond_map = cond(serde_json::json!({}));
        let data = cond(serde_json::json!({"any": "data"}));
        assert!(condition_matches(&cond_map, &data));
    }

    #[test]
    fn test_extract_record_id_from_string() {
        let data = cond(serde_json::json!({"id": "user_42"}));
        assert_eq!(extract_record_id("id", &data), "user_42");
    }

    #[test]
    fn test_extract_record_id_from_number() {
        let data = cond(serde_json::json!({"id": 42}));
        assert_eq!(extract_record_id("id", &data), "42");
    }

    #[test]
    fn test_extract_record_id_missing() {
        let data = cond(serde_json::json!({"name": "test"}));
        assert_eq!(extract_record_id("id", &data), "");
    }

    // === 投影视图测试 ===

    fn make_event(et: ChangeEventType, id: i64, data: serde_json::Value) -> ChangeEvent {
        ChangeEvent {
            event_type: et,
            table: "test".to_string(),
            id,
            data: cond(data),
            timestamp: 1000,
        }
    }

    #[test]
    fn test_projection_insert() {
        let mut data = ViewData::Rows(Vec::new());
        let view_type = ViewType::Projection {
            fields: vec!["id".to_string(), "name".to_string()],
        };

        incremental_update(
            &mut data,
            &view_type,
            "id",
            &make_event(ChangeEventType::Insert, 1, serde_json::json!({"id": 1, "name": "Alice", "secret": "hidden"})),
        );

        if let ViewData::Rows(rows) = data {
            assert_eq!(rows.len(), 1);
            assert!(rows[0].contains_key("id"));
            assert!(rows[0].contains_key("name"));
            assert!(!rows[0].contains_key("secret"), "非投影字段应被过滤");
        } else {
            panic!("期望 Rows 视图");
        }
    }

    #[test]
    fn test_projection_delete() {
        let mut data = ViewData::Rows(vec![
            std::collections::HashMap::from([
                ("id".to_string(), CompactValue::from_json_value(serde_json::json!(1))),
                ("name".to_string(), CompactValue::from_json_value(serde_json::json!("Alice"))),
            ]),
        ]);
        let view_type = ViewType::Projection {
            fields: vec!["id".to_string(), "name".to_string()],
        };

        incremental_update(
            &mut data,
            &view_type,
            "id",
            &make_event(ChangeEventType::Delete, 1, serde_json::json!({"id": 1, "name": "Alice"})),
        );

        if let ViewData::Rows(rows) = data {
            assert_eq!(rows.len(), 0, "删除后视图应为空");
        } else {
            panic!("期望 Rows 视图");
        }
    }

    #[test]
    fn test_projection_update() {
        let mut data = ViewData::Rows(vec![
            std::collections::HashMap::from([
                ("id".to_string(), CompactValue::from_json_value(serde_json::json!(1))),
                ("name".to_string(), CompactValue::from_json_value(serde_json::json!("Alice"))),
            ]),
        ]);
        let view_type = ViewType::Projection {
            fields: vec!["id".to_string(), "name".to_string()],
        };

        incremental_update(
            &mut data,
            &view_type,
            "id",
            &make_event(ChangeEventType::Update, 1, serde_json::json!({"id": 1, "name": "Bob"})),
        );

        if let ViewData::Rows(rows) = data {
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].get("name").and_then(|v| v.as_str()), Some("Bob"));
        } else {
            panic!("期望 Rows 视图");
        }
    }

    // === 过滤视图测试 ===

    #[test]
    fn test_filter_insert_matching() {
        let mut data = ViewData::Rows(Vec::new());
        let view_type = ViewType::Filter {
            condition: cond(serde_json::json!({"status": "active"})),
        };

        incremental_update(
            &mut data,
            &view_type,
            "id",
            &make_event(ChangeEventType::Insert, 1, serde_json::json!({"id": 1, "status": "active"})),
        );

        if let ViewData::Rows(rows) = data {
            assert_eq!(rows.len(), 1);
        } else {
            panic!("期望 Rows 视图");
        }
    }

    #[test]
    fn test_filter_insert_non_matching() {
        let mut data = ViewData::Rows(Vec::new());
        let view_type = ViewType::Filter {
            condition: cond(serde_json::json!({"status": "active"})),
        };

        incremental_update(
            &mut data,
            &view_type,
            "id",
            &make_event(ChangeEventType::Insert, 1, serde_json::json!({"id": 1, "status": "inactive"})),
        );

        if let ViewData::Rows(rows) = data {
            assert_eq!(rows.len(), 0, "不满足条件的行不应被插入");
        } else {
            panic!("期望 Rows 视图");
        }
    }

    #[test]
    fn test_filter_update_still_matches() {
        let mut data = ViewData::Rows(vec![
            std::collections::HashMap::from([
                ("id".to_string(), CompactValue::from_json_value(serde_json::json!(1))),
                ("status".to_string(), CompactValue::from_json_value(serde_json::json!("active"))),
            ]),
        ]);
        let view_type = ViewType::Filter {
            condition: cond(serde_json::json!({"status": "active"})),
        };

        incremental_update(
            &mut data,
            &view_type,
            "id",
            &make_event(ChangeEventType::Update, 1, serde_json::json!({"id": 1, "status": "active", "name": "Bob"})),
        );

        if let ViewData::Rows(rows) = data {
            assert_eq!(rows.len(), 1);
        } else {
            panic!("期望 Rows 视图");
        }
    }

    #[test]
    fn test_filter_update_no_longer_matches() {
        let mut data = ViewData::Rows(vec![
            std::collections::HashMap::from([
                ("id".to_string(), CompactValue::from_json_value(serde_json::json!(1))),
                ("status".to_string(), CompactValue::from_json_value(serde_json::json!("active"))),
            ]),
        ]);
        let view_type = ViewType::Filter {
            condition: cond(serde_json::json!({"status": "active"})),
        };

        incremental_update(
            &mut data,
            &view_type,
            "id",
            &make_event(ChangeEventType::Update, 1, serde_json::json!({"id": 1, "status": "inactive"})),
        );

        if let ViewData::Rows(rows) = data {
            assert_eq!(rows.len(), 0, "不再满足条件的行应被移除");
        } else {
            panic!("期望 Rows 视图");
        }
    }

    // === 聚合视图测试 ===

    #[test]
    fn test_aggregate_insert() {
        let mut data = ViewData::Aggregate {
            count: 0,
            sum: 0.0,
            record_values: std::collections::HashMap::new(),
        };
        let view_type = ViewType::Aggregate {
            field: "amount".to_string(),
            function: AggFn::Sum,
        };

        incremental_update(
            &mut data,
            &view_type,
            "id",
            &make_event(ChangeEventType::Insert, 1, serde_json::json!({"id": "rec1", "amount": 100.5})),
        );

        if let ViewData::Aggregate { count, sum, .. } = data {
            assert_eq!(count, 1);
            assert!((sum - 100.5).abs() < 1e-6);
        } else {
            panic!("期望 Aggregate 视图");
        }
    }

    #[test]
    fn test_aggregate_delete() {
        let mut data = ViewData::Aggregate {
            count: 1,
            sum: 100.5,
            record_values: std::collections::HashMap::from([("rec1".to_string(), 100.5)]),
        };
        let view_type = ViewType::Aggregate {
            field: "amount".to_string(),
            function: AggFn::Sum,
        };

        incremental_update(
            &mut data,
            &view_type,
            "id",
            &make_event(ChangeEventType::Delete, 1, serde_json::json!({"id": "rec1", "amount": 100.5})),
        );

        if let ViewData::Aggregate { count, sum, .. } = data {
            assert_eq!(count, 0);
            assert!((sum - 0.0).abs() < 1e-6);
        } else {
            panic!("期望 Aggregate 视图");
        }
    }

    #[test]
    fn test_aggregate_update() {
        let mut data = ViewData::Aggregate {
            count: 1,
            sum: 100.0,
            record_values: std::collections::HashMap::from([("rec1".to_string(), 100.0)]),
        };
        let view_type = ViewType::Aggregate {
            field: "amount".to_string(),
            function: AggFn::Sum,
        };

        incremental_update(
            &mut data,
            &view_type,
            "id",
            &make_event(ChangeEventType::Update, 1, serde_json::json!({"id": "rec1", "amount": 150.0})),
        );

        if let ViewData::Aggregate { count, sum, .. } = data {
            assert_eq!(count, 1);
            assert!((sum - 150.0).abs() < 1e-6, "sum 应更新为新值");
        } else {
            panic!("期望 Aggregate 视图");
        }
    }

    #[test]
    fn test_aggregate_multiple_inserts() {
        let mut data = ViewData::Aggregate {
            count: 0,
            sum: 0.0,
            record_values: std::collections::HashMap::new(),
        };
        let view_type = ViewType::Aggregate {
            field: "amount".to_string(),
            function: AggFn::Count,
        };

        for i in 1..=5 {
            incremental_update(
                &mut data,
                &view_type,
                "id",
                &make_event(ChangeEventType::Insert, i as i64, serde_json::json!({"id": format!("rec{}", i), "amount": i as f64 * 10.0})),
            );
        }

        if let ViewData::Aggregate { count, sum, .. } = data {
            assert_eq!(count, 5);
            assert!((sum - 150.0).abs() < 1e-6, "sum = 10+20+30+40+50 = 150");
        } else {
            panic!("期望 Aggregate 视图");
        }
    }

    // === ViewDefinition 辅助测试 ===

    #[test]
    fn test_view_definition_default_pk() {
        let def = ViewDefinition {
            name: "test".to_string(),
            source_table: "source".to_string(),
            view_type: ViewType::Projection { fields: vec![] },
            primary_key: "id".to_string(),
        };
        assert_eq!(def.primary_key, "id");
    }

    #[test]
    fn test_view_type_variants() {
        let proj = ViewType::Projection { fields: vec!["a".to_string()] };
        let filter = ViewType::Filter { condition: cond(serde_json::json!({})) };
        let agg = ViewType::Aggregate { field: "x".to_string(), function: AggFn::Avg };

        assert!(matches!(proj, ViewType::Projection { .. }));
        assert!(matches!(filter, ViewType::Filter { .. }));
        assert!(matches!(agg, ViewType::Aggregate { .. }));
    }

    #[test]
    fn test_agg_fn_variants() {
        assert!(matches!(AggFn::Count, AggFn::Count));
        assert!(matches!(AggFn::Sum, AggFn::Sum));
        assert!(matches!(AggFn::Avg, AggFn::Avg));
    }
}
