//! copy_arrow_e2e_tests（自 context.rs 内联块外置，内容 1:1）。

#![cfg(all(test, feature = "sql-compat"))]

use crate::context::PksSessionContext;
use crate::engine::PksDbBuilder;
use crate::entity::{EntityDef, FieldDef, FieldType};

/// 两列表（id I64 主键 + name String）——最小但覆盖数值/字符串两种类型。
fn person_entity(table: &str) -> EntityDef {
    EntityDef {
        table_name: table.into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// SELECT COUNT(*) 首列 Int64 读值（copy_engine::count_source_rows 同款口径）。
async fn count_rows(ctx: &PksSessionContext, table: &str) -> i64 {
    let batches = ctx
        .sql(&format!("SELECT COUNT(*) FROM {table}"))
        .await
        .expect("count query");
    for b in &batches {
        if b.num_rows() == 0 {
            continue;
        }
        if let Some(arr) = b
            .column(0)
            .as_any()
            .downcast_ref::<datafusion::arrow::array::Int64Array>()
        {
            return arr.value(0);
        }
    }
    panic!("COUNT(*) returned no Int64 value for {table}");
}

#[tokio::test]
async fn copy_arrow_roundtrip() {
    let db = PksDbBuilder::memory().build().expect("memory db build");
    db.create_table(person_entity("e2e_arrow_src")).expect("create src");
    db.create_table(person_entity("e2e_arrow_dst")).expect("create dst");
    let ctx = PksSessionContext::new(&db);

    // 1. 源表写入 3 行（SQL INSERT 走 pks_provider::insert_into 落存储）
    ctx.sql("INSERT INTO e2e_arrow_src (id, name) VALUES (1, 'alice'), (2, 'bob'), (3, 'carol')")
        .await
        .expect("insert src rows");
    assert_eq!(count_rows(&ctx, "e2e_arrow_src").await, 3);

    // 2. COPY TO Arrow（方言重写 → STORED AS ARROW → DF ArrowFormat 写 IPC）
    let tmp = tempfile::TempDir::new().expect("tempdir");
    let arrow_path = tmp.path().join("roundtrip.arrow");
    // ListingTableUrl 解析口径用正斜杠（Windows 反斜杠路径会被当相对 URL）
    let path_str = arrow_path.to_string_lossy().replace('\\', "/");
    ctx.sql(&format!(
        "COPY e2e_arrow_src TO '{path_str}' (FORMAT ARROW)"
    ))
    .await
    .expect("COPY TO arrow");
    assert!(arrow_path.exists(), "arrow file should exist: {path_str}");
    assert!(
        std::fs::metadata(&arrow_path).map(|m| m.len() > 0).unwrap_or(false),
        "arrow file should be non-empty"
    );

    // 3. COPY FROM Arrow（方言重写 → INSERT INTO dst SELECT * FROM read_arrow(..)）
    ctx.sql(&format!(
        "COPY e2e_arrow_dst FROM '{path_str}' (FORMAT ARROW)"
    ))
    .await
    .expect("COPY FROM arrow");
    assert_eq!(count_rows(&ctx, "e2e_arrow_dst").await, 3, "dst rows");

    // 4. 内容校验：ORDER BY id 后逐行比对（导出/导入往返不丢不改）
    let batches = ctx
        .sql("SELECT id, name FROM e2e_arrow_dst ORDER BY id")
        .await
        .expect("select dst");
    use datafusion::arrow::array::{Int64Array, StringArray};
    let mut got: Vec<(i64, String)> = Vec::new();
    for b in &batches {
        let ids = b.column(0).as_any().downcast_ref::<Int64Array>().unwrap();
        let names = b.column(1).as_any().downcast_ref::<StringArray>().unwrap();
        for i in 0..b.num_rows() {
            got.push((ids.value(i), names.value(i).to_string()));
        }
    }
    assert_eq!(
        got,
        vec![
            (1, "alice".to_string()),
            (2, "bob".to_string()),
            (3, "carol".to_string()),
        ],
        "roundtrip content mismatch"
    );
}

/// COPY TO/FROM JSON/NDJSON 往返。NDJSON schema 推断：每行独立解析，
/// 类型推断可能全变 string（NDJSON 固有特性，非 bug）——往返只校验行数。
#[tokio::test]
async fn copy_json_roundtrip() {
    let db = PksDbBuilder::memory().build().expect("memory db build");
    db.create_table(person_entity("e2e_json_src")).expect("create src");
    db.create_table(person_entity("e2e_json_dst")).expect("create dst");
    let ctx = PksSessionContext::new(&db);

    ctx.sql("INSERT INTO e2e_json_src (id, name) VALUES (1, 'alice'), (2, 'bob')")
        .await
        .expect("insert src rows");

    let tmp = tempfile::TempDir::new().expect("tempdir");
    let json = tmp.path().join("rt.json");
    let path_str = json.to_string_lossy().replace('\\', "/");
    // COPY TO（DF 原生 STORED AS JSON，NDJSON 行分隔）
    ctx.sql(&format!(
        "COPY e2e_json_src TO '{path_str}' (FORMAT JSON)"
    ))
    .await
    .expect("COPY TO json");
    assert!(json.exists(), "json file written");

    // COPY FROM（重写为 INSERT INTO .. read_json(..)）
    ctx.sql(&format!(
        "COPY e2e_json_dst FROM '{path_str}' (FORMAT JSON)"
    ))
    .await
    .expect("COPY FROM json");
    // NDJSON 推断全 string，但仍能读回 2 行
    assert_eq!(count_rows(&ctx, "e2e_json_dst").await, 2, "json roundtrip rows");

    // .ndjson 别名（UDTF filter 已对齐）
    let json2 = tmp.path().join("alias.ndjson");
    let path2 = json2.to_string_lossy().replace('\\', "/");
    ctx.sql(&format!(
        "COPY e2e_json_src TO '{path2}' (FORMAT JSON)"
    ))
    .await
    .expect("COPY TO .ndjson");
    db.create_table(person_entity("e2e_json_dst2")).expect("create dst2");
    ctx.sql(&format!("COPY e2e_json_dst2 FROM '{path2}'"))
        .await
        .expect("COPY FROM .ndjson (ext-inferred)");
    assert_eq!(count_rows(&ctx, "e2e_json_dst2").await, 2, "ndjson alias rows");
}

/// COPY TO/FROM parquet 往返（UDTF read_parquet 与 DF 原生 COPY TO 对称）。
#[tokio::test]
async fn copy_parquet_roundtrip() {
    let db = PksDbBuilder::memory().build().expect("memory db build");
    db.create_table(person_entity("e2e_pq_src")).expect("create src");
    db.create_table(person_entity("e2e_pq_dst")).expect("create dst");
    let ctx = PksSessionContext::new(&db);

    ctx.sql("INSERT INTO e2e_pq_src (id, name) VALUES (1, 'alice'), (2, 'bob')")
        .await
        .expect("insert src rows");

    let tmp = tempfile::TempDir::new().expect("tempdir");
    let pq = tmp.path().join("rt.parquet");
    let path_str = pq.to_string_lossy().replace('\\', "/");
    // COPY TO（DF 原生 STORED AS PARQUET，重写器转写 FORMAT 形态）
    ctx.sql(&format!(
        "COPY e2e_pq_src TO '{path_str}' (FORMAT PARQUET)"
    ))
    .await
    .expect("COPY TO parquet");
    assert!(pq.exists(), "parquet file written");

    // COPY FROM（重写为 INSERT INTO .. read_parquet(..)）
    ctx.sql(&format!(
        "COPY e2e_pq_dst FROM '{path_str}' (FORMAT PARQUET)"
    ))
    .await
    .expect("COPY FROM parquet");
    assert_eq!(count_rows(&ctx, "e2e_pq_dst").await, 2, "pq roundtrip rows");

    // .pq 别名（UDTF filter 已对齐，detect_format_from_path 接受）
    let pq2 = tmp.path().join("alias.pq");
    let path2 = pq2.to_string_lossy().replace('\\', "/");
    ctx.sql(&format!(
        "COPY e2e_pq_src TO '{path2}' (FORMAT PARQUET)"
    ))
    .await
    .expect("COPY TO .pq");
    db.create_table(person_entity("e2e_pq_dst2")).expect("create dst2");
    ctx.sql(&format!("COPY e2e_pq_dst2 FROM '{path2}'"))
        .await
        .expect("COPY FROM .pq (ext-inferred)");
    assert_eq!(count_rows(&ctx, "e2e_pq_dst2").await, 2, "pq alias rows");
}

/// COPY FROM .feather——UDTF 默认 file_extension=".arrow" 可能过滤掉
/// .feather 文件（ListingTableUrl::list_prefixed_files 对单文件也做
/// ends_with 过滤）。此测试钉住该行为的真实结果。
#[tokio::test]
async fn copy_from_feather_extension_alias() {
    let db = PksDbBuilder::memory().build().expect("memory db build");
    db.create_table(person_entity("e2e_fth_src")).expect("create src");
    db.create_table(person_entity("e2e_fth_dst")).expect("create dst");
    let ctx = PksSessionContext::new(&db);

    ctx.sql("INSERT INTO e2e_fth_src (id, name) VALUES (7, 'grace')")
        .await
        .expect("insert row");
    let tmp = tempfile::TempDir::new().expect("tempdir");
    let fth = tmp.path().join("cycle.feather");
    let path_str = fth.to_string_lossy().replace('\\', "/");
    // 先用显式 FORMAT ARROW 导出 .feather（写入侧不看扩展名）
    ctx.sql(&format!(
        "COPY e2e_fth_src TO '{path_str}' (FORMAT ARROW)"
    ))
    .await
    .expect("COPY TO feather");
    assert!(fth.exists(), "feather file written");
    // 读回：.feather 扩展名 + FORMAT ARROW
    ctx.sql(&format!(
        "COPY e2e_fth_dst FROM '{path_str}' (FORMAT ARROW)"
    ))
    .await
    .expect("COPY FROM feather should read");
    assert_eq!(count_rows(&ctx, "e2e_fth_dst").await, 1, "feather roundtrip rows");
}

/// COPY TO 的 .feather 扩展名别名（Feather v2 = Arrow IPC）推断分支。
#[tokio::test]
async fn copy_to_feather_extension_alias() {
    let db = PksDbBuilder::memory().build().expect("memory db build");
    db.create_table(person_entity("e2e_feather_src")).expect("create src");
    let ctx = PksSessionContext::new(&db);

    ctx.sql("INSERT INTO e2e_feather_src (id, name) VALUES (10, 'dave')")
        .await
        .expect("insert row");
    let tmp = tempfile::TempDir::new().expect("tempdir");
    let feather_path = tmp.path().join("out.feather");
    let path_str = feather_path.to_string_lossy().replace('\\', "/");
    // WITH 选项块触发重写路径：无 FORMAT → .feather 扩展名推断 → STORED AS ARROW
    ctx.sql(&format!(
        "COPY e2e_feather_src TO '{path_str}' WITH (COMPRESSION zstd)"
    ))
    .await
    .expect("COPY TO feather (ext-inferred arrow)");
    assert!(feather_path.exists(), "feather file should exist: {path_str}");
}
