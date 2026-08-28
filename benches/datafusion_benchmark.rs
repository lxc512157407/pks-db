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
use pks_db::auth::Principal;
use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::datafusion::{PksSessionContext, PksSqlRouter};
use pks_db::engine::{PksDb, PksDbBuilder};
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
                ..Default::default()
            },
            FieldDef {
                name: "age".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "email".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn orders_entity() -> EntityDef {
    EntityDef {
        table_name: "orders".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "user_id".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "product".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "amount".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 建库 + 建表 + 灌入 ROWS 行数据。
fn setup() -> Arc<PksDb> {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    // F1 后 RBAC fail-closed（匿名仅 Select）：DDL/DML 以超管身份执行（dual_engine_probe_tests 同模式）
    scope_with_auth_sync(Some(Principal::super_admin("bench")), None, || {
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
    });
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
            let _ = rt
                .block_on(router.execute(black_box(sql)))
                .expect("execute");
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
            let _ = rt
                .block_on(router.execute(black_box(sql)))
                .expect("execute");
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
            let _ = rt
                .block_on(router.execute(black_box(sql)))
                .expect("execute");
        });
    });
}

const LARGE_ROWS: i64 = 5000;

/// 投影下推（#2）验证：直接经 PksSessionContext（不经 router），对比单列投影 vs 全列扫描。
/// BitcaskBackend 的 scan_projected 用 deserialize_row_projected_opt 只反序列化所需字段，
/// 故单列查询应明显快于全列扫描。filter 下推的行级剪枝收益需 PaxBackend（列存+zone map），此处不体现。
fn bench_projection_pushdown(c: &mut Criterion) {
    let rt = Runtime::new().expect("tokio rt");
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    scope_with_auth_sync(Some(Principal::super_admin("bench")), None, || {
        db.create_table(users_entity()).expect("create users");
        for i in 1..=LARGE_ROWS {
            db.execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: json!({"id": i, "name": format!("user{i}"), "age": i, "email": format!("u{i}@x.com")}),
                ..Default::default()
            })
            .expect("insert");
        }
    });
    let ctx = PksSessionContext::new(&db);
    let one_col = "SELECT email FROM users";
    let all_cols = "SELECT * FROM users";
    c.bench_function("projection_1col_scan_projected", |b| {
        b.iter(|| {
            let _ = rt.block_on(ctx.sql(black_box(one_col))).expect("sql");
        });
    });
    c.bench_function("projection_all_cols_full_scan", |b| {
        b.iter(|| {
            let _ = rt.block_on(ctx.sql(black_box(all_cols))).expect("sql");
        });
    });
}

/// filter 下推（#1）在 PaxBackend 列存上的收益验证。
/// status 为 indexed 字符串列（10 个 distinct 值）；flush 后数据封存入块（带 bloom/zone map）。
/// `WHERE status='s5'`（等值下推，~1/10 行）应比全表扫快——若 PaxBackend 块级 bloom 剪枝生效。
fn bench_pax_filter_pushdown(c: &mut Criterion) {
    let rt = Runtime::new().expect("tokio rt");
    let db = PksDbBuilder::memory()
        .with_engine("pax")
        .build()
        .expect("pax build");
    scope_with_auth_sync(Some(Principal::super_admin("bench")), None, || {
        db.create_table(EntityDef {
            table_name: "users".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    nullable: false,
                    ..Default::default()
                },
                FieldDef {
                    name: "status".into(),
                    field_type: FieldType::String,
                    indexed: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        })
        .expect("create");
        for i in 0..LARGE_ROWS {
            db.execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "users".into(),
                data: json!({"id": i, "status": format!("s{}", i % 10)}),
                ..Default::default()
            })
            .expect("insert");
        }
    });
    db.flush().expect("flush"); // 封存入块，让块级过滤可见
    let ctx = PksSessionContext::new(&db);
    let selective = "SELECT count(*) FROM users WHERE status = 's5'";
    let full = "SELECT count(*) FROM users";
    c.bench_function("pax_eq_pushdown_selective", |b| {
        b.iter(|| {
            let _ = rt.block_on(ctx.sql(black_box(selective))).expect("sql");
        });
    });
    c.bench_function("pax_full_scan", |b| {
        b.iter(|| {
            let _ = rt.block_on(ctx.sql(black_box(full))).expect("sql");
        });
    });
}

