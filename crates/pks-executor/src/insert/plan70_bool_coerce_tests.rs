//! plan70 前哨（2026-10-24）：Bool 列 schema 驱动强转——
//! `bool 'True'` 翻译层以文本进 Bool 列，此前无强转段静默落 NULL 假行
//! （pg-regress boolean.slt:198 BOOLTBL1 三行全 NULL 实锚）。
//! PG cast 全谱 + 非法文本报错拒行。
use super::super::DsqpExecutor;
use crate::entity::{EntityDef, FieldDef, FieldType};
use crate::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

fn bool_executor() -> DsqpExecutor {
    let storage = Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    );
    let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
        crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::rbac::RoleRegistry::default(),
        )),
    ));
    let entity = EntityDef {
        table_name: "boolt".into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "f1".into(), field_type: FieldType::Bool, ..Default::default() },
        ],
        ..Default::default()
    };
    e.entity_graph.insert("boolt".into(), entity.clone());
    let _ = e.storage.create_table(&entity);
    e
}

fn ins(id: i64, f1: serde_json::Value) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "boolt".into(),
        via: HashMap::new(),
        data: json!([{"id": id, "f1": f1}]),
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
fn bool_text_full_spectrum_coerced() {
    let e = bool_executor();
    as_admin(&e, |e| {
        let cases: [(i64, &str, bool); 14] = [
            (1, "t", true), (2, "True", true), (3, "TRUE", true), (4, "true", true),
            (5, "yes", true), (6, "y", true), (7, "on", true), (8, "1", true),
            (9, "f", false), (10, "F", false), (11, "False", false), (12, "no", false),
            (13, "off", false), (14, "0", false),
        ];
        for (id, txt, _want) in cases {
            let resp = e.execute(&ins(id, json!(txt))).expect("insert");
            assert!(resp.error.is_none(), "id={id} txt={txt} err={:?}", resp.error);
        }
        let rows = e.storage.scan("boolt").unwrap();
        assert_eq!(rows.len(), 14, "全部 14 行落库");
        for r in &rows {
            let id = r.get("id").and_then(|v| v.as_i64()).unwrap();
            let want = cases.iter().find(|(i, ..)| *i == id).unwrap().2;
            let got = r.get("f1").and_then(|v| v.as_bool());
            assert_eq!(got, Some(want), "id={id} 文本应按 PG 全谱转 Bool");
        }
    });
}

#[test]
fn bool_invalid_text_rejected_not_silent_null() {
    let e = bool_executor();
    as_admin(&e, |e| {
        let err = e.execute(&ins(99, json!("maybe"))).unwrap_err();
        assert!(
            format!("{err}").contains("invalid input syntax for type boolean"),
            "非法文本必须报错拒行: {err}"
        );
        assert_eq!(e.storage.scan("boolt").unwrap().len(), 0, "拒行不落库");
    });
}
