//! insert_deep_tests（自 insert.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use crate::protocol::operation::DsqpOperation;
use crate::protocol::DsqpRequest;
use crate::DsqpExecutor;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

fn executor() -> DsqpExecutor {
    let storage = Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    );
    let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
        crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::rbac::RoleRegistry::default(),
        )),
    ));
    let entity = EntityDef {
        table_name: "ins".into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
        ],
        ..Default::default()
    };
    e.entity_graph.insert("ins".into(), entity.clone());
    let _ = e.storage.create_table(&entity);
    e
}

fn ins_req(op: DsqpOperation, data: serde_json::Value) -> DsqpRequest {
    DsqpRequest {
        operation: op,
        table: "ins".into(),
        via: HashMap::new(),
        data,
        ..Default::default()
    }
}

fn as_admin<F, T>(e: &DsqpExecutor, f: F) -> T
where
    F: FnOnce(&DsqpExecutor) -> T,
{
    crate::auth::principal_context::scope_with_auth_sync(
        Some(crate::auth::Principal::super_admin("root")),
        None,
        || f(e),
    )
}

#[test]
fn insert_array_form_bulk() {
    let e = executor();
    as_admin(&e, |e| {
        // data 数组形态：3 行批量
        let r = ins_req(
            DsqpOperation::Insert,
            json!([{"id": 1, "v": 10}, {"id": 2, "v": 20}, {"id": 3, "v": 30}]),
        );
        let resp = e.execute(&r).expect("数组批量");
        assert!(resp.error.is_none(), "{:?}", resp.error);
        assert_eq!(e.storage.scan("ins").unwrap().len(), 3);
    })
}

#[test]
fn insert_object_form_single() {
    let e = executor();
    as_admin(&e, |e| {
        let r = ins_req(DsqpOperation::Insert, json!({"id": 9, "v": 99}));
        let resp = e.execute(&r).expect("对象单行");
        assert!(resp.error.is_none());
        assert_eq!(e.storage.scan("ins").unwrap().len(), 1);
    })
}

#[test]
fn insert_duplicate_pk_rejected() {
    // 实际行为：同主键二插报 DuplicateKey（非覆盖——覆盖是 UPSERT 职责；
    // insert.rs 内注释"相同主键覆盖"与行为不符，台账备注注释过时）
    let e = executor();
    as_admin(&e, |e| {
        let r1 = ins_req(DsqpOperation::Insert, json!({"id": 5, "v": 1}));
        assert!(e.execute(&r1).is_ok());
        let r2 = ins_req(DsqpOperation::Insert, json!({"id": 5, "v": 2}));
        let err = e.execute(&r2).unwrap_err();
        assert!(err.to_string().contains("Duplicate primary key"), "{err}");
        assert_eq!(e.storage.scan("ins").unwrap().len(), 1, "原行保留");
    })
}

#[test]
fn bulk_insert_limit_enforced() {
    let e = executor();
    as_admin(&e, |e| {
        // spec §10.3.4：单次 insert 上限 10000
        let rows: Vec<_> = (0..10_001)
            .map(|i| json!({"id": i, "v": i}))
            .collect();
        let r = ins_req(DsqpOperation::Insert, serde_json::Value::Array(rows));
        let err = e.execute(&r).unwrap_err();
        assert!(err.to_string().contains("exceeds limit"), "{err}");
    })
}

#[test]
fn upsert_insert_then_update_branches() {
    let e = executor();
    as_admin(&e, |e| {
        // 首次：不存在 → inserted 分支
        let r1 = ins_req(DsqpOperation::Upsert, json!({"id": 7, "v": 100}));
        let resp1 = e.execute(&r1).expect("upsert insert 分支");
        let s1 = serde_json::to_string(&resp1.data).unwrap();
        assert!(s1.contains("inserted"), "{s1}");

        // 二次：存在 → updated 分支（§2.1 wire 形态：主键在 data）
        let r2 = ins_req(DsqpOperation::Upsert, json!({"id": 7, "v": 200}));
        let resp2 = e.execute(&r2).expect("upsert update 分支");
        let s2 = serde_json::to_string(&resp2.data).unwrap();
        assert!(s2.contains("updated") || s2.contains("200"), "{s2}");
        assert_eq!(e.storage.scan("ins").unwrap().len(), 1, "upsert 不增行");
    })
}