/// range filter 下推在 PaxBackend 列存上的收益验证（zone-map 块剪枝路径，区别于 eq 的 bloom）。
/// val 为数值 zone_map 列、顺序写入（每块覆盖连续区间，zone map min/max 可剪枝）。
/// `WHERE val >= 4950`（选择性范围，~50/5000 行）应比全表扫快——若 zone-map 块级剪枝 + 逐行过滤生效。
fn bench_pax_range_pushdown(c: &mut Criterion) {
    let rt = Runtime::new().expect("tokio rt");
    let db = PksDbBuilder::memory()
        .with_engine("pax")
        .build()
        .expect("pax build");
    scope_with_auth_sync(Some(Principal::super_admin("bench")), None, || {
        db.create_table(EntityDef {
            table_name: "metrics".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    nullable: false,
                    ..Default::default()
                },
                FieldDef {
                    name: "val".into(),
                    field_type: FieldType::I64,
                    zone_map: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        })
        .expect("create");
        for i in 0..LARGE_ROWS {
            db.execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "metrics".into(),
                data: json!({"id": i, "val": i}), // 顺序值：每块覆盖连续区间
                ..Default::default()
            })
            .expect("insert");
        }
    });
    db.flush().expect("flush");
    let ctx = PksSessionContext::new(&db);
    let selective = "SELECT count(*) FROM metrics WHERE val >= 4950";
    let full = "SELECT count(*) FROM metrics";
    c.bench_function("pax_range_pushdown_selective", |b| {
        b.iter(|| {
            let _ = rt.block_on(ctx.sql(black_box(selective))).expect("sql");
        });
    });
    c.bench_function("pax_range_full_scan", |b| {
        b.iter(|| {
            let _ = rt.block_on(ctx.sql(black_box(full))).expect("sql");
        });
    });
}

/// 工作项2：同一简单查询（无过滤全表扫 + 单列投影）的 DSQP 路 vs DataFusion 路 A/B 对比。
///
/// 每 iter 清两路缓存（db.clear_cache() 清 DSQP result/plan 缓存；router.cache()
/// .invalidate_all() 清 DF 执行缓存），强制测"首次执行"成本。在多档行数下跑出交叉点，
/// 交叉点即为 router 成本感知路由的 ROW_THRESHOLD——超过该行数则不转 DSQP（DSQP 走
/// Bitcask 行存逐行扫，DF 走列存向量化，大表上 DF 更快）。
///
/// 运行：`cargo bench --features manual-bench,sql-full --bench datafusion_benchmark -- dsqp_vs_datafusion`
fn bench_dsqp_vs_datafusion(c: &mut Criterion) {
    let rt = Runtime::new().expect("tokio rt");
    let mut group = c.benchmark_group("dsqp_vs_datafusion_full_scan");
    for &rows in &[500i64, 5_000, 50_000] {
        let db = Arc::new(PksDb::open_memory().expect("open_memory"));
        scope_with_auth_sync(Some(Principal::super_admin("bench")), None, || {
            db.create_table(users_entity()).expect("create users");
            for i in 1..=rows {
                db.execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "users".into(),
                    data: json!({"id": i, "name": format!("user{i}"), "age": i, "email": format!("u{i}@x.com")}),
                    ..Default::default()
                })
                .expect("insert");
            }
        });
        let router = PksSqlRouter::new(Arc::clone(&db));
        let ctx = PksSessionContext::new(&db);
        // 无过滤全表扫 + 单列投影：DSQP 转 scan_projected，DF 走 TableProvider scan
        let sql = "SELECT email FROM users";

        group.bench_function(format!("rows_{rows}/dsqp_path"), |b| {
            b.iter(|| {
                db.clear_cache(); // 清 DSQP result/plan 缓存 → 强制首次执行
                router.cache().invalidate_all(); // 清 DF 缓存，避免跨路污染
                let _ = rt
                    .block_on(router.execute(black_box(sql)))
                    .expect("dsqp path");
            });
        });
        group.bench_function(format!("rows_{rows}/datafusion_path"), |b| {
            b.iter(|| {
                router.cache().invalidate_all(); // 清 DF 执行缓存 → 强制首次执行
                let _ = rt.block_on(ctx.sql(black_box(sql))).expect("df path");
            });
        });
    }
    group.finish();
}

criterion_group!(
    benches,
    bench_dsqp_simple,
    bench_dsqp_vs_datafusion,
    bench_datafusion_join_first,
    bench_datafusion_join_cache_hit,
    bench_projection_pushdown,
    bench_pax_filter_pushdown,
    bench_pax_range_pushdown
);
criterion_main!(benches);
