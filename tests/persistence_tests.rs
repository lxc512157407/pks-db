//! Plan 3 持久化正确性测试
//!
//! 覆盖：
//! - PAX flush → 重启 → 读取验证（JSON 与二进制混合路径）
//! - PAX save 内部 flush 未旋转的 buffer_compact 并持久化
//! - ZoneMap 统计信息在 flush → save → 重启后不丢失（铁律 7）

use std::collections::HashMap;

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::columnar_store::ColumnValue;
use pks_db::storage::pax_backend::PaxBackend;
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

/// PAX flush 后 save，重新 open 应能读到混合路径写入的全部数据。
#[test]
fn pax_flush_and_reopen_preserves_data() {
    // Arrange — 写入并持久化
    let dir = tempfile::tempdir().expect("创建临时目录失败");
    let data_dir = dir.path().join("data");

    {
        let backend = PaxBackend::new_with_wal(&data_dir).expect("WAL 引擎创建失败");
        backend.create_table(&make_user_entity()).expect("建表失败");

        let mut json_values = HashMap::new();
        json_values.insert("id".into(), serde_json::json!(1i64));
        json_values.insert("name".into(), serde_json::json!("alice"));
        json_values.insert("age".into(), serde_json::json!(30i64));
        backend
            .insert("users", 1, json_values)
            .expect("JSON 插入失败");

        let binary_values = vec![
            CompactValue::I64(2),
            CompactValue::String("bob".into()),
            CompactValue::I64(25),
        ];
        backend
            .insert_binary("users", 2, &binary_values)
            .expect("二进制插入失败");

        // Act — flush 旋转成 ColumnBlock，save 写入 .pax 文件并 checkpoint WAL
        backend.flush().expect("flush 失败");
        backend.save(&data_dir).expect("save 失败");
    }

    // Assert — 重新打开并验证两条数据
    {
        let backend = PaxBackend::new_with_wal(&data_dir).expect("WAL 引擎创建失败");
        backend.open(&data_dir).expect("open 失败");

        let row1 = backend
            .get("users", 1)
            .expect("get 返回错误")
            .expect("重启后应能读取 key=1");
        assert_eq!(row1.get("name").unwrap().as_str(), Some("alice"));
        assert_eq!(row1.get("age").unwrap().as_i64(), Some(30));

        let row2 = backend
            .get("users", 2)
            .expect("get 返回错误")
            .expect("重启后应能读取 key=2");
        assert_eq!(row2.get("name").unwrap().as_str(), Some("bob"));
        assert_eq!(row2.get("age").unwrap().as_i64(), Some(25));

        assert_eq!(backend.count("users").expect("count 失败"), 2);
    }
}