#[test]
fn bulk_upsert_routes() {
    let e = executor();
    as_admin(&e, |e| {
        let r = ins_req(
            DsqpOperation::BulkUpsert,
            json!([{"id": 1, "v": 1}, {"id": 2, "v": 2}]),
        );
        let resp = e.execute(&r).expect("bulk upsert");
        assert!(resp.error.is_none(), "{:?}", resp.error);
        assert_eq!(e.storage.scan("ins").unwrap().len(), 2);
    })
}

#[test]
fn insert_empty_rows_ok() {
    let e = executor();
    as_admin(&e, |e| {
        // 空数组：Ok + total=0（不报错）
        let r = ins_req(DsqpOperation::Insert, json!([]));
        let resp = e.execute(&r).expect("空批");
        assert_eq!(resp.total, Some(0));
    })
}

// ── plan51 P1：自动提交直灌 insert_many_binary ────────────────────

/// 批内重复 key 显式拒绝（对齐 PG COPY FROM 默认语义）。
/// 构造手法：表无主键列 → prepare_row_for_insert 走 next_nopk_keys 恒新键，
/// 无法制造批内撞键；故走有 PK 表 + 两行同 id——ensure_pk_unique 只查
/// "键 vs 既有存储"，批内两行同 key 两次都放行，检查点落在
/// persist_insert_batch 的批内查重。
#[test]
fn p1_batch_duplicate_key_rejected() {
    let e = executor();
    as_admin(&e, |e| {
        let r = ins_req(
            DsqpOperation::Insert,
            json!([{"id": 5, "v": 1}, {"id": 5, "v": 2}]),
        );
        let err = e.execute(&r).unwrap_err();
        assert!(
            err.to_string().contains("duplicate primary key 5"),
            "应报批内重复主键，实得：{err}"
        );
        // 整批拒绝：0 行落盘
        assert_eq!(e.storage.scan("ins").unwrap().len(), 0);
    })
}

/// 直灌路径正常写入 + 读回等价（值/行数与 JSON 路径一致）。
#[test]
fn p1_columnar_insert_roundtrip() {
    let e = executor();
    as_admin(&e, |e| {
        let r = ins_req(
            DsqpOperation::Insert,
            json!([
                {"id": 1, "v": 10},
                {"id": 2, "v": 20},
                {"id": 3, "v": 30}
            ]),
        );
        let resp = e.execute(&r).expect("批量写入");
        assert!(resp.error.is_none(), "{:?}", resp.error);
        let rows = e.storage.scan("ins").unwrap();
        assert_eq!(rows.len(), 3);
        let mut by_key: Vec<(i64, i64)> = rows
            .iter()
            .map(|row| {
                let v = row
                    .values
                    .iter()
                    .zip(row.field_names.iter())
                    .find(|(_, n)| n.as_str() == "v")
                    .and_then(|(cv, _)| match cv {
                        crate::storage::pks_backend::CompactValue::I64(i) => Some(*i),
                        _ => None,
                    })
                    .unwrap_or(-1);
                (row.key, v)
            })
            .collect();
        by_key.sort();
        assert_eq!(by_key, vec![(1, 10), (2, 20), (3, 30)]);
    })
}

/// 对既有 key 的重复 insert 仍被 ensure_pk_unique 拒（上游关卡不受直灌影响）。
#[test]
fn p1_existing_key_still_rejected() {
    let e = executor();
    as_admin(&e, |e| {
        let _ = e
            .execute(&ins_req(DsqpOperation::Insert, json!({"id": 1, "v": 10})))
            .unwrap();
        let err = e
            .execute(&ins_req(DsqpOperation::Insert, json!({"id": 1, "v": 99})))
            .unwrap_err();
        assert!(
            err.to_string().contains("already exists"),
            "既有 key 应被 ensure_pk_unique 拒，实得：{err}"
        );
        assert_eq!(e.storage.scan("ins").unwrap().len(), 1);
    })
}

