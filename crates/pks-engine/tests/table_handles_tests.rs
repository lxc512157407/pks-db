//! src/engine/table_handles.rs 覆盖率驱动测试
//!
//! table_handles.rs 是 PksDb 的表级句柄接入层（31 行，2 方法）：
//! - `get_table_handle`：从 DashMap 查找已注册的 TableHandle（public）
//! - `register_table_handle`：创建 TableHandle 并插入 DashMap（pub(crate)）
//!
//! `register_table_handle` 是 pub(crate)，通过 `PksDb::create_table` 间接调用。
//! 已有 plan5_architecture_tests.rs 覆盖基本 Some 路径；本测试补充：
//! - None 路径（不存在的表名）
//! - 多表注册与独立访问
//! - Arc 共享语义（多次 get 返回同一底层 TableHandle）
//! - 重复注册同名表（覆盖旧条目）
//! - TableHandle 的 insert/get 读写联动

use std::sync::Arc;

use pks_engine::PksDb;
use pks_common::entity::{EntityDef, FieldDef, FieldType};

// =========================================================================
// 辅助函数
// =========================================================================

/// 构造最小合法 EntityDef（单字段主键 I64）。
fn make_entity(table_name: &str) -> EntityDef {
    EntityDef {
        table_name: table_name.to_string(),
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    }
}

// =========================================================================
// get_table_handle — None 路径
// =========================================================================

/// 未注册的表名应返回 None。
#[test]
fn get_table_handle_returns_none_for_unknown_table() {
    // Arrange — 全新内存数据库，无任何表
    let db = PksDb::open_memory().expect("打开内存数据库失败");

    // Act
    let handle = db.get_table_handle("nonexistent");

    // Assert
    assert!(handle.is_none(), "未注册的表应返回 None",);
}

// =========================================================================
// get_table_handle — Some 路径 + 名称正确性
// =========================================================================

/// create_table 注册后，get_table_handle 应返回正确的表名。
#[test]
fn get_table_handle_returns_handle_with_correct_name() {
    // Arrange
    let db = PksDb::open_memory().expect("打开内存数据库失败");
    db.create_table(make_entity("orders")).expect("创建表失败");

    // Act
    let handle = db.get_table_handle("orders").expect("应返回表句柄");

    // Assert
    assert_eq!(handle.table_name(), "orders", "句柄表名应匹配注册值",);
    assert_eq!(handle.index_count(), 0, "新注册表应无索引",);
}

// =========================================================================
// 多表注册与独立访问
// =========================================================================

/// 注册多张表后，每张表都应通过 get_table_handle 独立访问。
#[test]
fn multiple_table_handles_independently_accessible() {
    // Arrange
    let db = PksDb::open_memory().expect("打开内存数据库失败");
    db.create_table(make_entity("alpha"))
        .expect("创建 alpha 失败");
    db.create_table(make_entity("beta"))
        .expect("创建 beta 失败");
    db.create_table(make_entity("gamma"))
        .expect("创建 gamma 失败");

    // Act
    let h1 = db.get_table_handle("alpha");
    let h2 = db.get_table_handle("beta");
    let h3 = db.get_table_handle("gamma");

    // Assert — 三张表都应可访问且名称正确
    assert_eq!(h1.expect("alpha").table_name(), "alpha");
    assert_eq!(h2.expect("beta").table_name(), "beta");
    assert_eq!(h3.expect("gamma").table_name(), "gamma");
}

// =========================================================================
// Arc 共享语义
// =========================================================================

/// 多次 get_table_handle 返回的 Arc 应指向同一 TableHandle（Arc::ptr_eq）。
#[test]
fn repeated_get_table_handle_returns_shared_arc() {
    // Arrange
    let db = PksDb::open_memory().expect("打开内存数据库失败");
    db.create_table(make_entity("shared")).expect("创建表失败");

    // Act — 两次获取同一表的句柄
    let arc1 = db.get_table_handle("shared").expect("第一次获取失败");
    let arc2 = db.get_table_handle("shared").expect("第二次获取失败");

    // Assert — 两个 Arc 指向同一分配
    assert!(Arc::ptr_eq(&arc1, &arc2), "同一表的多次 get 应返回共享 Arc",);
}

