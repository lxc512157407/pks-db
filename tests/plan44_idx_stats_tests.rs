//! plan44 W1 集成测试：idx v2 统计节 → `PksScanExec::partition_statistics`
//! 的 Streaming 分支上报（null_count / distinct_count / Exact-Inexact 语义）。
//!
//! 链路：PaxStreamTableWriter（v2 idx）→ PaxBackend::open_path_lazy →
//! lazy_chunk_stream → PksScanExec::new_streaming → partition_statistics。
//!
//! 运行：cargo test --test plan44_idx_stats_tests --features sql-full -- --test-threads=2
#![cfg(feature = "sql-full")]

use datafusion::physical_plan::ExecutionPlan;
use pks_db::datafusion::arrow_conv::fields_to_schema;
use pks_db::datafusion::pks_scan_exec::PksScanExec;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::StorageBackend;
use pks_storage::pax_backend::utils::pax_stream::PaxStreamTableWriter;
use pks_storage::pax_backend::utils::CompressionAlgo;
use pks_storage::pax_backend::PaxBackend;
use serde_json::json;
use std::sync::Arc;

fn stats_entity() -> EntityDef {
    EntityDef {
        table_name: "stats_t".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "tag".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 3000 行、2 块：tag 列 i%3==0 为 null（1000 个），其余 "tag_{i%7}"（7 个不同值）。
/// 同时落 schemas/<table>.json（open_path 从 schemas 目录读实体定义，
/// 不写则表不进 lazy_sources，流式扫描不存在）。
fn materialize(dir: &std::path::Path) {
    let entity = stats_entity();
    let path = dir.join("stats_t.pax");
    let mut w =
        PaxStreamTableWriter::create(&path, &entity, 3000, CompressionAlgo::Zstd, true).unwrap();
    for i in 0..3000i64 {
        let tag = if i % 3 == 0 {
            serde_json::Value::Null
        } else {
            json!(format!("tag_{}", i % 7))
        };
        w.push_row(i, json!({ "id": i, "tag": tag })).unwrap();
    }
    w.finish().unwrap();
    // schema 注册（与 PaxBackend::save 同格式）
    let schemas_dir = dir.join("schemas");
    std::fs::create_dir_all(&schemas_dir).unwrap();
    std::fs::write(
        schemas_dir.join("stats_t.json"),
        serde_json::to_string_pretty(&entity).unwrap(),
    )
    .unwrap();
}

fn scan_for(db: &PaxBackend) -> Arc<PksScanExec> {
    let entity = stats_entity();
    let names: Vec<String> = entity.fields.iter().map(|f| f.name.clone()).collect();
    let fields: Vec<FieldDef> = entity.fields.clone();
    let schema = fields_to_schema(&fields);
    let (stream, _) = db
        .lazy_chunk_stream("stats_t", &names, &std::collections::HashMap::new())
        .unwrap()
        .expect("lazy 流应存在");
    Arc::new(PksScanExec::new_streaming(
        stream, fields, schema, Vec::new(),
    ))
}

/// v2 idx：null_count Exact=1000、distinct Inexact≥7、num_rows 正确。
/// （env 继承测试进程——CI 默认无 PKS_NULL_STATS，即默认开分支。）
#[test]
fn idx_v2_stats_reported_via_partition_statistics() {
    let dir = tempfile::tempdir().unwrap();
    materialize(dir.path());
    let db = PaxBackend::open_path_lazy(dir.path()).unwrap();

    let scan = scan_for(&db);
    let stats = scan.partition_statistics(None).unwrap();

    use datafusion::common::stats::Precision;
    assert_eq!(
        stats.num_rows,
        Precision::Inexact(3000),
        "Streaming 源行数 Inexact 3000"
    );
    let find = |name: &str| {
        stats
            .column_statistics
            .iter()
            .zip(scan.schema().fields().iter())
            .find(|(_, f)| f.name() == name)
            .map(|(cs, _)| cs.clone())
            .unwrap_or_else(|| panic!("列 {name} 应在统计中"))
    };
    let id_cs = find("id");
    assert_eq!(id_cs.null_count, Precision::Exact(0), "id 无 null");
    let tag_cs = find("tag");
    assert_eq!(
        tag_cs.null_count,
        Precision::Exact(1000),
        "tag null=1000（delta 空 → Exact）"
    );
    match tag_cs.distinct_count {
        Precision::Inexact(d) => assert!(d >= 7, "distinct 上界 {d} ≥ 7"),
        other => panic!("distinct 应为 Inexact，got {other:?}"),
    }
}

/// delta 注入（开库后插入一行）→ delta_free=false → null_count 降 Inexact。
#[test]
fn idx_v2_stats_degrade_to_inexact_with_delta() {
    let dir = tempfile::tempdir().unwrap();
    materialize(dir.path());
    let db = PaxBackend::open_path_lazy(dir.path()).unwrap();
    // 开库后写入 → 进 delta 层（buffer），stable 快照不含它
    db.insert(
        "stats_t",
        999_999,
        [
            ("id".to_string(), json!(999_999)),
            ("tag".to_string(), json!("late_row")),
        ]
        .into_iter()
        .collect(),
    )
    .unwrap();

    let scan = scan_for(&db);
    let stats = scan.partition_statistics(None).unwrap();
    use datafusion::common::stats::Precision;
    let tag_cs = stats
        .column_statistics
        .iter()
        .zip(scan.schema().fields().iter())
        .find(|(_, f)| f.name() == "tag")
        .map(|(cs, _)| cs.clone())
        .expect("tag 列应存在");
    match tag_cs.null_count {
        Precision::Inexact(n) => assert_eq!(n, 1000, "null 数值不变（delta 行无 null）"),
        other => panic!("delta 非空应降 Inexact，got {other:?}"),
    }
}

/// v1 idx（无统计节）：手工砍掉统计节 → 统计 Absent，扫描照常。
#[test]
fn idx_v1_stats_absent_streaming_scan_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    materialize(dir.path());
    // 统计节从基表末尾砍掉：3 块 × 28B + 12B 头 = 96B
    let idx_path = dir.path().join("stats_t.pax.idx");
    let full = std::fs::read(&idx_path).unwrap();
    std::fs::write(&idx_path, &full[..96]).unwrap();

    let db = PaxBackend::open_path_lazy(dir.path()).unwrap();
    let scan = scan_for(&db);
    let stats = scan.partition_statistics(None).unwrap();
    use datafusion::common::stats::Precision;
    for cs in &stats.column_statistics {
        assert_eq!(cs.null_count, Precision::Absent, "v1 无统计 → Absent");
    }
    // 扫描本身照常（行数统计仍来自 idx 基表）
    assert_eq!(stats.num_rows, Precision::Inexact(3000));
}