/// 2026-09-26 回归锚（MTR 语料三分法 55 处读侧炸选同族）：NOT NULL 列
/// 缺列且无 DEFAULT 的 INSERT 此前静默落 NULL（存储短行读侧补 Null），
/// SELECT 物化即炸 non-nullable contains nulls——代码补齐 09-08 注释
/// 已声称的拒绝语义（注释撒谎同款翻车）。
#[test]
fn insert_missing_not_null_without_default_rejected() {
    let e = executor();
    as_admin(&e, |e| {
        // 追加 NOT NULL 无 DEFAULT 列的表（harness 的 ins.v 是 nullable）
        let entity = EntityDef {
            table_name: "nn".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "v".into(), field_type: FieldType::I64, nullable: false, ..Default::default() },
            ],
            ..Default::default()
        };
        e.entity_graph.insert("nn".into(), entity.clone());
        let _ = e.storage.create_table(&entity);

        // 违约：缺 v 列（无 DEFAULT）→ 拒绝
        let err = e
            .execute(&ins_req_t("nn", json!({"id": 1})))
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("NOT NULL constraint failed: nn.v"),
            "缺列无 DEFAULT 应被拒，实得：{err}"
        );

        // 正例：带全列 → 正常
        let resp = e
            .execute(&ins_req_t("nn", json!({"id": 1, "v": 7})))
            .unwrap();
        assert!(resp.error.is_none(), "{:?}", resp.error);
        assert_eq!(e.storage.scan("nn").unwrap().len(), 1);
    })
}

fn ins_req_t(table: &str, data: serde_json::Value) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Insert,
        table: table.into(),
        via: HashMap::new(),
        data,
        ..Default::default()
    }
}

// 显式事务分支（buffer_insert 工作集缓冲）代码未动，
// 既有 insert_txn / OCC 深测覆盖，不重复造测试。

// ─── upsert 更新分支约束强制回归（2026-10-01：此前更新分支绕过全部约束）───
// 与 update_main 同口径：UNIQUE（合并行、排除自身）、CHECK（合并后完整行）、
// 外键（子表侧）。DoNothing 不写入天然豁免。

mod upsert_constraint_tests {
    use super::*;
    use crate::protocol::operation::DsqpOperation;
    use pks_common::entity::{
        CheckConstraint, EntityDef, FieldDef, FieldType, ForeignKeyConstraint, IndexKeyPart,
        IndexMeta,
    };

