//! DataFusion 集成性能基准（Phase 4 §4.3）
//!
//! 对比三条路径的端到端开销：
//! - `dsqp_simple_select`：简单 SELECT 走 DSQP 直译执行
//! - `datafusion_join_first`：复杂 JOIN 首次走 DataFusion（每次 invalidate 强制冷启动）
//! - `datafusion_join_cache_hit`：复杂 JOIN 命中执行缓存
//!
//! 预期：cache_hit << join_first；dsqp_simple 最快（无 DataFusion 开销）。
//!
//! 运行：`cargo bench --features manual-bench,sql-full --bench datafusion_benchmark`

use criterion::{Criterion, black_box, criterion_group, criterion_main};
use pks_db::datafusion::PksSqlRouter;
use pks_db::engine::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::sync::Arc;
use tokio::runtime::Runtime;

const ROWS: i64 = 500;

fn users_entity() -> EntityDef {
    EntityDef {
        table_name: "users".into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, nullable: false, ..Default::default() },
            FieldDef { name: "name".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "age".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "email".into(), field_type: FieldType::String, ..Default::default() },
        ],
        ..Default::default()
    }
}

fn orders_entity() -> EntityDef {
    EntityDef {
        table_name: "orders".into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, nullable: false, ..Default::default() },
            FieldDef { name: "user_id".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "product".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "amount".into(), field_type: FieldType::F64, ..Default::default() },
        ],
        ..Default::default()
    }
}

/// 建库 + 建表 + 灌入 ROWS 行数据。
fn setup() -> Arc<PksDb> {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    db.create_table(users_entity()).expect("create users");
    db.create_table(orders_entity()).expect("create orders");
    for i in 1..=ROWS {
        db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".into(),
            data: json!({"id": i, "name": format!("user{i}"), "age": i, "email": format!("u{i}@x")}),
            ..Default::default()
        })
        .expect("insert user");
        db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "orders".into(),
            data: json!({"id": 1000 + i, "user_id": i, "product": format!("p{i}"), "amount": (i as f64) * 1.5}),
            ..Default::default()
        })
        .expect("insert order");
    }
    db
}

fn bench_dsqp_simple(c: &mut Criterion) {
    let rt = Runtime::new().expect("tokio rt");
    let db = setup();
    let router = PksSqlRouter::new(Arc::clone(&db));
    // age 远超数据范围 → 0 命中，隔离路径开销
    let sql = "SELECT * FROM users WHERE age > 1000000";
    c.bench_function("dsqp_simple_select", |b| {
        b.iter(|| {
            let _ = rt.block_on(router.execute(black_box(sql))).expect("execute");
        });
    });
}

fn bench_datafusion_join_first(c: &mut Criterion) {
    let rt = Runtime::new().expect("tokio rt");
    let db = setup();
    let router = Arc::new(PksSqlRouter::new(Arc::clone(&db)));
    let sql = "SELECT u.name, o.product FROM users u JOIN orders o ON u.id = o.user_id WHERE u.age > 1000000";
    c.bench_function("datafusion_join_first", |b| {
        b.iter(|| {
            router.cache().invalidate_all(); // 强制冷启动
            let _ = rt.block_on(router.execute(black_box(sql))).expect("execute");
        });
    });
}

fn bench_datafusion_join_cache_hit(c: &mut Criterion) {
    let rt = Runtime::new().expect("tokio rt");
    let db = setup();
    let router = Arc::new(PksSqlRouter::new(Arc::clone(&db)));
    let sql = "SELECT u.name, o.product FROM users u JOIN orders o ON u.id = o.user_id WHERE u.age > 1000000";
    // 预热缓存
    let _ = rt.block_on(router.execute(sql)).expect("prime");
    c.bench_function("datafusion_join_cache_hit", |b| {
        b.iter(|| {
            let _ = rt.block_on(router.execute(black_box(sql))).expect("execute");
        });
    });
}

criterion_group!(benches, bench_dsqp_simple, bench_datafusion_join_first, bench_datafusion_join_cache_hit);
criterion_main!(benches);
