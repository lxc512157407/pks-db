use super::*;



// ── validate_condition：注入防护矩阵 ──



#[test]

fn validate_condition_accepts_boolean_exprs() {

    for ok in [

        "1=1",

        "id > 10 AND name LIKE 'a%'",

        "status IN (1,2)",

        "true",

        "order_date >= '2024-01-01'",

    ] {

        assert!(validate_condition(ok).is_ok(), "{ok} 应放行");

    }

}



#[test]

fn validate_condition_rejects_semicolon_and_comments() {

    for bad in [

        "1=1; DROP TABLE t",

        "id=1 -- comment",

        "/* block */ 1=1",

        "1=1 */",

    ] {

        assert!(validate_condition(bad).is_err(), "{bad} 应拒");

    }

}



#[test]

fn validate_condition_rejects_ddl_dml_keywords() {

    for bad in [

        "1=1; insert into t",

        "update t set x=1",

        "delete from t",

        "drop table t",

        "create table t(x int)",

        "alter table t",

        "truncate table t",

        "grant all on t",

        "revoke all on t",

        "exec proc",

        "execute proc",

        "merge into t",

        "replace into t",

    ] {

        assert!(validate_condition(bad).is_err(), "{bad} 应拒");

    }

}



#[test]

fn validate_condition_keyword_inside_word_not_flagged() {

    // "updated_at" 含 "update" 但非独立词——按实现 contains("update ") 判定：

    // "updated_at " 不含 "update "（d 非空格）→ 放行。字段名误杀回归锚。

    assert!(validate_condition("updated_at > 1").is_ok(), "updated_at 不误杀");

    assert!(validate_condition("created_by = 1").is_ok(), "created_by 不误杀");

}



// ── quote_col ──



#[test]

fn quote_col_wraps_and_escapes_without_dot_split() {

    assert_eq!(quote_col("orders"), "\"orders\"");

    // 不按 . 拆分（列名 first.name 是整体）

    assert_eq!(quote_col("first.name"), "\"first.name\"");

    // 内嵌双引号转义

    assert_eq!(quote_col("we\"ird"), "\"we\"\"ird\"");

}



// ── compute_batch_crc ──



#[test]

fn batch_crc_deterministic_and_order_sensitive() {

    let row = |k: i64| (k, HashMap::from([("a".to_string(), serde_json::json!(k))]));

    let r1 = vec![row(1), row(2)];

    let r2 = vec![row(1), row(2)];

    assert_eq!(compute_batch_crc(&r1), compute_batch_crc(&r2), "同数据同 CRC");

    // 字段序无关（内部按 key 排序）

    let r3 = vec![(

        1,

        HashMap::from([

            ("a".to_string(), serde_json::json!(1)),

            ("b".to_string(), serde_json::json!(2)),

        ]),

    )];

    let r4 = vec![(

        1,

        HashMap::from([

            ("b".to_string(), serde_json::json!(2)),

            ("a".to_string(), serde_json::json!(1)),

        ]),

    )];

    assert_eq!(compute_batch_crc(&r3), compute_batch_crc(&r4), "字段序无关");

    // 行序不同 → 不同（key 先入哈希）

    let r5 = vec![row(2), row(1)];

    assert_ne!(compute_batch_crc(&r1), compute_batch_crc(&r5));

}



// ── build_entity_from_mappings ──



#[test]

fn entity_from_mappings_targets() {

    let direct = crate::datafusion::mapping_engine::TransformRule::Direct;

    let mappings = vec![

        crate::datafusion::mapping_engine::FieldMapping {

            source_field: "id".into(),

            target_field: "t_id".into(),

            source_type: "Int64".into(),

            target_type: FieldType::I64,

            transform: direct.clone(),

            risk: None,

        },

        crate::datafusion::mapping_engine::FieldMapping {

            source_field: "name".into(),

            target_field: "t_name".into(),

            source_type: "Utf8".into(),

            target_type: FieldType::String,

            transform: direct,

            risk: None,

        },

    ];

    let e = build_entity_from_mappings("dst", &mappings);

    assert_eq!(e.table_name, "dst");

    assert_eq!(e.fields.len(), 2);

    assert_eq!(e.fields[0].name, "t_id", "列名 = target_field");

    assert!(matches!(e.fields[0].field_type, FieldType::I64));

    assert!(!e.fields[0].primary_key, "映射建表保守无 PK");

    assert!(e.fields[0].nullable, "映射建表默认可空");

}