    fn constrained_executor() -> DsqpExecutor {
        let storage = Arc::new(
            pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
        );
        let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
            crate::auth::rbac::RbacAuthorizer::new(Arc::new(
                crate::auth::rbac::RoleRegistry::default(),
            )),
        ));
        let mut entity = EntityDef {
            table_name: "uc".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "email".into(), field_type: FieldType::String, ..Default::default() },
                FieldDef { name: "age".into(), field_type: FieldType::I64, ..Default::default() },
            ],
            ..Default::default()
        };
        // UNIQUE(email) + CHECK(age >= 0) + FK(dept → dept.id)
        entity.indexes.insert(
            "uniq_uc_email".into(),
            IndexMeta {
                name: "uniq_uc_email".into(),
                table: "uc".into(),
                keys: vec![IndexKeyPart::Column("email".into())],
                unique: true,
                include: vec![],
                predicate: None,
                using: None,
                with_options: HashMap::new(),
                concurrently: false,
            },
        );
        entity.checks.insert(
            "chk_uc_age".into(),
            CheckConstraint { name: "chk_uc_age".into(), expr: "age >= 0".into() },
        );
        entity.foreign_keys.insert(
            "fk_uc_dept".into(),
            ForeignKeyConstraint {
                name: "fk_uc_dept".into(),
                columns: vec!["dept".into()],
                ref_table: "dept".into(),
                ref_columns: vec!["id".into()],
                on_delete: pks_common::entity::ReferentialAction::default(),
                on_update: pks_common::entity::ReferentialAction::default(),
                ..Default::default()
            },
        );
        let mut dept = EntityDef {
            table_name: "dept".into(),
            fields: vec![FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() }],
            ..Default::default()
        };
        dept.fields.push(FieldDef { name: "dept".into(), field_type: FieldType::I64, ..Default::default() });
        // 表 schema 加 dept 列（FK 引用）
        entity.fields.push(FieldDef { name: "dept".into(), field_type: FieldType::I64, ..Default::default() });
        e.entity_graph.insert("uc".into(), entity.clone());
        e.entity_graph.insert("dept".into(), dept.clone());
        let _ = e.storage.create_table(&entity);
        let _ = e.storage.create_table(&dept);
        // 父表 dept: id=1 存在
        let _ = e.storage.replace_binary(
            "dept",
            1,
            &[pks_common::value::CompactValue::I64(1), pks_common::value::CompactValue::I64(1)],
        );
        // 既有行：id=1, email=a@x, age=20, dept=1
        let _ = e.storage.replace_binary(
            "uc",
            1,
            &[
                pks_common::value::CompactValue::I64(1),
                pks_common::value::CompactValue::String("a@x".into()),
                pks_common::value::CompactValue::I64(20),
                pks_common::value::CompactValue::I64(1),
            ],
        );
        // 既有行：id=2, email=b@x, age=30, dept=1
        let _ = e.storage.replace_binary(
            "uc",
            2,
            &[
                pks_common::value::CompactValue::I64(2),
                pks_common::value::CompactValue::String("b@x".into()),
                pks_common::value::CompactValue::I64(30),
                pks_common::value::CompactValue::I64(1),
            ],
        );
        e
    }

    fn up_req(data: serde_json::Value, clause: Option<pks_common::protocol_types::request::UpsertClause>) -> DsqpRequest {
        DsqpRequest {
            operation: DsqpOperation::Upsert,
            table: "uc".into(),
            via: HashMap::new(),
            data,
            upsert: clause,
            ..Default::default()
        }
    }

    #[test]
    fn upsert_update_branch_rejects_unique_violation() {
        let e = constrained_executor();
        crate::auth::principal_context::scope_with_auth_sync(
            Some(crate::auth::Principal::super_admin("root")),
            None,
            || {
                // 冲突 id=1 存在 → 走更新分支；把 email 改成行 2 已占的 b@x → UNIQUE 违例须拒
                let err = e
                    .execute(&up_req(
                        json!({"id": 1, "email": "b@x", "age": 25, "dept": 1}),
                        None,
                    ))
                    .unwrap_err();
                assert!(
                    err.to_string().contains("uniq_uc_email"),
                    "upsert 更新分支 UNIQUE 违例须拒: {err}"
                );
                // 原行未动
                let row = e.storage.get("uc", 1).unwrap().unwrap();
                let m: HashMap<String, serde_json::Value> =
                    row.iter().map(|(k, v)| (k.to_string(), v.to_json_value())).collect();
                assert_eq!(m["email"], json!("a@x"), "违例写入不得生效");
            },
        );
    }

    #[test]
    fn upsert_update_branch_rejects_check_violation() {
        let e = constrained_executor();
        crate::auth::principal_context::scope_with_auth_sync(
            Some(crate::auth::Principal::super_admin("root")),
            None,
            || {
                // 合并行 age=-5 违 CHECK(age >= 0)（PATCH 合并后完整行判定）
                let err = e
                    .execute(&up_req(json!({"id": 1, "age": -5}), None))
                    .unwrap_err();
                assert!(
                    err.to_string().contains("chk_uc_age"),
                    "upsert 更新分支 CHECK 违例须拒: {err}"
                );
            },
        );
    }

    #[test]
    fn upsert_update_branch_rejects_fk_orphan() {
        let e = constrained_executor();
        crate::auth::principal_context::scope_with_auth_sync(
            Some(crate::auth::Principal::super_admin("root")),
            None,
            || {
                // dept=99 父表不存在 → FK 违例须拒
                let err = e
                    .execute(&up_req(json!({"id": 1, "dept": 99}), None))
                    .unwrap_err();
                assert!(
                    err.to_string().contains("fk_uc_dept"),
                    "upsert 更新分支 FK 孤儿须拒: {err}"
                );
            },
        );
    }

    #[test]
    fn upsert_update_branch_compliant_write_passes() {
        let e = constrained_executor();
        crate::auth::principal_context::scope_with_auth_sync(
            Some(crate::auth::Principal::super_admin("root")),
            None,
            || {
                // 合法更新（保持 email 不撞、age 合法、dept 存在）
                let resp = e
                    .execute(&up_req(json!({"id": 1, "age": 26, "dept": 1, "email": "a@x"}), None))
                    .unwrap();
                assert!(resp.error.is_none(), "{:?}", resp.error);
                let row = e.storage.get("uc", 1).unwrap().unwrap();
                let m: HashMap<String, serde_json::Value> =
                    row.iter().map(|(k, v)| (k.to_string(), v.to_json_value())).collect();
                assert_eq!(m["age"], json!(26), "合法 upsert 更新应生效");
            },
        );
    }

    #[test]
    fn upsert_do_nothing_bypasses_constraints() {
        let e = constrained_executor();
        crate::auth::principal_context::scope_with_auth_sync(
            Some(crate::auth::Principal::super_admin("root")),
            None,
            || {
                // DoNothing：即便值违反约束也不写入（原样返回），无约束错误
                let resp = e
                    .execute(&up_req(
                        json!({"id": 1, "age": -5}),
                        Some(pks_common::protocol_types::request::UpsertClause::DoNothing),
                    ))
                    .unwrap();
                assert!(
                    resp.error.is_none(),
                    "DoNothing 不写入不应触发约束: {:?}",
                    resp.error
                );
                let row = e.storage.get("uc", 1).unwrap().unwrap();
                let m: HashMap<String, serde_json::Value> = row
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_json_value()))
                    .collect();
                assert_eq!(m["age"], json!(20), "原行保持不动");
            },
        );
    }
}
                

