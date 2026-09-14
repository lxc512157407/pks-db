/// Bitcask 后端工具模块 - 基础工具函数
use pks_common::value::CompactValue;
use pks_common::value::Row;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

/// 从实例级 entity 注册表获取表的字段名顺序
///
/// P4.R1：显式接收 entity_graph（替代原全局 ENTITY_GRAPH 查询）。
/// 调用方（impl BitcaskBackend 的方法）传入 `&self.entity_graph`。
pub(crate) fn get_field_names(
    table: &str,
    entity_graph: &dashmap::DashMap<String, pks_common::entity::EntityDef>,
) -> Arc<Vec<String>> {
    Arc::new(
        pks_common::entity::registry::get_entity(entity_graph, table)
            .map(|e| e.fields.iter().map(|f| f.name.clone()).collect())
            .unwrap_or_default(),
    )
}

/// 从实例级 entity 注册表获取表的字段类型顺序（与 get_field_names 一一对应）。
/// V3 无 tag 行的按类型字节跳转依赖此表。
pub(crate) fn get_field_types(
    table: &str,
    entity_graph: &dashmap::DashMap<String, pks_common::entity::EntityDef>,
) -> Arc<Vec<pks_common::entity::FieldType>> {
    Arc::new(
        pks_common::entity::registry::get_entity(entity_graph, table)
            .map(|e| e.fields.iter().map(|f| f.field_type.clone()).collect())
            .unwrap_or_default(),
    )
}

/// 从 HashMap 构造 Row。`field_types` 与 `field_names` 一一对应（来自同一
/// EntityDef；空表 schema 时为空 Vec，按无类型处理）。
///
/// F64 列的字符串值直转 CompactValue::F64（2026-09-13，DuckDB infinity_test
/// 实锤）：`INSERT INTO floats VALUES ('INF')` 的 'INF' 无法经 serde_json 数值
/// 中转（json! 宏把 ±inf 折叠成 null——serde_json Number 不承载非有限浮点），
/// 唯一通路是在 Row 装配点按目标列类型直转（"INF"/"inf"/"-INF"/"1.5" 均合法
/// f64 文本，Rust parse 原生支持 inf 形态）。parse 失败保留原字符串（宽松
/// 口径，与 as_f64 的 §7.1 字符串数字转换一致）。
pub(crate) fn hashmap_to_row(
    key: i64,
    map: &HashMap<String, Value>,
    field_names: &Arc<Vec<String>>,
    field_types: &Arc<Vec<pks_common::entity::FieldType>>,
) -> Row {
    // 按列类型矫正：F64 列的字符串值 → CompactValue::F64
    let coerce = |name: &str, v: &Value| -> CompactValue {
        let is_f64_col = field_names
            .iter()
            .position(|n| n == name)
            .and_then(|idx| field_types.get(idx))
            .is_some_and(|t| *t == pks_common::entity::FieldType::F64);
        if is_f64_col {
            if let Value::String(s) = v {
                if let Ok(f) = s.parse::<f64>() {
                    return CompactValue::F64(f);
                }
            }
        }
        CompactValue::from_json_value(v.clone())
    };
    if field_names.is_empty() {
        let fn_vec: Vec<String> = map.keys().cloned().collect();
        let values = fn_vec
            .iter()
            .map(|k| {
                map.get(k)
                    .map(|v| coerce(k, v))
                    .unwrap_or(CompactValue::Null)
            })
            .collect();
        return Row {
            key,
            field_names: Arc::new(fn_vec),
            values,
        };
    }
    let values = field_names
        .iter()
        .map(|f| {
            map.get(f.as_str())
                .map(|v| coerce(f, v))
                .unwrap_or(CompactValue::Null)
        })
        .collect();
    Row {
        key,
        field_names: field_names.clone(),
        values,
    }
}

/// 从 JSON 字节中提取顶层字段
pub(crate) fn extract_field_from_json(json_bytes: &[u8], field: &str) -> Option<Value> {
    let value: Value = serde_json::from_slice(json_bytes).ok()?;
    value.as_object()?.get(field).cloned()
}
