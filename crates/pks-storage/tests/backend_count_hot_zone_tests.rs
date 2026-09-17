//! count() 热区补偿回归（2026-09-17 R2 发现即修）。
//!
//! 原 Q1 公式 `key_index.len() + buffer + buffer_compact` 漏计 bitcask 热区行
//! （insert_binary/replace_binary 直写通道）——scan 合并可见而 count 不可见，
//! 两写路径计数口径分裂（provider statistics/CBO 低估热区数据）。
//! 修复：热区非空时补数热区键中不属于 pax（key_index/未旋转 buffer）的数量；
//! 热区空保持 O(1) 快路径。
//!
//! 运行：cargo test -p pks-storage --test backend_count_hot_zone_tests

use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use pks_common::value::CompactValue;
use pks_storage::pax_backend::PaxBackend;

fn backend() -> PaxBackend {
    let b = PaxBackend::new();
    let entity = EntityDef {
        table_name: "cz".into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
        ],
        ..Default::default()
    };
    b.create_table(&entity).unwrap();
    b
}

/// 热区通道：replace_binary 直写 bitcask（不进 PaxTable）
fn seed_hot(b: &PaxBackend, pairs: &[(i64, i64)]) {
    for (k, v) in pairs {
        b.replace_binary(
            "cz",
            *k,
            &[CompactValue::I64(*k), CompactValue::I64(*v)],
        )
        .unwrap();
    }
}

/// pax 通道：trait insert → PaxTable buffer（json 未旋转层）
fn seed_pax(b: &PaxBackend, pairs: &[(i64, i64)]) {
    for (k, v) in pairs {
        let mut m = std::collections::HashMap::new();
        m.insert("id".to_string(), serde_json::json!(k));
        m.insert("v".to_string(), serde_json::json!(v));
        b.insert("cz", *k, m).unwrap();
    }
}

#[test]
fn count_sees_hot_zone_rows() {
    let b = backend();
    seed_hot(&b, &[(1, 10), (2, 20)]);
    assert_eq!(b.count("cz").unwrap(), 2, "热区行必须计入 count");
    assert_eq!(b.scan("cz").unwrap().len(), 2, "scan 口径一致");
}

#[test]
fn count_hot_zone_only_table() {
    let b = backend();
    // 纯热区表（pax 通道零写入，表仍在 tables 注册）——回退 bitcask 分支之外
    seed_hot(&b, &[(7, 70)]);
    assert_eq!(b.count("cz").unwrap(), 1);
}

#[test]
fn count_dedupes_hot_vs_pax_keys() {
    let b = backend();
    seed_pax(&b, &[(1, 1), (2, 2), (3, 3)]);
    b.flush();
    // pax 通道行已进 blocks → key_index；热区写 key=3（与 pax 重叠，覆盖语义）+ key=4（新增）
    seed_hot(&b, &[(3, 33), (4, 44)]);
    assert_eq!(
        b.count("cz").unwrap(),
        4,
        "同键覆盖不重复计数（scan merge_rows_by_key 同语义）：{{1,2,3,4}}"
    );
    assert_eq!(b.scan("cz").unwrap().len(), 4);
}

#[test]
fn count_hot_zone_with_unflushed_buffer_union() {
    // pax 通道行留在未旋转 buffer（不 flush，不在 key_index）+ 热区不同键
    let b = backend();
    seed_pax(&b, &[(1, 1)]);
    seed_hot(&b, &[(9, 90)]);
    assert_eq!(b.count("cz").unwrap(), 2, "buffer 行 + 热区行并集");
    assert_eq!(b.scan("cz").unwrap().len(), 2);
}
