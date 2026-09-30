//! b49_cluster_cap_tests（自 pax_stream.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use super::*;
use pks_common::entity::{EntityDef, FieldDef, FieldType};

fn cluster_entity() -> EntityDef {
    EntityDef {
        table_name: "b49_cap".into(),
        cluster_by: Some("v".into()),
        fields: vec![
            FieldDef {
                name: "pk".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "v".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

#[serial_test::serial]
#[test]
fn cluster_buffer_cap_rejects_overflow() {
    // unsafe 论证：#[serial] 保证无并行测试线程；产品代码只在 OnceLock
    // 初始化时读 env，本测试是首次触发（无固化竞态）
    unsafe { std::env::set_var("PKS_CLUSTER_BUFFER_MAX_ROWS", "2") };
    let dir = std::env::temp_dir().join("b49_cluster_cap");
    std::fs::create_dir_all(&dir).unwrap();
    let pax_path = dir.join("cap.pax");
    let entity = cluster_entity();
    let mut w =
        PaxStreamTableWriter::create(&pax_path, &entity, 8, CompressionAlgo::Lz4, false).unwrap();
    let row = |k: i64| serde_json::json!({"pk": k, "v": k});
    w.push_row(1, row(1)).unwrap();
    w.push_row(2, row(2)).unwrap();
    let r3 = w.push_row(3, row(3));
    let err = r3.expect_err("第 3 行超 cap=2 必须报错（BATCH-49 防御）");
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    assert!(
        err.to_string().contains("cap") || err.to_string().contains("上限"),
        "错误须指明上限语义与可调 env: {err}"
    );
    unsafe { std::env::remove_var("PKS_CLUSTER_BUFFER_MAX_ROWS") };
    drop(w);
    let _ = std::fs::remove_file(&pax_path);
    let _ = std::fs::remove_file(pax_path.with_extension("pax.idx"));
}