/// WAL 崩溃恢复真实路径：save（触发 checkpoint）后写入的新数据，重启后通过 WAL replay 恢复。
/// Plan 3 遗留 bug 回归测试（铁律 9/12：禁止规避失败路径）：
/// 历史 checkpoint() 在主线程 rename pax.wal → pax.wal.old，但 GroupCommitWal 后台线程
/// 仍持有原文件句柄，导致 checkpoint 后的写入实际进入 pax.wal.old，wal_replay 只读
/// pax.wal，数据丢失。修复后 checkpoint 由后台线程在 flush_batch 内 rotate 文件+重开句柄。
#[test]
fn pax_wal_recovery_after_save_checkpoint() {
    // 阶段 1：建表 + 写入 + save（触发 checkpoint 轮转 pax.wal）
    let dir = tempfile::tempdir().expect("创建临时目录失败");
    let data_dir = dir.path().join("data");

    {
        let backend = PaxBackend::new_with_wal(&data_dir).expect("WAL 引擎创建失败");
        backend.create_table(&make_user_entity()).expect("建表失败");

        let v1 = vec![
            CompactValue::I64(1),
            CompactValue::String("pre_save".into()),
            CompactValue::I64(30),
        ];
        backend
            .insert_binary("users", 1, &v1)
            .expect("插入 key=1 失败");
        backend.flush().expect("flush 失败");
        backend.save(&data_dir).expect("save 失败");

        // Act — checkpoint 后写入新数据（应记录到轮转后的新 pax.wal）
        let v2 = vec![
            CompactValue::I64(2),
            CompactValue::String("post_save".into()),
            CompactValue::I64(25),
        ];
        backend
            .insert_binary("users", 2, &v2)
            .expect("插入 key=2 失败");
        // 模拟崩溃：不再次 save，直接 drop（backend 离开作用域）
    }

    // 阶段 2：重启，open 触发 WAL replay
    {
        let backend = PaxBackend::new_with_wal(&data_dir).expect("WAL 引擎创建失败");
        backend.open(&data_dir).expect("open 失败");

        // Assert — save 的 key=1 从 .pax 文件恢复
        let row1 = backend
            .get("users", 1)
            .expect("get 返回错误")
            .expect("重启后 key=1 应从 .pax 恢复");
        assert_eq!(row1.get("name").unwrap().as_str(), Some("pre_save"));
        assert_eq!(row1.get("age").unwrap().as_i64(), Some(30));

        // Assert — checkpoint 后写入的 key=2 应通过 WAL replay 恢复
        // 历史 bug：此处会失败 —— rename 后新写入落入 pax.wal.old，replay 读 pax.wal 为空
        let row2 = backend
            .get("users", 2)
            .expect("get 返回错误")
            .expect("重启后 key=2 应通过 WAL replay 恢复（Plan 3 checkpoint bug 修复验证）");
        assert_eq!(row2.get("name").unwrap().as_str(), Some("post_save"));
        assert_eq!(row2.get("age").unwrap().as_i64(), Some(25));

        assert_eq!(backend.count("users").expect("count 失败"), 2);
    }
}

/// PAX save 会自动 flush 未旋转的 buffer_compact，重启后数据完整。
#[test]
fn pax_save_flushes_unflushed_binary_buffer() {
    // Arrange — 仅通过二进制路径写入，不显式 flush，直接 save
    let dir = tempfile::tempdir().expect("创建临时目录失败");
    let data_dir = dir.path().join("data");

    {
        let backend = PaxBackend::new_with_wal(&data_dir).expect("WAL 引擎创建失败");
        backend.create_table(&make_user_entity()).expect("建表失败");

        for i in 1..=5i64 {
            let values = vec![
                CompactValue::I64(i),
                CompactValue::String(format!("user_{i}")),
                CompactValue::I64(20 + i),
            ];
            backend
                .insert_binary("users", i, &values)
                .expect("插入失败");
        }

        // Act — save 内部 flush_buffer_compact 再写 .pax 文件
        backend.save(&data_dir).expect("save 失败");
    }

    // Assert — 重启后全部 5 条数据可读且值正确
    {
        let backend = PaxBackend::new_with_wal(&data_dir).expect("WAL 引擎创建失败");
        backend.open(&data_dir).expect("open 失败");

        for i in 1..=5i64 {
            let row = backend
                .get("users", i)
                .expect("get 返回错误")
                .unwrap_or_else(|| panic!("重启后应能读取 key={i}"));
            assert_eq!(
                row.get("name").unwrap().as_str(),
                Some(format!("user_{i}").as_str())
            );
            assert_eq!(row.get("age").unwrap().as_i64(), Some(20 + i));
        }

        assert_eq!(backend.count("users").expect("count 失败"), 5);
    }
}