// ── record_batches_to_rows_map ──



#[test]

fn batches_to_rows_map_shape() {

    use datafusion::arrow::array::{Int64Array, StringArray};

    use datafusion::arrow::datatypes::{DataType, Field, Schema};

    let schema = Arc::new(Schema::new(vec![

        Field::new("a", DataType::Int64, false),

        Field::new("b", DataType::Utf8, true),

    ]));

    let batch = RecordBatch::try_new(

        schema,

        vec![

            Arc::new(Int64Array::from(vec![1, 2])),

            Arc::new(StringArray::from(vec![Some("x"), None])),

        ],

    )

    .unwrap();

    let rows = record_batches_to_rows_map(std::slice::from_ref(&batch));

    assert_eq!(rows.len(), 2);

    assert_eq!(rows[0]["a"], serde_json::json!(1));

    assert_eq!(rows[0]["b"], serde_json::json!("x"));

    assert_eq!(rows[1]["b"], serde_json::Value::Null, "null 保留");

}



// ── kind 序列化全前缀矩阵 ──



#[test]

fn legacy_prefixes_all_parse() {

    let pq = parse_external_source_kind("Parquet:/data/x.parquet");

    assert!(matches!(pq, ExternalSourceKind::Parquet { .. }));

    let js = parse_external_source_kind("JSON:/data/x.json");

    assert!(matches!(js, ExternalSourceKind::Json { .. }));

    let my = parse_external_source_kind("MySQL:db.orders");

    match my {

        ExternalSourceKind::MySql { schema, table, .. } => {

            assert_eq!((schema.as_str(), table.as_str()), ("db", "orders"));

        }

        other => panic!("{other:?}"),

    }

    let lite = parse_external_source_kind("SQLite:/db.sqlite:t1");

    assert!(matches!(lite, ExternalSourceKind::Sqlite { .. }));

    let generic = parse_external_source_kind("Generic:conn:string");

    assert!(matches!(generic, ExternalSourceKind::Generic { .. }));

    let ar = parse_external_source_kind("Arrow:/data/x.arrow");

    assert!(matches!(ar, ExternalSourceKind::Arrow { .. }));

}



#[test]

fn unknown_string_falls_back_generic() {

    let g = parse_external_source_kind("totally-unknown-format");

    match g {

        ExternalSourceKind::Generic { conn_str, table } => {

            assert_eq!(conn_str, "totally-unknown-format");

            assert_eq!(table, "unknown");

        }

        other => panic!("{other:?}"),

    }

}



#[test]

fn json_format_takes_priority_over_legacy() {

    // JSON 格式（含 conn_str）优先于 legacy 前缀解析

    let k = ExternalSourceKind::Postgres {

        conn_str: "secret".into(),

        schema: "s".into(),

        table: "t".into(),

    };

    let s = serde_json::to_string(&k).unwrap();

    assert!(s.starts_with('{'));

    let back = parse_external_source_kind(&s);

    match back {

        ExternalSourceKind::Postgres { conn_str, .. } => assert_eq!(conn_str, "secret"),

        other => panic!("{other:?}"),

    }

}



// ── __foreign_tables 持久化闭环（PksDb 内存库）──



fn db() -> PksDb {

    PksDb::open_memory().unwrap()

}



fn meta(source_id: &str) -> ForeignTableMeta {

    ForeignTableMeta {

        source_id: source_id.into(),

        source_table: format!("ext.{source_id}"),

        pks_table: format!("pks_{source_id}"),

        kind: Some(ExternalSourceKind::Csv { path: "/x.csv".into() }),

        localized: true,

        rows_copied: 42,

        row_count: 42,

        last_query_at: None,

        last_copy_at: Some("2026-09-17T00:00:00Z".into()),

    }

}



