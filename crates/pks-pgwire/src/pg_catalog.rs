//! PG Catalog 系统目录视图（pg_catalog + information_schema）
//!
//! 背景（plan41 §11.52c P1 挂账清偿）：sqlsmith 等 libpq 系工具连 pgwire 时
//! 拉系统目录构建 SQL 生成模型（pg_type/pg_class/pg_attribute/pg_namespace/
//! pg_operator/pg_proc/information_schema.tables）。本模块从 entity_graph
//! （真表）+ 静态类型/函数/算子目录构建这些视图的 RecordBatch，由 handlers
//! 的目录查询网关直出——DataFusion 主路径零改动（插件优先范式：目录是
//! pgwire 协议面的一部分，不是查询引擎能力）。
//!
//! sqlsmith 需求全集（2026-09-17 从 /opt/sqlsmith postgres.cc 源码提取）：
//! select version() / SHOW server_version_num / pg_type(oid,typdelim,typrelid,
//! typelem,typarray,typtype) / information_schema.tables / pg_attribute⋈pg_class⋈
//! pg_namespace / pg_operator(oprleft/oprright/oprresult) / pg_proc(prokind 谓词、
//! unnest(proargtypes)、prorettype join pg_type)。
//!
//! OID 口径：基础类型用 PG 官方 OID（bool=16 … jsonb=3802）；用户表/列的
//! 复合类型 OID 用递增分配器（进程内稳定，重启变——sqlsmith 单次会话内一致
//! 即满足其 join 需求）。

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use datafusion::arrow::array::{ArrayRef, Int64Array, StringArray};
use datafusion::arrow::record_batch::RecordBatch;
use dashmap::DashMap;

use pks_datafusion::entity::{EntityDef, FieldType};

static OID_COUNTER: AtomicU32 = AtomicU32::new(16384);

fn next_oid() -> i64 {
    OID_COUNTER.fetch_add(1, Ordering::Relaxed) as i64
}

/// 列构造小工具：UTF8 列
fn utf8_col<I: IntoIterator<Item = String>>(vals: I) -> ArrayRef {
    Arc::new(StringArray::from_iter_values(vals))
}

/// 列构造小工具：Int64 列
fn i64_col<I: IntoIterator<Item = i64>>(vals: I) -> ArrayRef {
    Arc::new(Int64Array::from_iter_values(vals))
}

/// 常量列构造小工具：同值 UTF8
fn utf8_const(val: &str, n: usize) -> ArrayRef {
    utf8_col(std::iter::repeat_n(val.to_string(), n))
}

/// 常量列构造小工具：同值 Int64
fn i64_const(val: i64, n: usize) -> ArrayRef {
    i64_col(std::iter::repeat_n(val, n))
}

/// PG 基础类型目录：(typname, oid, typtype)。OID 与 PG 16 官方一致
/// （sqlsmith 按名字查 bool/int4 等，OID 值本身只要求 join 内自洽）。
static BASE_TYPES: &[(&str, i64, &str)] = &[
    ("bool", 16, "b"),
    ("bytea", 17, "b"),
    ("char", 18, "b"),
    ("int8", 20, "b"),
    ("int2", 21, "b"),
    ("int4", 23, "b"),
    ("text", 25, "b"),
    ("oid", 26, "b"),
    ("float4", 700, "b"),
    ("float8", 701, "b"),
    ("point", 600, "b"),
    ("cidr", 650, "b"),
    ("macaddr", 829, "b"),
    ("inet", 869, "b"),
    ("date", 1082, "b"),
    ("time", 1083, "b"),
    ("timestamp", 1114, "b"),
    ("timestamptz", 1184, "b"),
    ("interval", 1186, "b"),
    ("timetz", 1266, "b"),
    ("numeric", 1700, "b"),
    ("anyarray", 2277, "b"),
    ("uuid", 2950, "b"),
    ("json", 114, "b"),
    ("jsonb", 3802, "b"),
    ("varchar", 1043, "b"),
    // sqlsmith generate_indexes() 断言四件套：bool/int4/internal/anyarray
    ("internal", 2281, "b"),
    // routines 谓词过滤面（prorettype::regtype::text not in (...)）——类型须在册
    ("event_trigger", 3838, "b"),
    ("trigger", 2279, "b"),
    ("opaque", 2282, "b"),
];

/// sqlsmith 关键类型 OID（其 schema 加载后按名索引）
pub const OID_BOOL: i64 = 16;
pub const OID_INT4: i64 = 23;