// =========================================================================
// 重复注册覆盖
// =========================================================================

/// 对同一表名重复 create_table，新句柄应覆盖旧条目。
#[test]
fn create_table_with_same_name_overwrites_handle() {
    // Arrange
    let db = PksDb::open_memory().expect("打开内存数据库失败");
    db.create_table(make_entity("dup")).expect("第一次创建失败");
    let original = db.get_table_handle("dup").expect("获取原始句柄失败");

    // Act — 再次创建同名表（覆盖）
    db.create_table(make_entity("dup")).expect("第二次创建失败");
    let overwritten = db.get_table_handle("dup").expect("获取覆盖后句柄失败");

    // Assert — 覆盖后应为不同的 Arc 分配（旧指针不等）
    assert!(
        !Arc::ptr_eq(&original, &overwritten),
        "重复注册应创建新 TableHandle 实例",
    );
    assert_eq!(overwritten.table_name(), "dup", "覆盖后表名仍应正确",);
}

// =========================================================================
// TableHandle 读写联动（验证 register_table_handle 注入的 storage 有效）
// =========================================================================

/// 通过 TableHandle::insert_binary 写入后 get 应读回行。
#[test]
fn table_handle_insert_then_get_roundtrips_row() {
    // Arrange
    let db = PksDb::open_memory().expect("打开内存数据库失败");
    db.create_table(make_entity("kv")).expect("创建表失败");
    let handle = db.get_table_handle("kv").expect("获取句柄失败");

    // Act — 通过 handle 直接写入一行
    handle.insert_binary(42, &[]).expect("通过句柄写入失败");

    // Assert — 通过 handle 读回应存在
    let row = handle.get(42).expect("通过句柄读取失败");
    assert!(row.is_some(), "写入后应能通过句柄读回行",);
}

/// TableHandle::get 对不存在的 key 应返回 None。
#[test]
fn table_handle_get_returns_none_for_missing_key() {
    // Arrange
    let db = PksDb::open_memory().expect("打开内存数据库失败");
    db.create_table(make_entity("empty")).expect("创建表失败");
    let handle = db.get_table_handle("empty").expect("获取句柄失败");

    // Act
    let row = handle.get(999).expect("查询不应返回错误");

    // Assert
    assert!(row.is_none(), "不存在的 key 应返回 None",);
}

// =========================================================================
// 边界：空字符串表名
// =========================================================================

/// 空字符串表名应能正常注册和查询（DashMap 允许空 key）。
#[test]
fn empty_string_table_name_registers_and_retrieves() {
    // Arrange
    let db = PksDb::open_memory().expect("打开内存数据库失败");
    db.create_table(make_entity("")).expect("创建空名表失败");

    // Act
    let handle = db.get_table_handle("");

    // Assert
    let handle = handle.expect("空名表应可获取");
    assert_eq!(handle.table_name(), "", "空名表的 table_name 应为空串",);
}

// =========================================================================
// 并发安全（DashMap 线程安全验证）
// =========================================================================

/// 多线程并发 get_table_handle 不应 panic（DashMap 线程安全）。
#[test]
fn concurrent_get_table_handle_is_thread_safe() {
    // Arrange
    let db = Arc::new(PksDb::open_memory().expect("打开内存数据库失败"));
    db.create_table(make_entity("concurrent"))
        .expect("创建表失败");
    let db_clone = Arc::clone(&db);

    // Act — 在子线程中获取句柄
    let handle = std::thread::spawn(move || {
        db_clone.get_table_handle("concurrent").map(|h| {
            // 在子线程中读取表名，验证 Arc 跨线程传递
            h.table_name().to_string()
        })
    })
    .join()
    .expect("子线程 panic");

    // Assert
    assert_eq!(
        handle.as_deref(),
        Some("concurrent"),
        "子线程应能通过 Arc 获取正确的表句柄",
    );
}
