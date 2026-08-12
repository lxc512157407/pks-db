//! 引擎级属性测试（Layer 4.4）
//!
//! 用 proptest 检查 DSQP 引擎的语义不变量。与 db_stress 的区别：
//! - db_stress 专注**耐久性**（flush 边界 + crash 安全性）
//! - 本文件专注**语义正确性**（操作行为符合预期）
//!
//! # 已覆盖的不变量
//!
//! 1. **Insert 幂等拒绝**：对已存在 key 的 Insert 必须被拒绝（Duplicate PK）
//! 2. **Upsert 覆盖语义**：Upsert 后 Select 必须返回最新值
//! 3. **Select 隔离性**：Insert(key_A) 不影响 Select(key_B) 的结果
//! 4. **值不变性**：未被任何操作触及的 key，其值在操作序列前后不变
//! 5. **有界 key 空间**：Select * 不返回 key 空间之外的幻影 key
//!
//! 运行：`cargo test --test engine_property_tests`

use pks_db::auth::principal_context;
use pks_db::auth::Principal;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::PksDb;
use proptest::prelude::*;
use serde_json::json;
use std::collections::HashMap;

// ═══════════════════════════════════════════════════════════
//  常量 & 辅助
// ═══════════════════════════════════════════════════════════

const TABLE: &str = "prop_kv";
const KEY_SPACE: i64 = 32;
const VAL_MAX: i64 = 10_000;

fn kv_entity() -> EntityDef {
    EntityDef {
        table_name: TABLE.into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "val".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn make_rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime")
}

fn exec_as_admin(
    rt: &tokio::runtime::Runtime,
    db: &PksDb,
    req: &DsqpRequest,
) -> pks_db::error::PksResult<pks_db::protocol::DsqpResponse> {
    rt.block_on(principal_context::scope(
        Some(Principal::super_admin("prop-test")),
        async { db.execute(req) },
    ))
}

/// 插入一行（super_admin），返回 Ok/Err
fn insert(rt: &tokio::runtime::Runtime, db: &PksDb, id: i64, val: i64) -> bool {
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: TABLE.into(),
        data: json!({"id": id, "val": val}),
        ..Default::default()
    };
    match exec_as_admin(rt, db, &req) {
        Ok(r) => r.status == "success",
        Err(_) => false,
    }
}

/// Upsert 一行（super_admin），返回 Ok/Err
fn upsert(rt: &tokio::runtime::Runtime, db: &PksDb, id: i64, val: i64) -> bool {
    let req = DsqpRequest {
        operation: DsqpOperation::Upsert,
        table: TABLE.into(),
        data: json!({"id": id, "val": val}),
        filters: HashMap::from([("id".into(), json!(id))]),
        ..Default::default()
    };
    match exec_as_admin(rt, db, &req) {
        Ok(r) => r.status == "success",
        Err(_) => false,
    }
}

/// 点查一行，返回 val
fn select_by_id(rt: &tokio::runtime::Runtime, db: &PksDb, id: i64) -> Option<i64> {
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: TABLE.into(),
        filters: HashMap::from([("id".into(), json!(id))]),
        ..Default::default()
    };
    match exec_as_admin(rt, db, &req) {
        Ok(r) => {
            if r.data.is_empty() {
                None
            } else {
                r.data[0].get("val").and_then(|v| v.as_i64())
            }
        }
        Err(_) => None,
    }
}

/// 全表扫描，返回 id→val map
fn select_all(rt: &tokio::runtime::Runtime, db: &PksDb) -> HashMap<i64, i64> {
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: TABLE.into(),
        ..Default::default()
    };
    match exec_as_admin(rt, db, &req) {
        Ok(r) => {
            r.data
                .iter()
                .map(|row| {
                    let id = row.get("id").and_then(|v| v.as_i64()).unwrap_or(-1);
                    let val = row.get("val").and_then(|v| v.as_i64()).unwrap_or(-1);
                    (id, val)
                })
                .collect()
        }
        Err(_) => HashMap::new(),
    }
}

fn fresh_db(path: &std::path::Path) -> PksDb {
    let db = PksDb::open_path(path).expect("open_path");
    db.create_table(kv_entity()).expect("create_table");
    db
}

// ═══════════════════════════════════════════════════════════
//  不变量 1：Insert 幂等拒绝
// ═══════════════════════════════════════════════════════════

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// 对已存在 key 的 Insert 必须被拒绝（返回 false）
    #[test]
    fn prop_insert_duplicate_pk_rejected(id in 0i64..KEY_SPACE, v1 in 0i64..VAL_MAX, v2 in 0i64..VAL_MAX) {
        let rt = make_rt();
        let dir = tempfile::tempdir().unwrap();
        let db = fresh_db(dir.path());

        // 第一次 Insert 应成功
        prop_assert!(insert(&rt, &db, id, v1), "首次 Insert 应成功");
        // 第二次 Insert 同一 key 必须失败
        prop_assert!(
            !insert(&rt, &db, id, v2),
            "重复 Insert(id={}) 应被拒绝（Duplicate PK）", id
        );
        // 值应保持首次插入的值
        prop_assert_eq!(select_by_id(&rt, &db, id), Some(v1));
    }
}

