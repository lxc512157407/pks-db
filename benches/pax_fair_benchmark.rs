/// PAX 后端公平基准测试
///
/// 通过公开 DSQP 接口测试内存数据库读写路径，避免依赖已移除的外部 emdb。
use criterion::{Criterion, black_box, criterion_group, criterion_main};
use pks_db::auth::Principal;
use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::engine::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType, NamespaceMode};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::collections::HashMap;

fn create_users_table(db: &PksDb) {
    db.create_table(EntityDef {
        table_name: "users".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "score".into(),
                field_type: FieldType::F64,
                indexed: true,
                ..Default::default()
            },
        ],
        relations: HashMap::new(),
        mode: NamespaceMode::Region,
    })
    .unwrap();
}

fn setup_db(rows: usize) -> PksDb {
    let db = PksDb::open_memory().unwrap();
    // F1 后 RBAC fail-closed（匿名仅 Select）：bench 的 DDL/DML 以超管身份执行，
    // 授权闸门对所有被测路径公平、不进计时口径（dual_engine_probe_tests 同模式）
    scope_with_auth_sync(Some(Principal::super_admin("bench")), None, || {
        create_users_table(&db);
        for i in 0..rows {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: json!({"id": i as i64 + 1, "name": format!("user_{i}"), "score": i as f64}),
                ..Default::default()
            };
            db.execute(&req).unwrap();
        }
    });
    db
}

fn bench_pax_insert(c: &mut Criterion) {
    let db = setup_db(0);
    let mut id = 1i64;
    scope_with_auth_sync(Some(Principal::super_admin("bench")), None, || {
        c.bench_function("pax_insert", |b| {
            b.iter(|| {
                let req = DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"id": id, "name": format!("user_{id}"), "score": id as f64}),
                    ..Default::default()
                };
                id += 1;
                black_box(db.execute(black_box(&req)).unwrap());
            });
        });
    });
}

fn bench_pax_select(c: &mut Criterion) {
    let db = setup_db(1_000);
    c.bench_function("pax_select_filtered", |b| {
        b.iter(|| {
            let req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("score".into(), json!({"$gt": 900.0}))]),
                ..Default::default()
            };
            black_box(db.execute(black_box(&req)).unwrap());
        });
    });
}

criterion_group!(benches, bench_pax_insert, bench_pax_select);
criterion_main!(benches);
