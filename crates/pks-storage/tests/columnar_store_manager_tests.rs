//! storage/columnar_store/manager.rs 覆盖率驱动测试
//!
//! 测试目标：ColumnarManager — 列存表注册表（HashMap<name, ColumnarTable>）
//! 铁律 16/17：集成测试放 tests/；AAA 三段式 + 精确断言

use pks_storage::columnar_store::{ColumnDef, ColumnType, ColumnarManager, ColumnarSchema};

/// 构造最小 ColumnarSchema
fn schema(name: &str) -> ColumnarSchema {
    ColumnarSchema {
        table_name: name.to_string(),
        columns: vec![ColumnDef {
            name: "id".into(),
            col_type: ColumnType::I64,
            nullable: false,
            dim: None,
        }],
    }
}

// ========================================================================
// new / Default
// ========================================================================

/// new() 创建空管理器
#[test]
fn manager_new_is_empty() {
    let m = ColumnarManager::new();
    assert!(m.list_tables().is_empty());
}

/// Default 等价于 new()
#[test]
fn manager_default_equals_new() {
    let m1 = ColumnarManager::new();
    let m2 = ColumnarManager::default();
    assert!(m1.list_tables().is_empty());
    assert!(m2.list_tables().is_empty());
}

// ========================================================================
// create_table
// ========================================================================

/// create_table 创建新表
#[test]
fn create_table_creates_new_table() {
    let mut m = ColumnarManager::new();
    let table = m.create_table(schema("my_table"));
    assert_eq!(table.schema.table_name, "my_table");
    assert_eq!(table.schema.columns.len(), 1);
    assert_eq!(m.list_tables(), vec!["my_table"]);
}

/// create_table 重复创建返回已存在表（不覆盖）
#[test]
fn create_table_duplicate_returns_existing() {
    let mut m = ColumnarManager::new();

    // 第一次创建
    let t1 = m.create_table(schema("tbl"));
    let t1_ptr = t1 as *const _;

    // 第二次同表名 → 返回同一个
    let t2 = m.create_table(schema("tbl"));
    let t2_ptr = t2 as *const _;

    assert_eq!(t1_ptr, t2_ptr, "重复 create 应返回相同实例");
    assert_eq!(m.list_tables(), vec!["tbl"]);
}

/// 创建多张表
#[test]
fn create_table_multiple_tables() {
    let mut m = ColumnarManager::new();
    m.create_table(schema("a"));
    m.create_table(schema("b"));
    m.create_table(schema("c"));

    let mut tables = m.list_tables();
    tables.sort();
    assert_eq!(tables, vec!["a", "b", "c"]);
}

// ========================================================================
// get_table
// ========================================================================

/// get_table 存在表
#[test]
fn get_table_exists() {
    let mut m = ColumnarManager::new();
    m.create_table(schema("tbl"));
    let t = m.get_table("tbl").expect("应存在");
    assert_eq!(t.schema.table_name, "tbl");
}

/// get_table 不存在表返回 None
#[test]
fn get_table_nonexistent_returns_none() {
    let m = ColumnarManager::new();
    assert!(m.get_table("nonexistent").is_none());
}

// ========================================================================
// get_table_mut
// ========================================================================

/// get_table_mut 存在表返回可变引用
#[test]
fn get_table_mut_exists() {
    let mut m = ColumnarManager::new();
    m.create_table(schema("tbl"));
    let t = m.get_table_mut("tbl").expect("应存在");
    assert_eq!(t.schema.table_name, "tbl");
}

/// get_table_mut 不存在表返回 None
#[test]
fn get_table_mut_nonexistent_returns_none() {
    let mut m = ColumnarManager::new();
    assert!(m.get_table_mut("nonexistent").is_none());
}

// ========================================================================
// list_tables
// ========================================================================

/// list_tables 空管理器返回空
#[test]
fn list_tables_empty() {
    assert!(ColumnarManager::new().list_tables().is_empty());
}

/// list_tables 单表后更新
#[test]
fn list_tables_after_create() {
    let mut m = ColumnarManager::new();
    assert!(m.list_tables().is_empty());

    m.create_table(schema("first"));
    assert_eq!(m.list_tables(), vec!["first"]);

    m.create_table(schema("second"));
    let mut tables = m.list_tables();
    tables.sort();
    assert_eq!(tables, vec!["first", "second"]);
}

// ========================================================================
// 互不干扰
// ========================================================================

/// 同名表 create_table 不丢失已存在表（list_tables + get_table 验证）
#[test]
fn create_duplicate_preserves_existing_data() {
    let mut m = ColumnarManager::new();
    m.create_table(schema("tbl"));

    // 重复 create 同一表
    let t2 = m.create_table(schema("tbl"));
    assert_eq!(t2.schema.table_name, "tbl");
    // 表存在且可被 get_table 获取
    assert!(m.get_table("tbl").is_some());
    assert_eq!(m.list_tables(), vec!["tbl"]);
}
