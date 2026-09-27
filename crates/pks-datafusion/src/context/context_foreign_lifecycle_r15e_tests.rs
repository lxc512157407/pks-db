//! context_foreign_lifecycle_r15e_tests（自 context.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use crate::context::PksSessionContext;
use crate::engine::PksDbBuilder;
use crate::foreign_provider::{ExternalSourceKind, ForeignTableMeta};
use std::sync::Arc;

fn ctx() -> PksSessionContext {
    let db = PksDbBuilder::memory().build().expect("memory db");
    PksSessionContext::new(&db)
}

fn temp_csv(name: &str) -> String {
    let dir = std::env::temp_dir().join(format!("pks_r15e_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, "id,v\n1,a\n2,b\n").unwrap();
    p.to_string_lossy().to_string()
}

fn meta_csv(source_id: &str, path: &str) -> ForeignTableMeta {
    ForeignTableMeta {
        source_id: source_id.into(),
        source_table: path.into(),
        pks_table: source_id.into(),
        kind: Some(ExternalSourceKind::Csv { path: path.into() }),
        ..Default::default()
    }
}

// ── register_external_file：格式分派 + unsupported ──────────

#[tokio::test]
async fn register_external_file_unsupported_format_rejected() {
    let c = ctx();
    let err = c
        .register_external_file("t_x", "whatever.txt", "excel97")
        .await
        .expect_err("不支持格式必须 Configuration 错");
    assert!(
        err.to_string().contains("Unsupported file format"),
        "实际 {err}"
    );
}

#[tokio::test]
async fn register_external_file_all_four_formats() {
    let c = ctx();
    // CSV
    let csv = temp_csv("a.csv");
    c.register_external_file("ft_csv", &csv, "csv")
        .await
        .expect("csv 注册");
    assert!(c.is_foreign_table("ft_csv"), "注册后元数据在册");
    c.unregister_external("ft_csv").expect("注销");
    assert!(!c.is_foreign_table("ft_csv"), "注销后元数据移除");

    // JSON(ndjson)
    let dir = std::env::temp_dir().join(format!("pks_r15e_j_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let js = dir.join("a.json");
    std::fs::write(&js, "{\"x\":1}\n{\"x\":2}\n").unwrap();
    c.register_external_file("ft_json", js.to_str().unwrap(), "json")
        .await
        .expect("json 注册");
    assert!(c.is_foreign_table("ft_json"));

    // Arrow IPC
    let schema = Arc::new(datafusion::arrow::datatypes::Schema::new(vec![
        datafusion::arrow::datatypes::Field::new("x", datafusion::arrow::datatypes::DataType::Int64, false),
    ]));
    let batch = datafusion::arrow::record_batch::RecordBatch::try_new(
        Arc::clone(&schema),
        vec![Arc::new(datafusion::arrow::array::Int64Array::from(vec![1]))],
    )
    .unwrap();
    let ar = dir.join("a.arrow");
    let file = std::fs::File::create(&ar).unwrap();
    let mut w = datafusion::arrow::ipc::writer::FileWriter::try_new(file, schema.as_ref()).unwrap();
    w.write(&batch).unwrap();
    w.finish().unwrap();
    c.register_external_file("ft_arrow", ar.to_str().unwrap(), "arrow")
        .await
        .expect("arrow 注册");
    assert!(c.is_foreign_table("ft_arrow"));

    // ForeignTableProvider 包装句柄可取
    assert!(c.get_foreign_provider("ft_arrow").is_some());
    assert!(c.get_foreign_provider("ft_never").is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

// ── register_from_meta：分派矩阵（CSV + 骨架 DB 型 + None 兜底）──

#[tokio::test]
async fn register_from_meta_dispatches_csv_and_skeletons() {
    let c = ctx();
    let csv = temp_csv("m.csv");

    // CSV 分支：真注册
    c.register_from_meta(&meta_csv("m_csv", &csv))
        .await
        .expect("csv meta 注册");
    assert!(c.is_foreign_table("m_csv"));

    // Postgres 骨架：只记录元数据不触网（外部 crate 未接）
    let pg = ForeignTableMeta {
        source_id: "m_pg".into(),
        source_table: "public.orders".into(),
        pks_table: "m_pg".into(),
        kind: Some(ExternalSourceKind::Postgres {
            conn_str: "postgres://127.0.0.1:1/db".into(),
            schema: "public".into(),
            table: "orders".into(),
        }),
        ..Default::default()
    };
    c.register_from_meta(&pg).await.expect("pg 骨架注册");
    assert!(c.is_foreign_table("m_pg"), "骨架只进元数据表");

    // None 兜底：当 csv 文件路径处理（source_table 即路径）
    let none_meta = ForeignTableMeta {
        source_id: "m_none".into(),
        source_table: csv.clone(),
        pks_table: "m_none".into(),
        kind: None,
        ..Default::default()
    };
    c.register_from_meta(&none_meta).await.expect("None 兜底按 csv");
    assert!(c.is_foreign_table("m_none"));

    // 元数据查询面
    let listed = c.list_foreign_tables();
    assert!(listed.len() >= 3, "list 覆盖全部注册");
    assert!(c.get_foreign_table_meta("m_pg").is_some());
}

// ── update_external：本地化状态跨配置更新保留 ────────────────

#[tokio::test]
async fn update_external_preserves_localization_state() {
    let c = ctx();
    let csv = temp_csv("u.csv");
    c.register_from_meta(&meta_csv("u_src", &csv))
        .await
        .expect("初始注册");

    // 手工推进本地化状态（模拟 copy 完成）
    if let Some(h) = c.get_foreign_table_meta("u_src") {
        let mut m = h.write().unwrap();
        m.localized = true;
        m.rows_copied = 100;
        m.row_count = 100;
    }

    // 更新配置：同路径换名注册（Csv → Csv 的新 meta）
    c.update_external(
        "u_src",
        ExternalSourceKind::Csv { path: csv.clone() },
    )
    .await
    .expect("更新");
    let h = c.get_foreign_table_meta("u_src").expect("更新后在册");
    let m = h.read().unwrap();
    assert!(m.localized, "localized 标志跨更新保留");
    assert_eq!(m.rows_copied, 100, "rows_copied 保留");
    assert_eq!(m.row_count, 100);
}

// ── infer_external_schema / test_external_connection ────────

#[tokio::test]
async fn infer_external_schema_via_limit_zero() {
    let c = ctx();
    let csv = temp_csv("i.csv");
    c.register_from_meta(&meta_csv("i_src", &csv))
        .await
        .expect("注册");
    let schema = c
        .infer_external_schema("i_src")
        .await
        .expect("LIMIT 0 推断");
    assert_eq!(schema.field(0).name(), "id");
    assert_eq!(schema.field(1).name(), "v");
}

#[tokio::test]
async fn test_external_connection_file_kinds() {
    let c = ctx();
    let csv = temp_csv("t.csv");

    // 存在的 CSV → ok + 类型信息
    let (ok, msg) = c
        .test_external_connection(&ExternalSourceKind::Csv { path: csv.clone() })
        .await;
    assert!(ok, "{msg}");
    assert!(msg.contains("CSV") && msg.contains("bytes"), "{msg}");

    // 不存在的路径 → 不 ok
    let (ok2, msg2) = c
        .test_external_connection(&ExternalSourceKind::Csv {
            path: std::env::temp_dir()
                .join(format!("pks_r15e_ghost_{}.csv", std::process::id()))
                .to_string_lossy()
                .to_string(),
        })
        .await;
    assert!(!ok2, "{msg2}");
    assert!(msg2.contains("unreachable"), "{msg2}");

    // SQLite 存在性分支（不触网，只查文件）
    let (ok3, msg3) = c
        .test_external_connection(&ExternalSourceKind::Sqlite {
            path: csv.clone(),
            table: "t".into(),
        })
        .await;
    assert!(ok3, "{msg3}");
    assert!(msg3.contains("SQLite"), "{msg3}");
}

// ── 四轮补测：register_table / new_with_runtime ────────────────

#[test]
fn register_table_idempotent_and_queryable() {
    use crate::entity::{EntityDef, FieldDef, FieldType};
    let db = PksDbBuilder::memory().build().expect("memory db");
    let c = ctx();
    let entity = Arc::new(EntityDef {
        table_name: "reg_t".into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
        ],
        ..Default::default()
    });
    // 首次注册 + 幂等重注册（table_exist 分支）
    c.register_table("reg_t", Arc::clone(&entity)).expect("首次注册");
    c.register_table("reg_t", entity).expect("重复注册幂等");
    // 注册后 catalog 可见
    assert!(
        c.session_context().table_exist("reg_t").unwrap(),
        "注册表应在 catalog 中"
    );
    let _ = db;
}

#[test]
fn new_with_runtime_builds_functional_context() {
    use datafusion::execution::runtime_env::RuntimeEnv;
    let db = PksDbBuilder::memory().build().expect("memory db");
    let rt = Arc::new(RuntimeEnv::default());
    let c = PksSessionContext::new_with_runtime(&db, rt);
    // 自定义 runtime 通道构造的上下文 SQL 可用
    assert!(c.session_context().table_exist("__nope__").is_ok(), "session 可响应查询");
}