/// FieldType → PG 类型 OID（information_schema.columns 的 data_type 同源映射）
fn field_type_oid(ft: &FieldType) -> i64 {
    match ft {
        FieldType::I64 => 20,
        FieldType::F64 => 701,
        FieldType::String => 25,
        FieldType::Bool => 16,
        FieldType::Bytes => 17,
        FieldType::Json => 3802,
        FieldType::Date => 1082,
        FieldType::Time => 1083,
        FieldType::Timestamp => 1114,
        _ => 25, // Decimal/Enum/Array/Struct → text（简化映射）
    }
}

/// FieldType → information_schema 标准 data_type 名
fn field_type_name(ft: &FieldType) -> &'static str {
    match ft {
        FieldType::I64 => "bigint",
        FieldType::F64 => "double precision",
        FieldType::String => "text",
        FieldType::Bool => "boolean",
        FieldType::Bytes => "bytea",
        FieldType::Json => "jsonb",
        FieldType::Date => "date",
        FieldType::Time => "time without time zone",
        FieldType::Timestamp => "timestamp without time zone",
        _ => "text",
    }
}

/// 目录快照：一次构建，供 handlers 目录网关直出。
/// key = 目录表全名（"pg_catalog.pg_type" / "information_schema.tables"）。
pub struct PgCatalogSnapshot {
    pub tables: HashMap<String, RecordBatch>,
}

