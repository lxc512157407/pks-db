//! Plan 3 数据正确性回归测试
//!
//! 覆盖：
//! - PAX insert_binary 后未旋转前 get() 可读到 buffer_compact 数据
//! - PAX get() 优先返回 buffer_compact 而非 JSON buffer
//! - Bitcask update_binary 写入相同值时跳过空 WAL 写入
//! - compute_zone_map 正确计算 min/max/null_count/distinct_count

use std::collections::HashMap;

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::columnar_store::ColumnValue;
use pks_db::storage::pax_backend::{PaxBackend, compute_zone_map};
use pks_db::storage::pks_backend::{CompactValue, StorageBackend};

fn make_user_entity() -> EntityDef {
    EntityDef {
        table_name: "users".into(),
        cluster_by: None,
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
        checks: std::collections::HashMap::new(),
    foreign_keys: std::collections::HashMap::new(),
    indexes: std::collections::HashMap::new(),
}
}

/// PAX 未旋转的 buffer_compact 数据可通过 get() 点查返回。
#[test]
fn pax_get_returns_buffer_compact_before_rotation() {
    // Arrange — 构造表并通过二进制路径插入单行（进入 buffer_compact，不触发旋转）
    let backend = PaxBackend::new();
    backend.create_table(&make_user_entity()).expect("建表失败");
    let values = vec![
        CompactValue::I64(1),
        CompactValue::String("alice".into()),
        CompactValue::I64(30),
    ];
    backend
        .insert_binary("users", 1, &values)
        .expect("二进制插入失败");

    // Act — 在未旋转状态下点查
    let row = backend
        .get("users", 1)
        .expect("get 返回错误")
        .expect("未旋转前应能点查到数据");

    // Assert — 值精确匹配
    assert_eq!(row.key, 1);
    assert_eq!(row.get("name").unwrap().as_str(), Some("alice"));
    assert_eq!(row.get("age").unwrap().as_i64(), Some(30));

    // 多次二进制插入后仍应点查成功，且不触发旋转
    for i in 2..10i64 {
        let vals = vec![
            CompactValue::I64(i),
            CompactValue::String(format!("user_{i}")),
            CompactValue::I64(20 + i),
        ];
        backend
            .insert_binary("users", i, &vals)
            .expect("批量插入失败");
    }

    let row5 = backend
        .get("users", 5)
        .expect("get 返回错误")
        .expect("buffer_compact 中应存在 key=5");
    assert_eq!(row5.get("name").unwrap().as_str(), Some("user_5"));
}

/// 当同 key 同时存在于 JSON buffer 与 buffer_compact 时，get() 返回 buffer_compact 的最新值。
#[test]
fn pax_get_prefers_binary_buffer_over_json() {
    // Arrange — JSON 路径插入旧值，二进制路径插入同 key 新值
    let backend = PaxBackend::new();
    backend.create_table(&make_user_entity()).expect("建表失败");

    let mut json_values = HashMap::new();
    json_values.insert("id".into(), serde_json::json!(1i64));
    json_values.insert("name".into(), serde_json::json!("json_alice"));
    json_values.insert("age".into(), serde_json::json!(30i64));
    backend
        .insert("users", 1, json_values)
        .expect("JSON 插入失败");

    let binary_values = vec![
        CompactValue::I64(1),
        CompactValue::String("binary_alice".into()),
        CompactValue::I64(31),
    ];
    backend
        .insert_binary("users", 1, &binary_values)
        .expect("二进制插入失败");

    // Act — 点查该 key
    let row = backend
        .get("users", 1)
        .expect("get 返回错误")
        .expect("应返回最新值");

    // Assert — 返回二进制路径写入的值（更新于 JSON 路径）
    assert_eq!(row.get("name").unwrap().as_str(), Some("binary_alice"));
    assert_eq!(row.get("age").unwrap().as_i64(), Some(31));
}

