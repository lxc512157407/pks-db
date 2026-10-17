/// Bitcask 后端工具模块 - 基础工具函数
use pks_common::value::extract_system_columns;
use pks_common::value::is_vector_system_column;
use pks_common::value::CompactValue;
use pks_common::value::Row;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

/// plan51 §5.2：表级 schema 快照（字段名 + 类型序），Arc 共享零重复克隆。
#[derive(Clone)]
pub(crate) struct CachedSchema {
    pub field_names: Arc<Vec<String>>,
    pub field_types: Arc<Vec<pks_common::entity::FieldType>>,
}

/// 从实例级 entity 注册表获取表的字段名顺序
///
/// P4.R1：显式接收 entity_graph（替代原全局 ENTITY_GRAPH 查询）。
/// 调用方（impl BitcaskBackend 的方法）传入 `&self.entity_graph`。
///
/// plan51 §5.2：保留原签名（跨模块调用方/测试兼容），语义 = 全量克隆
/// （不走缓存）。BitcaskBackend 内部热路径请用 `cached_field_names`。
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

impl crate::bitcask_backend::BitcaskBackend {
    /// plan51 §5.2 缓存版 schema 快照：首查构建并缓存，后续请求复用同一
    /// Arc（消除每次 insert/get/scan 的全量字段名克隆）。失效由
    /// `invalidate_schema_cache`（DDL 时全量清空）负责。
    pub(crate) fn cached_schema(
        &self,
        table: &str,
    ) -> std::sync::Arc<CachedSchema> {
        if let Some(hit) = self.schema_cache.read().get(table) {
            return std::sync::Arc::clone(hit);
        }
        let graph = self.entity_graph_arc();
        let snap = std::sync::Arc::new(CachedSchema {
            field_names: get_field_names(table, &graph),
            field_types: get_field_types(table, &graph),
        });
        drop(graph);
        let mut w = self.schema_cache.write();
        // 双检：并发首查可能已被同伴插入（彼份等价，任取一份）
        w.entry(table.to_string())
            .or_insert_with(|| std::sync::Arc::clone(&snap));
        std::sync::Arc::clone(w.get(table).unwrap_or(&snap))
    }

    /// 缓存版字段名序（热路径入口）
    pub(crate) fn cached_field_names(&self, table: &str) -> Arc<Vec<String>> {
        std::sync::Arc::clone(&self.cached_schema(table).field_names)
    }

    /// 缓存版字段类型序（热路径入口）
    pub(crate) fn cached_field_types(&self, table: &str) -> Arc<Vec<pks_common::entity::FieldType>> {
        std::sync::Arc::clone(&self.cached_schema(table).field_types)
    }