#[test]

fn ensure_idempotent_and_persist_load_roundtrip() {

    let d = db();

    ensure_foreign_tables_table(&d).unwrap();

    ensure_foreign_tables_table(&d).unwrap(); // 二次幂等

    persist_foreign_table_meta(&d, &meta("src1")).unwrap();

    let loaded = load_foreign_tables(&d).unwrap();

    assert_eq!(loaded.len(), 1);

    let (id, m) = &loaded[0];

    assert_eq!(id, "src1");

    assert_eq!(m.pks_table, "pks_src1");

    assert!(m.localized);

    assert_eq!(m.rows_copied, 42);

    assert!(m.kind.is_some(), "kind JSON 序列化保留 conn_str");

}



#[test]

fn persist_same_source_id_overwrites() {

    let d = db();

    let mut m = meta("src1");

    persist_foreign_table_meta(&d, &m).unwrap();

    m.rows_copied = 100;

    persist_foreign_table_meta(&d, &m).unwrap(); // upsert 覆盖

    let loaded = load_foreign_tables(&d).unwrap();

    assert_eq!(loaded.len(), 1, "同 source_id 覆盖不新增行");

    assert_eq!(loaded[0].1.rows_copied, 100);

}



#[test]

fn anagram_source_ids_no_collision() {

    // 旧"字节求和" key 对 anagram 必碰撞——stable_str_key 修复回归锚

    let d = db();

    persist_foreign_table_meta(&d, &meta("ab")).unwrap();

    persist_foreign_table_meta(&d, &meta("ba")).unwrap();

    let loaded = load_foreign_tables(&d).unwrap();

    assert_eq!(loaded.len(), 2, "ab/ba 不得碰撞（SipHash 稳定键）");

}



#[test]

fn delete_returns_found_semantics() {

    let d = db();

    persist_foreign_table_meta(&d, &meta("src1")).unwrap();

    assert!(delete_foreign_table_meta(&d, "src1").unwrap(), "存在 → true");

    assert!(!delete_foreign_table_meta(&d, "src1").unwrap(), "再删 → false");

    assert!(load_foreign_tables(&d).unwrap().is_empty());

}



// ── copy 集成闭环（MemTable 外部源 → PKS 落库）──



fn copy_setup() -> (PksDb, PksSessionContext) {

    let d = PksDb::open_memory().unwrap();

    let ctx = PksSessionContext::new(&d);

    (d, ctx)

}



fn register_ext(ctx: &PksSessionContext, name: &str) {

    use datafusion::arrow::array::{Int64Array, StringArray};

    use datafusion::arrow::datatypes::{DataType, Field, Schema};

    use datafusion::datasource::MemTable;

    let schema = Arc::new(Schema::new(vec![

        Field::new("id", DataType::Int64, false),

        Field::new("name", DataType::Utf8, true),

    ]));

    let batch = RecordBatch::try_new(

        schema.clone(),

        vec![

            Arc::new(Int64Array::from(vec![1, 2, 3])),

            Arc::new(StringArray::from(vec![Some("a"), Some("b"), Some("c")])),

        ],

    )

    .unwrap();

    let mem = MemTable::try_new(schema, vec![vec![batch]]).unwrap();

    ctx.session_context()

        .register_table(name, Arc::new(mem))

        .unwrap();

}



#[tokio::test]

async fn copy_full_append_creates_and_lands_rows() {

    let (d, ctx) = copy_setup();

    register_ext(&ctx, "ext_src");

    let engine = CopyEngine::new(&d, &ctx);

    let stats = engine.copy("ext_src", "dst", "1=1", WriteMode::Append).await.unwrap();

    assert_eq!(stats.rows_copied, 3, "全量复制 3 行");

    assert_eq!(stats.rows_in_source, 3, "COUNT 源行数填充");

    assert_eq!(stats.key_range_min, Some(-3), "负主键区间下界");

    assert_eq!(stats.key_range_max, Some(-1), "负主键区间上界");

    // 落库验证

    let rows = d.storage().scan("dst").unwrap();

    assert_eq!(rows.len(), 3);

}



