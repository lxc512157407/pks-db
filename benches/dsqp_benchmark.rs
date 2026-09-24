/// PKS-DB 性能基准测试
use criterion::{Criterion, black_box, criterion_group, criterion_main};
use pks_db::auth::Principal;
use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::engine::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType, NamespaceMode};
use pks_db::protocol::{DsqpOperation, DsqpRequest, OrderBy, SortDirection};
use serde_json::json;
use std::collections::HashMap;

fn setup_db() -> PksDb {
    let db = PksDb::open_memory().unwrap();
    let users = EntityDef {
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
                name: "age".into(),
                field_type: FieldType::I64,
                indexed: true,
                zone_map: true,
                ..Default::default()
            },
            FieldDef {
                name: "status".into(),
                field_type: FieldType::I64,
                indexed: true,
                ..Default::default()
            },
        ],
        relations: HashMap::new(),
        mode: NamespaceMode::Region,
    };
    // F1 后 RBAC fail-closed（匿名仅 Select）：DDL/DML 以超管身份执行（dual_engine_probe_tests 同模式）
    scope_with_auth_sync(Some(Principal::super_admin("bench")), None, || {
        db.create_table(users).unwrap();
    });
    db
}

fn bench_insert(c: &mut Criterion) {
    let db = setup_db();
    scope_with_auth_sync(Some(Principal::super_admin("bench")), None, || {
        c.bench_function("dsqp_insert", |b| {
            b.iter(|| {
                let req = DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"name": "benchmark_user", "age": 25}),
                    ..Default::default()
                };
                black_box(db.execute(black_box(&req)).unwrap());
            });
        });
    });
}

fn bench_select_with_filter(c: &mut Criterion) {
    let db = setup_db();
    // 预插入数据
    scope_with_auth_sync(Some(Principal::super_admin("bench")), None, || {
        for i in 0..100 {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: json!({"name": format!("user_{}", i), "age": i % 50 + 20, "status": i % 3}),
                ..Default::default()
            };
            db.execute(&req).unwrap();
        }
    });

    c.bench_function("dsqp_select_with_filter", |b| {
        b.iter(|| {
            let req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("status".into(), json!(1))]),
                fields: HashMap::from([("users".into(), vec!["name".into(), "age".into()])]),
                ..Default::default()
            };
            black_box(db.execute(black_box(&req)).unwrap());
        });
    });
}

fn bench_select_cached(c: &mut Criterion) {
    let db = setup_db();
    scope_with_auth_sync(Some(Principal::super_admin("bench")), None, || {
        for i in 0..100 {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: json!({"name": format!("user_{}", i), "age": i % 50 + 20}),
                ..Default::default()
            };
            db.execute(&req).unwrap();
        }
    });

    // 预热缓存
    let warmup = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        filters: HashMap::from([("age".into(), json!({"$gt": 40}))]),
        fields: HashMap::from([("users".into(), vec!["name".into()])]),
        ..Default::default()
    };
    db.execute(&warmup).unwrap();

    c.bench_function("dsqp_select_cached", |b| {
        b.iter(|| {
            let req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                filters: HashMap::from([("age".into(), json!({"$gt": 40}))]),
                fields: HashMap::from([("users".into(), vec!["name".into()])]),
                ..Default::default()
            };
            black_box(db.execute(black_box(&req)).unwrap());
        });
    });
}

fn bench_select_with_sort(c: &mut Criterion) {
    let db = setup_db();
    scope_with_auth_sync(Some(Principal::super_admin("bench")), None, || {
        for i in 0..100 {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: json!({"name": format!("user_{}", i), "age": i % 50 + 20}),
                ..Default::default()
            };
            db.execute(&req).unwrap();
        }
    });

    c.bench_function("dsqp_select_with_sort", |b| {
        b.iter(|| {
            let req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: "users".into(),
                order_by: vec![OrderBy {
                    field: "age".into(),
                    direction: SortDirection::Desc,
                    nulls_first: None,
                }],
                pagination: Some(pks_db::protocol::Pagination {
                    limit: 10,
                    offset: 0,
                }),
                ..Default::default()
            };
            black_box(db.execute(black_box(&req)).unwrap());
        });
    });
}

criterion_group!(
    benches,
    bench_insert,
    bench_select_with_filter,
    bench_select_cached,
    bench_select_with_sort,
);
criterion_main!(benches);