    /// plan51 §5.2 失效：DDL 全量清空（create_table/drop_table 后调用；
    /// inject_entity_graph 换图后同样调用）。DDL 低频，全量清空成本可忽略。
    pub(crate) fn invalidate_schema_cache(&self) {
        self.schema_cache.write().clear();
    }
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
                // PG cast 语义：前后空白合法（同 insert_main 矫正层，
                // float8.slt 实锚——Rust parse 不 trim 会把 ' 1.5 '
                // 漏转落字符串）
                if let Ok(f) = s.trim().parse::<f64>() {
                    return CompactValue::F64(f);
                }
            }
        }
        CompactValue::from_json_value(v.clone())
    };
    // AI 原生：抽取 `$vector` 等系统列进 system_values（随行耐久通道）
    let system_values = extract_system_columns(map);
    if field_names.is_empty() {
        // 无 schema：从 map 键推导字段序，但剔除系统列（避免其污染 schema 位置数组）
        let fn_vec: Vec<String> = map
            .keys()
            .filter(|k| !is_vector_system_column(k))
            .cloned()
            .collect();
        let values = fn_vec
            .iter()
            .map(|k| {
                map.get(k)
                    .map(|v| coerce(k, v))
                    .unwrap_or(CompactValue::Null)
            })
            .collect();
        return Row{
            key,
            field_names: Arc::new(fn_vec),
            values,
            system_values,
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
    Row{
        key,
        field_names: field_names.clone(),
        values,
        system_values,
}
}

/// `_pks_` 元数据**泄漏列**判定（v11.8 修正，2026-10-09）：update 路径的
/// 剥列守卫用。只剥「schema 外泄漏进 PATCH 的 `_pks_*` 列」（如回填行
/// system_values 挂载带出的 `_pks_owner`——`Row::set` 会把它们追加进
/// 位置数组造成 schema 列数错位 = v11.7 修的"单列残行"根因）；
/// **schema 内声明的 `_pks_uid`/`_pks_owner` 等是正常业务列**（engine 建
/// 表注入、uid 回填 `backfill_uids` 用单列 patch `{_pks_uid}` 写值）——
/// 必须放行。v11.7 的无差别 `k.starts_with("_pks_")` 剥列把 uid 回填的
/// 唯一一列剥空（patch 空写、uid 恒 Null，executor 两测试实锤）。
pub(crate) fn is_meta_leak_column(k: &str, schema_field_names: &[String]) -> bool {
    k.starts_with("_pks_") && !schema_field_names.iter().any(|n| n == k)
}

/// 把 PATCH 语义的 AI 原生系统列（`$vector` / `$vector_*`）合并进 `Row.system_values`。
///
/// **必须在任何位置列 `Row::set` 之前调用**：`Row::set` 对不在 `field_names` 的字段会
/// **追加**进位置数组（`value_impl.rs:134-137`），既污染 `field_names`/`values` 位置
/// 契约（系统列被降级为普通 schema 列），又使 `$vector` 无法经 `system_values`
/// 通道随行耐久。update 路径（`update_with_txn_impl` / `prepare_update_row` /
/// `update_atomic`）此前正是漏了这一步——insert 走 `hashmap_to_row` 已正确抽取。
///
/// PATCH 语义（与执行器 `merge_values_into_row`、PAX `merge_system_values` 同款）：
/// 非 null 覆盖/新增（JSON 数组 → `CompactValue::Vector`），null 撤销该系统列。
pub(crate) fn merge_system_columns(row: &mut Row, values: &HashMap<String, Value>) {
    // 1) 显式 null → 撤销该系统列（先于 extract：extract 会把 null 转成
    //    CompactValue::Null，需区分「显式撤销」与「未提及」）。
    for (k, v) in values {
        if is_vector_system_column(k) && *v == Value::Null {
            row.system_values.remove(k);
        }
    }
    // 2) 非空系统列 → 覆盖/新增（复用与 hashmap_to_row 同一转换，逐位无损）。
    for (k, v) in extract_system_columns(values) {
        if !matches!(v, CompactValue::Null) {
            row.system_values.insert(k, v);
        }
    }
}

/// 从 JSON 字节中提取顶层字段
pub(crate) fn extract_field_from_json(json_bytes: &[u8], field: &str) -> Option<Value> {
    let value: Value = serde_json::from_slice(json_bytes).ok()?;
    value.as_object()?.get(field).cloned()
}
// ── plan51 §5.2 SchemaCache 测试 ──────────────────────────────────────
#[cfg(test)]
mod schema_cache_tests {
    use crate::bitcask_backend::BitcaskBackend;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use pks_common::storage_backend::StorageBackend;

    fn entity(name: &str) -> EntityDef {
        EntityDef {
            table_name: name.into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "v".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    /// 缓存命中：两次查询返回同一 Arc（指针相等 = 零克隆）
    #[test]
    fn schema_cache_hits_same_arc() {
        let b = BitcaskBackend::open_memory().unwrap();
        b.create_table(&entity("sc1")).unwrap();
        let a1 = b.cached_field_names("sc1");
        let a2 = b.cached_field_names("sc1");
        assert!(
            std::sync::Arc::ptr_eq(&a1, &a2),
            "同表两次查询应命中同一 Arc（零克隆）"
        );
        assert_eq!(a1.as_ref(), &vec!["id".to_string(), "v".to_string()]);
    }

    /// DDL 失效：drop_table 后缓存清空；重建同名表 schema 不同则拿到新 Arc
    #[test]
    fn schema_cache_invalidated_on_ddl() {
        let b = BitcaskBackend::open_memory().unwrap();
        b.create_table(&entity("sc2")).unwrap();
        let a1 = b.cached_field_names("sc2");
        b.drop_table("sc2").unwrap();
        // 换 schema 重建（v 列改名 w）
        let mut e2 = entity("sc2");
        e2.fields[1].name = "w".into();
        b.create_table(&e2).unwrap();
        let a2 = b.cached_field_names("sc2");
        assert_ne!(a1.as_ref(), a2.as_ref(), "DDL 后必须拿到新 schema");
        assert_eq!(a2.as_ref()[1], "w");
    }

    /// 未建表查询：空 schema（与原 get_field_names 空 Vec 语义一致）
    #[test]
    fn schema_cache_missing_table_empty() {
        let b = BitcaskBackend::open_memory().unwrap();
        assert!(b.cached_field_names("ghost").is_empty());
    }
}

/// PG cast 语义回归锚：F64 列的字符串值带前后空白必须仍能转数值
/// （float8.slt `'    0.0   '` 入列实锚——Rust parse 不 trim 曾把它漏转
/// 落字符串，读侧全 NULL，2026-10-17 v15 矿）。
#[cfg(test)]
mod f64_trim_coerce_tests {
    use super::hashmap_to_row;
    use pks_common::value::CompactValue;
use std::collections::HashMap;
    use std::sync::Arc;

    #[test]
    fn padded_numeric_string_coerces_to_f64() {
        let names = Arc::new(vec!["id".to_string(), "f".to_string()]);
        let types = Arc::new(vec![
            pks_common::entity::FieldType::I64,
            pks_common::entity::FieldType::F64,
        ]);
        let mut map = HashMap::new();
        map.insert("id".to_string(), serde_json::json!(1));
        map.insert("f".to_string(), serde_json::json!("    0.0   "));
        let row = hashmap_to_row(1, &map, &names, &types);
        // CompactValue::F64(0.0) 而非字符串/Null
        assert!(
            matches!(row.values[1], pks_common::value::CompactValue::F64(f) if f == 0.0),
            "带空白数字串应转 F64，got {:?}",
            row.values[1]
        );
    }

    #[test]
    fn inf_string_coerces_to_infinite_f64() {
        // Rust parse 认 INF/Infinity（= inf）——coerce 分支直产 F64(inf)，
        // 与 2026-09-13 DuckDB infinity_test 契约一致（非有限值经本分支
        // 直产 ±inf，绕开 serde_json 中转折叠 null）
        let names = Arc::new(vec!["id".to_string(), "f".to_string()]);
        let types = Arc::new(vec![
            pks_common::entity::FieldType::I64,
            pks_common::entity::FieldType::F64,
        ]);
        let mut map = HashMap::new();
        map.insert("id".to_string(), serde_json::json!(1));
        map.insert("f".to_string(), serde_json::json!("-INF"));
        let row = hashmap_to_row(1, &map, &names, &types);
        assert!(
            matches!(row.values[1], pks_common::value::CompactValue::F64(f) if f == f64::NEG_INFINITY),
            "INF 串应转 F64(-inf)，got {:?}",
            row.values[1]
        );
    }

    #[test]
    fn garbage_string_stays_string() {
        let names = Arc::new(vec!["id".to_string(), "f".to_string()]);
        let types = Arc::new(vec![
            pks_common::entity::FieldType::I64,
            pks_common::entity::FieldType::F64,
        ]);
        let mut map = HashMap::new();
        map.insert("id".to_string(), serde_json::json!(1));
        map.insert("f".to_string(), serde_json::json!("abc"));
        let row = hashmap_to_row(1, &map, &names, &types);
        assert!(
            !matches!(row.values[1], pks_common::value::CompactValue::F64(_)),
            "垃圾串不应变 F64，got {:?}",
            row.values[1]
        );
    }

}