/// Bitcask update_binary 写入与旧值完全相同的数据时，不破坏数据且后续真实更新生效。
#[test]
fn bitcask_update_binary_skips_identical_value() {
    // Arrange — 插入初始行
    let backend = BitcaskBackend::open_memory().expect("内存引擎创建失败");
    backend.create_table(&make_user_entity()).expect("建表失败");
    let values = vec![
        CompactValue::I64(1),
        CompactValue::String("alice".into()),
        CompactValue::I64(30),
    ];
    backend
        .insert_binary("users", 1, &values)
        .expect("插入失败");

    // Act — 用完全相同的值更新（实现应跳过空 WAL 写入）
    backend
        .update_binary("users", 1, &values)
        .expect("相同值更新失败");

    // Assert — 数据未丢失，计数不变
    let row = backend
        .get("users", 1)
        .expect("get 返回错误")
        .expect("更新后数据仍存在");
    assert_eq!(row.get("name").unwrap().as_str(), Some("alice"));
    assert_eq!(row.get("age").unwrap().as_i64(), Some(30));
    assert_eq!(backend.count("users").expect("count 失败"), 1);

    // 实际更新值后应能读到新值
    let updated = vec![
        CompactValue::I64(1),
        CompactValue::String("bob".into()),
        CompactValue::I64(31),
    ];
    backend
        .update_binary("users", 1, &updated)
        .expect("真实更新失败");

    let row2 = backend
        .get("users", 1)
        .expect("get 返回错误")
        .expect("更新后数据应变更");
    assert_eq!(row2.get("name").unwrap().as_str(), Some("bob"));
    assert_eq!(row2.get("age").unwrap().as_i64(), Some(31));
}

/// compute_zone_map 对 Int64 列正确记录 min/max/null_count/distinct_count。
#[test]
fn zonemap_compute_records_correct_min_max() {
    // Arrange — 构造含 null、重复值、极值的 Int64 列
    let data = vec![
        ColumnValue::I64(10),
        ColumnValue::I64(5),
        ColumnValue::I64(5),
        ColumnValue::I64(100),
        ColumnValue::Null,
        ColumnValue::I64(42),
    ];

    // Act — 计算列级统计
    let zm = compute_zone_map(&data);

    // Assert — min/max/null_count/distinct_count 精确匹配
    assert!(matches!(zm.min, ColumnValue::I64(5)), "min 应为 5");
    assert!(matches!(zm.max, ColumnValue::I64(100)), "max 应为 100");
    assert_eq!(zm.null_count, 1, "应有 1 个 null");
    assert_eq!(zm.distinct_count, 4, "去重后应有 4 个值: 10/5/100/42");
}

/// Bitcask update_binary 对相同值跳过 insert：noop_skip_count 计数器应精确递增。
/// 铁律 13：旧测试只断言"数据未丢失 + count 不变"，无法直接证明 insert 被跳过。
/// 本测试通过 BitcaskBackend.noop_skip_count() 计数器，直接观测跳过路径被触发。
#[test]
fn bitcask_update_binary_noop_increments_skip_counter() {
    // Arrange — 内存模式即可（计数器不依赖文件落盘）
    let backend = BitcaskBackend::open_memory().expect("内存引擎创建失败");
    backend.create_table(&make_user_entity()).expect("建表失败");

    let values = vec![
        CompactValue::I64(1),
        CompactValue::String("alice".into()),
        CompactValue::I64(30),
    ];
    backend
        .insert_binary("users", 1, &values)
        .expect("插入失败");

    let skip_before = backend.noop_skip_count();

    // Act — 5 次相同值更新（应全部跳过，计数器 +5）
    for _ in 0..5 {
        backend
            .update_binary("users", 1, &values)
            .expect("空更新失败");
    }

    // Assert — 计数器精确增加 5（直接证明跳过路径被触发，非行为推断）
    let skip_after_noop = backend.noop_skip_count();
    assert_eq!(
        skip_after_noop,
        skip_before + 5,
        "5 次空更新应让 noop_skip_count 精确 +5",
    );

    // 对照组：1 次真实更新不应增加跳过计数器
    let updated = vec![
        CompactValue::I64(1),
        CompactValue::String("bob".into()),
        CompactValue::I64(31),
    ];
    backend
        .update_binary("users", 1, &updated)
        .expect("真实更新失败");

    let skip_after_real = backend.noop_skip_count();
    assert_eq!(
        skip_after_real, skip_after_noop,
        "真实更新不应触发跳过计数器",
    );

    // 数据正确性回归：真实更新值应可读
    let row = backend
        .get("users", 1)
        .expect("get 返回错误")
        .expect("数据应存在");
    assert_eq!(row.get("name").unwrap().as_str(), Some("bob"));
    assert_eq!(row.get("age").unwrap().as_i64(), Some(31));

    // 回归核心：真实更新后，相同值的空更新必须被跳过（Plan 3 幂等性修复）
    // 修复前 DirectIndex 不随 update 刷新，导致 get() 返回旧值，
    // "空更新"比较永远失败，noop_skip_count 不递增。
    let skip_before_round2 = backend.noop_skip_count();
    backend
        .update_binary("users", 1, &updated)
        .expect("真实更新后的空更新失败");
    let skip_after_round2 = backend.noop_skip_count();
    assert_eq!(
        skip_after_round2,
        skip_before_round2 + 1,
        "真实更新后的相同值更新必须跳过：DirectIndex 应已刷新到新 offset",
    );
}