/// 案3 最小复现（2026-10-23 交互轮）：agent_meeting_rebook 5 步序列的
/// executor 层直排——ins(1,60)→del(1)→ins(1,90)→select→ins(1,1,expect=error)。
/// 判定：第 5 步 PK 重复 insert 应被拒（DuplicateKey）——若吞下即实锤通道级漏检。
#[test]
fn case3_pk_duplicate_del_reins_sequence() {
    let e = executor();
    as_admin(&e, |e| {
        // 步骤 1：ins(1,60)
        let r1 = e.execute(&ins_req(DsqpOperation::Insert, json!({"id": 1, "v": 60})));
        assert!(r1.is_ok(), "step1 ins(1,60) 应成功: {:?}", r1.err());
        // 步骤 2：del(1)
        let r2 = e.execute(&DsqpRequest {
            operation: DsqpOperation::Delete,
            table: "ins".into(),
            via: HashMap::new(),
            filters: json!({"id": 1}).as_object().map(|m| {
                m.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
            }).unwrap_or_default(),
            ..Default::default()
        });
        assert!(r2.is_ok(), "step2 del(1) 应成功: {:?}", r2.err());
        // 步骤 3：ins(1,90)（删后重插同 key）
        let r3 = e.execute(&ins_req(DsqpOperation::Insert, json!({"id": 1, "v": 90})));
        assert!(r3.is_ok(), "step3 ins(1,90) 删后重插应成功: {:?}", r3.err());
        // 行数前置：此时恰 1 行（id=1, v=90）
        assert_eq!(e.storage.scan("ins").unwrap().len(), 1, "step3 后应恰 1 行");
        // 步骤 5：ins(1,1)——重复 PK，期望拒绝
        let r5 = e.execute(&ins_req(DsqpOperation::Insert, json!({"id": 1, "v": 1})));
        match r5 {
            Ok(_) => panic!(
                "案3 实锤：重复 PK ins(1,1) 被吞（行数={}）——insert 通道漏检",
                e.storage.scan("ins").unwrap().len()
            ),
            Err(err) => assert!(
                err.to_string().contains("Duplicate"),
                "step5 应报 Duplicate 类错误，实际: {err}"
            ),
        }
        assert_eq!(e.storage.scan("ins").unwrap().len(), 1, "原行保留");
    })
}

