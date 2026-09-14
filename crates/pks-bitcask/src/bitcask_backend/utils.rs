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



/// 从 HashMap 构造 Row
pub(crate) fn hashmap_to_row(
    key: i64,
    map: &HashMap<String, Value>,
    field_names: &Arc<Vec<String>>,
) -> Row {
    if field_names.is_empty() {
        let fn_vec: Vec<String> = map.keys().cloned().collect();
        let values = fn_vec
            .iter()
            .map(|k| {
                map.get(k)
                    .cloned()
                    .map(CompactValue::from_json_value)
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
                .cloned()
                .map(CompactValue::from_json_value)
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