impl PgCatalogSnapshot {
    /// 从 entity_graph 构建。调用方：pgwire handlers 的目录查询网关
    /// （目录查询是低频路径，快照成本可接受）。
    pub fn build(entity_graph: &DashMap<String, EntityDef>) -> Self {
        let mut tables = HashMap::new();

        // ── pg_namespace ──
        tables.insert(
            "pg_catalog.pg_namespace".to_string(),
            RecordBatch::try_from_iter(vec![
                ("oid", i64_col([11i64, 2200])),
                ("nspname", utf8_col(["pg_catalog".to_string(), "public".to_string()])),
            ])
            .expect("pg_namespace 构造"),
        );

        // ── pg_type：基础类型 + 用户表复合类型 ──
        let n_base = BASE_TYPES.len();
        let n_user = entity_graph.len();
        let total = n_base + n_user;
        let mut typ_names: Vec<String> = BASE_TYPES.iter().map(|(n, _, _)| n.to_string()).collect();
        let mut typ_oids: Vec<i64> = BASE_TYPES.iter().map(|(_, o, _)| *o).collect();
        let mut typ_relids: Vec<i64> = vec![0; n_base];
        let mut typ_types: Vec<String> = BASE_TYPES.iter().map(|(_, _, t)| t.to_string()).collect();
        for entry in entity_graph.iter() {
            let oid = next_oid();
            typ_names.push(entry.key().clone());
            typ_oids.push(oid);
            typ_relids.push(oid); // 复合类型 typrelid 指向自身
            typ_types.push("c".to_string());
        }
        tables.insert(
            "pg_catalog.pg_type".to_string(),
            // 列序 = sqlsmith SELECT 顺序（case 名字表达式打头，pqxx 按位置取值）
            RecordBatch::try_from_iter(vec![
                ("typname", utf8_col(typ_names)),
                ("oid", i64_col(typ_oids)),
                ("typdelim", utf8_const(",", total)),
                ("typrelid", i64_col(typ_relids)),
                ("typelem", i64_const(0, total)),
                ("typarray", i64_const(0, total)),
                ("typtype", utf8_col(typ_types)),
            ])
            .expect("pg_type 构造"),
        );

        // ── pg_class（用户表）+ 列收集 ──
        // 内部表（__ 前缀元数据表）不进目录：sqlsmith 拿到会生成引用内部表
        // 的查询，全部 schema error 噪音（2026-09-17 对打实测）
        let mut rel_names: Vec<String> = Vec::new();
        let mut rel_oids: Vec<i64> = Vec::new();
        // 列目录扁平行：(relname, attname, atttypid, attnum, data_type, is_nullable)
        let mut attr_rows: Vec<(String, String, i64, i64, &'static str, bool)> = Vec::new();
        for entry in entity_graph.iter() {
            if entry.key().starts_with("__") {
                continue;
            }
            let rel_oid = next_oid();
            rel_names.push(entry.key().clone());
            rel_oids.push(rel_oid);
            for (idx, field) in entry.value().fields.iter().enumerate() {
                attr_rows.push((
                    entry.key().clone(),
                    field.name.to_string(),
                    field_type_oid(&field.field_type),
                    (idx + 1) as i64,
                    field_type_name(&field.field_type),
                    field.nullable,
                ));
            }
        }
        let n_rel = rel_oids.len();
        let name_to_oid: HashMap<String, i64> = rel_names
            .iter()
            .cloned()
            .zip(rel_oids.iter().copied())
            .collect();
        let oid_of = |name: &str| -> i64 { name_to_oid.get(name).copied().unwrap_or(0) };
        tables.insert(
            "pg_catalog.pg_class".to_string(),
            RecordBatch::try_from_iter(vec![
                ("oid", i64_col(rel_oids)),
                ("relname", utf8_col(rel_names.clone())),
                ("relnamespace", i64_const(2200, n_rel)),
                ("relkind", utf8_const("r", n_rel)),
            ])
            .expect("pg_class 构造"),
        );
        tables.insert(
            "pg_catalog.pg_attribute".to_string(),
            // 列序 = sqlsmith 查询序（attname, atttypid 打头）
            RecordBatch::try_from_iter(vec![
                ("attname", utf8_col(attr_rows.iter().map(|r| r.1.clone()))),
                ("atttypid", i64_col(attr_rows.iter().map(|r| r.2))),
                ("attrelid", i64_col(attr_rows.iter().map(|r| oid_of(&r.0)))),
                ("attnum", i64_col(attr_rows.iter().map(|r| r.3))),
                ("attisdropped", utf8_const("f", attr_rows.len())),
            ])
            .expect("pg_attribute 构造"),
        );
        tables.insert(
            "information_schema.tables".to_string(),
            RecordBatch::try_from_iter(vec![
                ("table_name", utf8_col(rel_names)),
                ("table_schema", utf8_const("public", n_rel)),
                ("is_insertable_into", utf8_const("YES", n_rel)),
                ("table_type", utf8_const("BASE TABLE", n_rel)),
            ])
            .expect("information_schema.tables 构造"),
        );
        tables.insert(
            "information_schema.columns".to_string(),
            RecordBatch::try_from_iter(vec![
                ("table_name", utf8_col(attr_rows.iter().map(|r| r.0.clone()))),
                ("table_schema", utf8_const("public", attr_rows.len())),
                ("column_name", utf8_col(attr_rows.iter().map(|r| r.1.clone()))),
                ("data_type", utf8_col(attr_rows.iter().map(|r| r.4.to_string()))),
                ("ordinal_position", i64_col(attr_rows.iter().map(|r| r.3))),
                (
                    "is_nullable",
                    utf8_col(
                        attr_rows
                            .iter()
                            .map(|r| if r.5 { "YES" } else { "NO" }.to_string()),
                    ),
                ),
            ])
            .expect("information_schema.columns 构造"),
        );

        // ── pg_operator（sqlsmith: where 0 not in (oprresult,oprright,oprleft)）──
        let ops: Vec<(&str, i64, i64, i64)> = vec![
            ("=", 20, 20, 16),
            ("=", 21, 21, 16),
            ("=", 23, 23, 16),
            ("=", 25, 25, 16),
            ("=", 700, 700, 16),
            ("=", 701, 701, 16),
            ("=", 1700, 1700, 16),
            ("<>", 20, 20, 16),
            ("<>", 23, 23, 16),
            ("<>", 25, 25, 16),
            ("<", 20, 20, 16),
            ("<", 23, 23, 16),
            ("<", 25, 25, 16),
            (">", 20, 20, 16),
            (">", 23, 23, 16),
            (">", 25, 25, 16),
            ("<=", 20, 20, 16),
            ("<=", 23, 23, 16),
            (">=", 20, 20, 16),
            (">=", 23, 23, 16),
            ("+", 20, 20, 20),
            ("+", 23, 23, 23),
            ("-", 20, 20, 20),
            ("-", 23, 23, 23),
            ("*", 20, 20, 20),
            ("*", 23, 23, 23),
            ("/", 20, 20, 20),
            ("/", 23, 23, 23),
            ("%", 20, 20, 20),
            ("%", 23, 23, 23),
            ("||", 25, 25, 25),
        ];
        tables.insert(
            "pg_catalog.pg_operator".to_string(),
            RecordBatch::try_from_iter(vec![
                ("oprname", utf8_col(ops.iter().map(|o| o.0.to_string()))),
                ("oprleft", i64_col(ops.iter().map(|o| o.1))),
                ("oprright", i64_col(ops.iter().map(|o| o.2))),
                ("oprresult", i64_col(ops.iter().map(|o| o.3))),
            ])
            .expect("pg_operator 构造"),
        );

        // ── pg_proc（sqlsmith 拉 routines/aggregates/参数；v1 静态常用集）──
        // (proname, prorettype_oid, prokind, proargtypes-oid 空格列表)
        // prokind: f=普通函数 a=聚合 w=窗口 p=过程
        let procs: Vec<(&str, i64, char, &str)> = vec![
            ("count", 20, 'a', ""),
            ("sum", 20, 'a', "20"),
            ("sum", 701, 'a', "701"),
            ("avg", 1700, 'a', "20"),
            ("min", 20, 'a', "20"),
            ("max", 20, 'a', "20"),
            ("min", 25, 'a', "25"),
            ("max", 25, 'a', "25"),
            ("length", 23, 'f', "25"),
            ("upper", 25, 'f', "25"),
            ("lower", 25, 'f', "25"),
            ("btrim", 25, 'f', "25 25"),
            ("substring", 25, 'f', "25 23 23"),
            ("replace", 25, 'f', "25 25 25"),
            ("abs", 20, 'f', "20"),
            ("abs", 1700, 'f', "1700"),
            ("coalesce", 25, 'f', "25"),
            ("now", 1114, 'f', ""),
        ];
        let n_proc = procs.len();
        tables.insert(
            "pg_catalog.pg_proc".to_string(),
            // 列序 = sqlsmith SELECT 顺序（nspname 子查询打头, proname 收尾）
            RecordBatch::try_from_iter(vec![
                ("pronamespace", utf8_const("pg_catalog", n_proc)),
                ("oid", i64_col(procs.iter().map(|_| next_oid()))),
                ("prorettype", i64_col(procs.iter().map(|p| p.1))),
                ("proname", utf8_col(procs.iter().map(|p| p.0.to_string()))),
                ("prokind", utf8_col(procs.iter().map(|p| p.2.to_string()))),
                ("proretset", utf8_const("f", n_proc)),
                (
                    "proargtypes",
                    // OID 空格列表 → PG 数组字面量（unnest 兼容由网关层保证）
                    utf8_col(procs.iter().map(|p| {
                        if p.3.is_empty() {
                            "{}".to_string()
                        } else {
                            format!("{{{}}}", p.3.replace(' ', ","))
                        }
                    })),
                ),
            ])
            .expect("pg_proc 构造"),
        );

        Self { tables }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_graph() -> DashMap<String, EntityDef> {
        DashMap::new()
    }

    #[test]
    fn catalog_tables_present() {
        let snap = PgCatalogSnapshot::build(&empty_graph());
        for name in [
            "pg_catalog.pg_type",
            "pg_catalog.pg_namespace",
            "pg_catalog.pg_class",
            "pg_catalog.pg_attribute",
            "pg_catalog.pg_operator",
            "pg_catalog.pg_proc",
            "information_schema.tables",
            "information_schema.columns",
        ] {
            assert!(snap.tables.contains_key(name), "缺目录表 {name}");
        }
    }

    #[test]
    fn base_types_have_official_oids() {
        let snap = PgCatalogSnapshot::build(&empty_graph());
        let batch = &snap.tables["pg_catalog.pg_type"];
        let names = batch
            .column_by_name("typname")
            .unwrap()
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap();
        let idx = names
            .iter()
            .position(|v| v == Some("bool"))
            .expect("bool 必在类型目录");
        let oids = batch
            .column_by_name("oid")
            .unwrap()
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap();
        assert_eq!(oids.value(idx), OID_BOOL);
        assert!(names.iter().any(|v| v == Some("int4")));
        assert!(names.iter().any(|v| v == Some("anyarray")));
    }

    #[test]
    fn user_tables_appear_in_catalog() {
        use pks_datafusion::entity::FieldDef;
        let graph = DashMap::new();
        graph.insert(
            "smith_t1".to_string(),
            EntityDef {
                table_name: "smith_t1".into(),
                fields: vec![FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                }],
                ..Default::default()
            },
        );
        let snap = PgCatalogSnapshot::build(&graph);
        let batch = &snap.tables["information_schema.tables"];
        let names = batch
            .column_by_name("table_name")
            .unwrap()
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap();
        assert!(names.iter().any(|v| v == Some("smith_t1")));
    }
}