#[tokio::test]

async fn copy_where_condition_filters_rows() {

    let (d, ctx) = copy_setup();

    register_ext(&ctx, "ext_w");

    let engine = CopyEngine::new(&d, &ctx);

    let stats = engine

        .copy_where("ext_w", "dst_w", "id > 1")

        .await

        .unwrap();

    assert_eq!(stats.rows_copied, 2, "条件复制 id>1 → 2,3");

    assert_eq!(d.storage().scan("dst_w").unwrap().len(), 2);

    // 非全量复制不置 localized

    let loaded = load_foreign_tables(&d).unwrap();

    let m = loaded.iter().find(|(id, _)| id == "dst_w").map(|(_, m)| m);

    if let Some(m) = m {

        assert!(!m.localized, "条件复制不算全量本地化");

    }

}



#[tokio::test]

async fn copy_injection_condition_rejected() {

    let (d, ctx) = copy_setup();

    register_ext(&ctx, "ext_i");

    let engine = CopyEngine::new(&d, &ctx);

    let r = engine

        .copy("ext_i", "dst_i", "1=1; DROP TABLE t", WriteMode::Append)

        .await;

    assert!(r.is_err(), "注入 condition 拒绝");

}



#[tokio::test]

async fn copy_cancellable_immediate_cancel_writes_zero() {

    let (d, ctx) = copy_setup();

    register_ext(&ctx, "ext_c");

    let engine = CopyEngine::new(&d, &ctx);

    let always_cancel = || true;

    let stats = engine

        .copy_cancellable(

            "ext_c",

            "dst_c",

            "1=1",

            WriteMode::Append,

            0,

            &[],

            &|_| {},

            &always_cancel,

        )

        .await

        .unwrap();

    assert_eq!(stats.rows_copied, 0, "每批前取消 → 零写入");

}



#[tokio::test]

async fn copy_progress_callback_reports() {

    let (d, ctx) = copy_setup();

    register_ext(&ctx, "ext_p");

    let engine = CopyEngine::new(&d, &ctx);

    let progress = std::sync::atomic::AtomicI64::new(0);

    let stats = engine

        .copy_with_progress(

            "ext_p",

            "dst_p",

            "1=1",

            WriteMode::Append,

            &|p| progress.store(p, std::sync::atomic::Ordering::SeqCst),

        )

        .await

        .unwrap();

    assert_eq!(stats.rows_copied, 3);

    assert_eq!(

        progress.load(std::sync::atomic::Ordering::SeqCst),

        3,

        "进度回调最终值 = 总行数"

    );

}



#[tokio::test]

async fn copy_append_twice_doubles_rows() {

    let (d, ctx) = copy_setup();

    register_ext(&ctx, "ext_d");

    let engine = CopyEngine::new(&d, &ctx);

    engine.copy("ext_d", "dst_d", "1=1", WriteMode::Append).await.unwrap();

    engine.copy("ext_d", "dst_d", "1=1", WriteMode::Append).await.unwrap();

    assert_eq!(d.storage().scan("dst_d").unwrap().len(), 6, "Append 两次 = 6 行");

}



#[tokio::test]

async fn copy_overwrite_replaces_table() {

    let (d, ctx) = copy_setup();

    register_ext(&ctx, "ext_o");

    let engine = CopyEngine::new(&d, &ctx);

    engine.copy("ext_o", "dst_o", "1=1", WriteMode::Append).await.unwrap();

    assert_eq!(d.storage().scan("dst_o").unwrap().len(), 3);

    // Overwrite：drop + create + 3 行

    engine.copy("ext_o", "dst_o", "1=1", WriteMode::Overwrite).await.unwrap();

    assert_eq!(

        d.storage().scan("dst_o").unwrap().len(),

        3,

        "Overwrite 后行数 = 源（非 6）"

    );

}

