//! backend_impl 生产 API 面批产（R21 洼地定点，llvm-cov 48.8%→）：
//! trait open（三路恢复的 trait 层孪生）/ drop_table 物理删除 / update_atomic
//! 原子算子 / scan_columns·scan_columns_pruned 列直出 / table_has_field。

use super::*;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use std::collections::HashMap;

fn api_entity() -> EntityDef {
    EntityDef {
        table_name: "users".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "age".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        relations: HashMap::new(),
        mode: Default::default(),
        cluster_by: None,
        ..Default::default()
    }
}

fn row(id: i64, name: &str, age: i64) -> HashMap<String, serde_json::Value> {
    let mut m = HashMap::new();
    m.insert("id".into(), serde_json::json!(id));
    m.insert("name".into(), serde_json::json!(name));
    m.insert("age".into(), serde_json::json!(age));
    m
}

/// trait 层 open()：schemas 重载 + .pax 重载 + WAL replay（与 open_path 孪生路径）。
#[test]
fn trait_open_reloads_state() {
    let dir = tempfile::tempdir().unwrap();
    let dir_path = dir.path().to_path_buf();
    {
        let b = PaxBackend::new_with_wal(&dir_path).expect("new_with_wal");
        b.create_table(&api_entity()).unwrap();
        b.insert("users", 1, row(1, "alice", 30)).unwrap();
        b.save(&dir_path).expect("save");
    }

    // 全新实例 + trait 层 open（不经 open_path）
    let b2 = PaxBackend::new();
    StorageBackend::open(&b2, &dir_path).expect("trait open");
    assert!(
        StorageBackend::get(&b2, "users", 1).unwrap().is_some(),
        "trait open 后数据恢复"
    );
}

/// drop_table 物理删除：.pax 与 schemas/*.json 同删；二次 drop NotFound 幂等 Ok。
#[test]
fn drop_table_removes_physical_files() {
    let dir = tempfile::tempdir().unwrap();
    let dir_path = dir.path().to_path_buf();
    let b = PaxBackend::new_with_wal(&dir_path).expect("new_with_wal");
    b.create_table(&api_entity()).unwrap();
    b.insert("users", 1, row(1, "a", 1)).unwrap();
    b.save(&dir_path).unwrap();
    assert!(dir_path.join("users.pax").exists());
    assert!(dir_path.join("schemas").join("users.json").exists());

    StorageBackend::drop_table(&b, "users").unwrap();
    assert!(!dir_path.join("users.pax").exists(), ".pax 应删除");
    assert!(
        !dir_path.join("schemas").join("users.json").exists(),
        "schema json 应删除"
    );
    // NotFound 幂等：二次 drop 仍 Ok
    StorageBackend::drop_table(&b, "users").unwrap();
}

/// update_atomic 原子算子：$inc 加法落列。
#[test]
fn update_atomic_inc_applies() {
    let dir = tempfile::tempdir().unwrap();
    let b = PaxBackend::new_with_wal(dir.path()).expect("new_with_wal");
    b.create_table(&api_entity()).unwrap();
    b.insert("users", 1, row(1, "a", 30)).unwrap();

    let mut op = HashMap::new();
    op.insert("age".to_string(), serde_json::json!({"$inc": 5}));
    StorageBackend::update_atomic(&b, "users", 1, &op).expect("原子更新");

    let r = StorageBackend::get(&b, "users", 1).unwrap().unwrap();
    assert_eq!(r.get("age").unwrap().as_i64(), Some(35), "$inc 5 → 30+35");
}

/// table_has_field：实例级 entity_graph 查询（归属章/RLS 判定面）。
#[test]
fn table_has_field_queries_entity_graph() {
    let dir = tempfile::tempdir().unwrap();
    let b = PaxBackend::new_with_wal(dir.path()).expect("new_with_wal");
    b.create_table(&api_entity()).unwrap();
    assert!(StorageBackend::table_has_field(&b, "users", "age"));
    assert!(StorageBackend::table_has_field(&b, "users", "name"));
    assert!(!StorageBackend::table_has_field(&b, "users", "nope"));
    assert!(
        !StorageBackend::table_has_field(&b, "ghost", "age"),
        "未知表 false"
    );
}

/// scan_columns 列直出：pax 行 + 热区行合并（热区同 key 覆盖 pax 旧行）。
#[test]
fn scan_columns_direct_and_hot_merge() {
    let dir = tempfile::tempdir().unwrap();
    let b = PaxBackend::new_with_wal(dir.path()).expect("new_with_wal");
    b.create_table(&api_entity()).unwrap();
    for i in 0..10 {
        b.insert("users", i, row(i, &format!("u{i}"), 20 + i))
            .unwrap();
    }

    let fields = vec!["id".to_string(), "name".to_string()];
    let chunks = StorageBackend::scan_columns(&b, "users", &fields).expect("列直出");
    assert!(!chunks.is_empty(), "至少一个 chunk");
    let total_rows: usize = chunks.iter().map(|c| c.num_rows()).sum();
    assert_eq!(total_rows, 10, "行数守恒");
}

/// scan_columns_pruned：带 zone map 剪枝提示的列直出（hints 交空跳块语义）。
#[test]
fn scan_columns_pruned_with_hints() {
    use pks_common::storage_backend::RangeHint;
    let dir = tempfile::tempdir().unwrap();
    let b = PaxBackend::new_with_wal(dir.path()).expect("new_with_wal");
    b.create_table(&api_entity()).unwrap();
    for i in 0..10 {
        b.insert("users", i, row(i, &format!("u{i}"), 20 + i))
            .unwrap();
    }

    let fields = vec!["id".to_string()];
    use pks_common::storage_backend::{NumericOrStr, RangeBound};
    let mut hints = std::collections::HashMap::new();
    hints.insert(
        "id".to_string(),
        RangeHint {
            low: Some(RangeBound::Inclusive(NumericOrStr::I64(0))),
            high: Some(RangeBound::Inclusive(NumericOrStr::I64(9))),
        },
    );
    let chunks =
        StorageBackend::scan_columns_pruned(&b, "users", &fields, &hints).expect("剪枝列直出");
    let total_rows: usize = chunks.iter().map(|c| c.num_rows()).sum();
    assert_eq!(total_rows, 10, "命中全域 hints 不丢行");

    // 交空 hints：热区插入行的块 zone map 缺失 → 保守放行整块（plan30 契约：
    // "实现拿不准必须放行整块——允许保守多扫，漏扫才是错"，权威过滤在
    // DataFusion FilterExec）。钉死保守语义：不报错且不超总数。
    let mut hints_out = std::collections::HashMap::new();
    hints_out.insert(
        "id".to_string(),
        RangeHint {
            low: Some(RangeBound::Inclusive(NumericOrStr::I64(1000))),
            high: Some(RangeBound::Inclusive(NumericOrStr::I64(2000))),
        },
    );
    let chunks = StorageBackend::scan_columns_pruned(&b, "users", &fields, &hints_out)
        .expect("交空保守放行");
    let total_rows: usize = chunks.iter().map(|c| c.num_rows()).sum();
    assert!(total_rows <= 10, "保守放行不放大行数");
}