// ═══════════════════════════════════════════════════════════
//  不变量 2：Upsert 覆盖语义
// ═══════════════════════════════════════════════════════════

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// Upsert 后 Select 必须返回最新值
    #[test]
    fn prop_upsert_value_visible(
        id in 0i64..KEY_SPACE,
        v1 in 0i64..VAL_MAX,
        v2 in 0i64..VAL_MAX,
    ) {
        let rt = make_rt();
        let dir = tempfile::tempdir().unwrap();
        let db = fresh_db(dir.path());

        // 第一次 Upsert
        prop_assert!(upsert(&rt, &db, id, v1));
        prop_assert_eq!(select_by_id(&rt, &db, id), Some(v1));

        // 第二次 Upsert 覆盖
        prop_assert!(upsert(&rt, &db, id, v2));
        prop_assert_eq!(
            select_by_id(&rt, &db, id),
            Some(v2),
            "Upsert 覆盖后 Select 应返回新值"
        );
    }

    /// Upsert 幂等性：连续两次相同 Upsert → 第二次不改变值
    #[test]
    fn prop_upsert_idempotent(id in 0i64..KEY_SPACE, val in 0i64..VAL_MAX) {
        let rt = make_rt();
        let dir = tempfile::tempdir().unwrap();
        let db = fresh_db(dir.path());

        prop_assert!(upsert(&rt, &db, id, val));
        prop_assert!(upsert(&rt, &db, id, val)); // 再次 Upsert 相同值
        prop_assert_eq!(select_by_id(&rt, &db, id), Some(val));
    }
}

// ═══════════════════════════════════════════════════════════
//  不变量 3：Select 隔离性
// ═══════════════════════════════════════════════════════════

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// Insert(key_A) 不影响 Select(key_B) 的结果
    #[test]
    fn prop_insert_isolation(
        id_a in 0i64..KEY_SPACE,
        id_b in 0i64..KEY_SPACE,
        val_a in 0i64..VAL_MAX,
    ) {
        // id_a == id_b 时跳过（不是隔离性场景）
        prop_assume!(id_a != id_b);

        let rt = make_rt();
        let dir = tempfile::tempdir().unwrap();
        let db = fresh_db(dir.path());

        // 先确认 key_b 不存在
        prop_assert_eq!(select_by_id(&rt, &db, id_b), None);

        // 插入 key_a
        prop_assert!(insert(&rt, &db, id_a, val_a));

        // key_b 仍应不存在
        prop_assert_eq!(
            select_by_id(&rt, &db, id_b),
            None,
            "Insert(id_A={}) 不应影响 Select(id_B={})", id_a, id_b
        );

        // key_a 应有值
        prop_assert_eq!(select_by_id(&rt, &db, id_a), Some(val_a));
    }
}

// ═══════════════════════════════════════════════════════════
//  不变量 4 & 5：值不变性 + 有界 key 空间
// ═══════════════════════════════════════════════════════════

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// 批量 Insert 后：
    /// 1. 全表扫描的 key 都在已知插入集合内（无幻影 key）
    /// 2. 每个插入的 key 的值正确
    /// 3. 行数 == 唯一 key 数
    #[test]
    fn prop_bulk_insert_no_phantom_keys(
        keys in prop::collection::vec(0i64..KEY_SPACE, 1..20),
        base_val in 0i64..1000,
    ) {
        let rt = make_rt();
        let dir = tempfile::tempdir().unwrap();
        let db = fresh_db(dir.path());

        // 用 HashMap 记录每个 key 的最终值（后面覆盖前面）
        // vec 可能有重复 key —— 只有首次 Insert 成功，后续重复被拒
        let mut expected: HashMap<i64, i64> = HashMap::new();
        for (i, &k) in keys.iter().enumerate() {
            let v = base_val + i as i64;
            if insert(&rt, &db, k, v) {
                expected.insert(k, v);
            }
            // 重复 key 的 Insert 被拒是正确行为——expected 保留首次值
        }

        // 全表扫描
        let actual = select_all(&rt, &db);

        // 1. 无幻影 key：actual 的每个 key 都在 expected 中
        for &k in actual.keys() {
            prop_assert!(
                expected.contains_key(&k),
                "幻影 key {} 出现在 Select * 但从未 Insert",
                k
            );
        }

        // 2. 行数 == 唯一 key 数
        prop_assert_eq!(
            actual.len(),
            expected.len(),
            "Select * 行数 != 唯一 key 数（存在丢行或重复行）"
        );

        // 3. 每个值正确
        for (&k, &v) in &expected {
            prop_assert_eq!(
                actual.get(&k),
                Some(&v),
                "key {} 的值失配", k
            );
        }
    }
}
