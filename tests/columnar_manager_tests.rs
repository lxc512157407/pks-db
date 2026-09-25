//! columnar_store::manager 覆盖率驱动集成测试
//!
//! 覆盖目标：`src/storage/columnar_store/manager.rs`
//!   - `ColumnarManager::new` / `Default`
//!   - `create_table(schema) -> &mut ColumnarTable`（entry().or_insert_with：同名不覆盖）
//!   - `get_table` / `get_table_mut`（Some / None 分支）
//!   - `list_tables() -> Vec<&str>`
//!
//! 维度：空管理器 / 创建+查询 / 同名 idempotency / 缺表 None / 多表列举 / proptest 不变量。
//! 对标铁律 16/17。

use proptest::prelude::*;

use pks_db::storage::columnar_store::{ColumnDef, ColumnType, ColumnarManager, ColumnarSchema};

/// 构造单列 Int64 schema
fn schema(name: &str) -> ColumnarSchema {
    ColumnarSchema {
        table_name: name.into(),
        columns: vec![ColumnDef {
            name: "id".into(),
            col_type: ColumnType::I64,
            nullable: false,
            dim: None,
        }],
    }
}

/// 构造指定列数的 schema（用于同名覆盖验证）
fn schema_with_col(name: &str, col_name: &str) -> ColumnarSchema {
    ColumnarSchema {
        table_name: name.into(),
        columns: vec![ColumnDef {
            name: col_name.into(),
            col_type: ColumnType::Str,
            nullable: true,
            dim: None,
        }],
    }
}

// ════════════════════════════════════════════════════════════════
// new / Default —— 空管理器
// ════════════════════════════════════════════════════════════════

/// new() 产生空管理器
#[test]
fn new_manager_has_no_tables() {
    let mgr = ColumnarManager::new();

    assert!(mgr.list_tables().is_empty());
    assert!(mgr.get_table("anything").is_none());
}

/// default() 等价于 new()
#[test]
fn default_equals_new() {
    let d = ColumnarManager::default();

    assert!(d.list_tables().is_empty());
}

// ════════════════════════════════════════════════════════════════
// create_table —— 创建与返回句柄
// ════════════════════════════════════════════════════════════════

/// create_table 返回可变句柄，schema 可访问
#[test]
fn create_table_returns_handle_with_schema() {
    let mut mgr = ColumnarManager::new();

    let handle = mgr.create_table(schema("users"));

    assert_eq!(handle.schema.table_name, "users");
    assert_eq!(handle.schema.columns.len(), 1);
}

/// create_table 后 get_table 返回 Some
#[test]
fn create_then_get_returns_some() {
    let mut mgr = ColumnarManager::new();
    mgr.create_table(schema("orders"));

    let got = mgr.get_table("orders");

    assert!(got.is_some());
    assert_eq!(got.unwrap().schema.table_name, "orders");
}

/// 同名 create_table 不覆盖既有表（entry().or_insert_with 语义）
#[test]
fn create_table_existing_name_keeps_original() {
    let mut mgr = ColumnarManager::new();

    // 第一次：列名 "original"
    let first = mgr.create_table(schema_with_col("t", "original"));
    assert_eq!(first.schema.columns[0].name, "original");

    // 第二次：同表名但列名 "should_not_replace"
    let second = mgr.create_table(schema_with_col("t", "should_not_replace"));

    // or_insert_with 不调用 → 返回的还是原表，列名仍为 "original"
    assert_eq!(
        second.schema.columns[0].name, "original",
        "同名建表不应覆盖既有表"
    );

    // 表数量仍为 1
    assert_eq!(mgr.list_tables().len(), 1);
}

// ════════════════════════════════════════════════════════════════
// get_table / get_table_mut —— None 分支
// ════════════════════════════════════════════════════════════════

/// get_table 缺表返回 None
#[test]
fn get_table_absent_returns_none() {
    let mgr = ColumnarManager::new();

    assert!(mgr.get_table("ghost").is_none());
}

/// get_table_mut 缺表返回 None
#[test]
fn get_table_mut_absent_returns_none() {
    let mut mgr = ColumnarManager::new();

    assert!(mgr.get_table_mut("ghost").is_none());
}

/// get_table_mut 返回可变句柄（句柄可用且 schema 正确）
#[test]
fn get_table_mut_returns_valid_handle() {
    let mut mgr = ColumnarManager::new();
    mgr.create_table(schema("t"));

    let got = mgr.get_table_mut("t");

    assert!(got.is_some());
    assert_eq!(got.unwrap().schema.table_name, "t");
}

// ════════════════════════════════════════════════════════════════
// list_tables
// ════════════════════════════════════════════════════════════════

/// 多表列举包含全部已建表名
#[test]
fn list_tables_includes_all_created_names() {
    let mut mgr = ColumnarManager::new();
    mgr.create_table(schema("a"));
    mgr.create_table(schema("b"));
    mgr.create_table(schema("c"));

    let names = mgr.list_tables();

    assert_eq!(names.len(), 3);
    assert!(names.contains(&"a"));
    assert!(names.contains(&"b"));
    assert!(names.contains(&"c"));
}

// ════════════════════════════════════════════════════════════════
// proptest —— 不变量验证
// ════════════════════════════════════════════════════════════════

/// 不变量：建 N 张互异表后，list_tables 长度 == N，且每张可 get_table
#[test]
fn proptest_distinct_tables_all_listed_and_retrievable() {
    proptest!(|(n in 0u32..50)| {
        let mut mgr = ColumnarManager::new();
        for i in 0..n {
            mgr.create_table(schema(&format!("t{i}")));
        }

        let names = mgr.list_tables();
        prop_assert_eq!(names.len() as u32, n, "表数量应等于建表次数");

        for i in 0..n {
            let nm = format!("t{i}");
            prop_assert!(mgr.get_table(&nm).is_some(), "表 {} 应可查", nm);
        }
    });
}

/// 不变量：同名重复建表任意次，表数量恒为 1
#[test]
fn proptest_duplicate_name_keeps_single_table() {
    proptest!(|(repeats in 1u32..30)| {
        let mut mgr = ColumnarManager::new();
        for _ in 0..repeats {
            mgr.create_table(schema("dup"));
        }

        prop_assert_eq!(mgr.list_tables().len(), 1, "同名重复建表应只保留 1 张");
        prop_assert!(mgr.get_table("dup").is_some());
    });
}