/// ZoneMap 统计信息在 flush → save → 重启后不丢失（铁律 7：写后必须验证持久化）。
#[test]
fn pax_zonemap_survives_flush_and_reopen() {
    // Arrange — 写入 age 列范围 [20, 40]，flush 生成 zone_map
    let dir = tempfile::tempdir().expect("创建临时目录失败");
    let data_dir = dir.path().join("data");

    {
        let backend = PaxBackend::new_with_wal(&data_dir).expect("WAL 引擎创建失败");
        backend.create_table(&make_user_entity()).expect("建表失败");

        let lo = vec![
            CompactValue::I64(1),
            CompactValue::String("young".into()),
            CompactValue::I64(20),
        ];
        let hi = vec![
            CompactValue::I64(2),
            CompactValue::String("old".into()),
            CompactValue::I64(40),
        ];
        backend
            .insert_binary("users", 1, &lo)
            .expect("插入 lo 失败");
        backend
            .insert_binary("users", 2, &hi)
            .expect("插入 hi 失败");

        // Act — flush 旋转生成含 zone_map 的 block，save 持久化
        backend.flush().expect("flush 失败");
        backend.save(&data_dir).expect("save 失败");
    }

    // Assert — 重启后 age 列（col_idx=2）的 zone_map min/max 仍保留
    {
        let backend = PaxBackend::new_with_wal(&data_dir).expect("WAL 引擎创建失败");
        backend.open(&data_dir).expect("open 失败");

        let zm = backend
            .zone_map_of("users", 0, 2)
            .expect("重启后 block0 的 age 列应有 zone_map");

        assert!(
            matches!(zm.min, ColumnValue::I64(20)),
            "重启后 age 列 min 应为 20"
        );
        assert!(
            matches!(zm.max, ColumnValue::I64(40)),
            "重启后 age 列 max 应为 40"
        );
        assert_eq!(zm.null_count, 0, "重启后 age 列 null_count 应为 0");
    }
}

/// WAL 崩溃恢复：写入数据仅记录在 WAL（未 save/checkpoint），重启后通过 WAL replay 恢复（3.6.2）。
#[test]
fn pax_wal_recovery_preserves_uncommitted_data() {
    // Arrange — 第一阶段：建表 + 写入数据（仅 WAL，模拟崩溃前未 checkpoint）
    let dir = tempfile::tempdir().expect("创建临时目录失败");
    let data_dir = dir.path().join("data");

    {
        let backend = PaxBackend::new_with_wal(&data_dir).expect("WAL 引擎创建失败");
        backend.create_table(&make_user_entity()).expect("建表失败");

        // Act — 写入两条数据，均不 save/checkpoint（模拟崩溃前仅 WAL 记录）
        let v1 = vec![
            CompactValue::I64(1),
            CompactValue::String("wal_record_1".into()),
            CompactValue::I64(30),
        ];
        backend
            .insert_binary("users", 1, &v1)
            .expect("插入 key=1 失败");

        let v2 = vec![
            CompactValue::I64(2),
            CompactValue::String("wal_record_2".into()),
            CompactValue::I64(25),
        ];
        backend
            .insert_binary("users", 2, &v2)
            .expect("插入 key=2 失败");
        // 不调用 save — 模拟进程崩溃，数据仅存在于 pax.wal
    }

    // Assert — 第二阶段：重启触发 WAL replay，自动建表并恢复全部数据
    {
        let backend = PaxBackend::new_with_wal(&data_dir).expect("WAL 引擎创建失败");
        backend.open(&data_dir).expect("open 失败");

        let row1 = backend
            .get("users", 1)
            .expect("get 返回错误")
            .expect("重启后 key=1 应通过 WAL replay 恢复");
        assert_eq!(row1.get("name").unwrap().as_str(), Some("wal_record_1"));
        assert_eq!(row1.get("age").unwrap().as_i64(), Some(30));

        let row2 = backend
            .get("users", 2)
            .expect("get 返回错误")
            .expect("重启后 key=2 应通过 WAL replay 恢复");
        assert_eq!(row2.get("name").unwrap().as_str(), Some("wal_record_2"));
        assert_eq!(row2.get("age").unwrap().as_i64(), Some(25));

        assert_eq!(backend.count("users").expect("count 失败"), 2);
    }
}