/// 案3 变量缩小：delete 参与是否是漏检必要条件。
/// A：ins(1)→del(1)→ins(1)（删后单次重插）—— 应成功（合法删除重插）
/// B：ins(1)→del(1)→ins(1)→ins(1)（删后重插再插）—— 应拒绝（A 已实锤吞）
/// C：ins(1)→ins(1)（无删双插）—— 应拒绝（既有 insert_duplicate_pk_rejected 已证）
#[test]
fn case3_pk_duplicate_variable_isolation() {
    let e = executor();
    as_admin(&e, |e| {
        // A：删后单次重插（合法路径，必须继续成功）
        assert!(e.execute(&ins_req(DsqpOperation::Insert, json!({"id": 1, "v": 60}))).is_ok());
        let d = DsqpRequest {
            operation: DsqpOperation::Delete,
            table: "ins".into(),
            via: HashMap::new(),
            filters: json!({"id": 1}).as_object().map(|m| {
                m.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
            }).unwrap_or_default(),
            ..Default::default()
        };
        assert!(e.execute(&d).is_ok());
        let a = e.execute(&ins_req(DsqpOperation::Insert, json!({"id": 1, "v": 90})));
        println!("[A] del→ins 成功? {}（必须 true）", a.is_ok());
        assert!(a.is_ok(), "删后重插是合法序列，不能被误拒");
        // B：紧接着再插同 key —— 应拒
        let b = e.execute(&ins_req(DsqpOperation::Insert, json!({"id": 1, "v": 1})));
        println!("[B] err={:?}", b.as_ref().err().map(|x| x.to_string()));
        assert!(b.is_err(), "案3 漏检实锤点：B 应拒");
        assert_eq!(e.storage.scan("ins").unwrap().len(), 1);
    })
}

/// 案3 机理：B 步吞掉后，scan 出的行值是 90（覆盖写被拦/写失败静默）还是 1（新值覆盖旧行）？
#[test]
fn case3_pk_duplicate_mechanism_probe() {
    let e = executor();
    as_admin(&e, |e| {
        assert!(e.execute(&ins_req(DsqpOperation::Insert, json!({"id": 1, "v": 60}))).is_ok());
        let d = DsqpRequest {
            operation: DsqpOperation::Delete,
            table: "ins".into(),
            via: HashMap::new(),
            filters: json!({"id": 1}).as_object().map(|m| {
                m.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
            }).unwrap_or_default(),
            ..Default::default()
        };
        assert!(e.execute(&d).is_ok());
        // 删后直查 storage.get——ensure_pk_unique 同款调用
        let g = e.storage.get("ins", 1);
        let g_desc = g.ok().flatten().map(|arc| { let r = arc.as_ref(); (r.key, r.values.to_vec()) });
        println!("[after-del] storage.get(1) = {:?}", g_desc);
        assert!(e.execute(&ins_req(DsqpOperation::Insert, json!({"id": 1, "v": 90}))).is_ok());
        let g2 = e.storage.get("ins", 1);
        let g2_desc = g2.ok().flatten().map(|arc| { let r = arc.as_ref(); (r.key, r.values.to_vec()) });
        println!("[after-reins] storage.get(1) = {:?}", g2_desc);
        let b = e.execute(&ins_req(DsqpOperation::Insert, json!({"id": 1, "v": 1})));
        // 案3 修复后：墓碑被直灌路径清理，get 恢复可见 → ensure_pk_unique 正确拒绝
        assert!(b.is_err(), "案3 回归锚：删后重插再插同 key 必须拒绝");
        assert!(b.err().map(|x| x.to_string().contains("Duplicate")).unwrap_or(false));
        let rows = e.storage.scan("ins").unwrap();
        println!("[B-after] scan len={} rows={:?}", rows.len(), rows.iter().map(|r| (r.key, r.values.to_vec())).collect::<Vec<_>>());
        // get 同点位复测（ensure_pk_unique 的判定依据）
        let g3 = e.storage.get("ins", 1);
        let g3_desc = g3.ok().flatten().map(|arc| { let r = arc.as_ref(); (r.key, r.values.to_vec()) });
        println!("[B-after] storage.get(1) = {:?}", g3_desc);
    })
}
