use pks_db::engine::PksDb;
/// PKS-DB 标准性能基准测试 - 第二部分：DSQP 协议层性能
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{
    AggregateField, AggregateFunction, AggregateSpec, DsqpOperation, DsqpRequest, OrderBy,
    Pagination, SortDirection,
};
use serde_json::json;
use std::collections::HashMap;
use std::time::Instant;

fn make_entity() -> EntityDef {
    EntityDef {
        table_name: "users".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                sensitive: false,

                default: None,
                indexed: true,
                zone_map: false,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                primary_key: false,
                nullable: false,
                sensitive: false,

                default: None,
                indexed: false,
                zone_map: false,
                ..Default::default()
            },
            FieldDef {
                name: "score".into(),
                field_type: FieldType::F64,
                primary_key: false,
                nullable: false,
                sensitive: false,

                default: None,
                indexed: false,
                zone_map: false,
                ..Default::default()
            },
            FieldDef {
                name: "age".into(),
                field_type: FieldType::I64,
                primary_key: false,
                nullable: false,
                sensitive: false,

                default: None,
                indexed: false,
                zone_map: false,
                ..Default::default()
            },
            FieldDef {
                name: "city".into(),
                field_type: FieldType::String,
                primary_key: false,
                nullable: false,
                sensitive: false,

                default: None,
                indexed: false,
                zone_map: false,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

#[test]
#[ignore = "性能基准：cargo test --release --test bench_02_dsqp -- --ignored，详见 bench.md"]
fn test_benchmark_dsqp() {
    let row_count = 5_000;
    let sep = "=".repeat(70);
    println!("\n{}", sep);
    println!("PKS-DB DSQP 协议层性能测试 ({} 条数据)", row_count);
    println!("{}", sep);

    let db = PksDb::open_memory().unwrap();
    db.create_table(make_entity()).unwrap();

    // ========== 1. DSQP Insert ==========
    println!("\n【1/9】DSQP Insert 测试...");
    let start = Instant::now();
    for i in 0..row_count {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "users".into(),
            data: json!({
                "id": i as i64,
                "name": format!("user_{}", i),
                "score": (i as f64 * std::f64::consts::PI) % 1000.0,
                "age": (i % 80) + 18,
                "city": format!("city_{}", i % 500),
            }),
            ..Default::default()
        };
        db.execute(&req).unwrap();
    }
    let dsqp_insert = start.elapsed();
    let dsqp_ins_rate = row_count as f64 / dsqp_insert.as_secs_f64();

    // ========== 2. DSQP Select (全表) ==========
    println!("【2/9】DSQP Select 全表测试...");
    let start = Instant::now();
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            ..Default::default()
        })
        .unwrap();
    let dsqp_select = start.elapsed();
    let select_count = resp.data.len();

    // ========== 3. DSQP Select + Filter ==========
    println!("【3/9】DSQP Select + Filter 测试...");
    let start = Instant::now();
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            filters: HashMap::from([("age".into(), json!({"gt": 40}))]),
            ..Default::default()
        })
        .unwrap();
    let dsqp_filter = start.elapsed();
    let filter_count = resp.data.len();

    // ========== 4. DSQP Sort + Page ==========
    println!("【4/9】DSQP Sort + Page 测试...");
    let start = Instant::now();
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "users".into(),
            order_by: vec![OrderBy {
                field: "score".into(),
                direction: SortDirection::Desc,
                nulls_first: None,
            }],
            pagination: Some(Pagination {
                offset: 0,
                limit: 100,
            }),
            ..Default::default()
        })
        .unwrap();
    let dsqp_sort_page = start.elapsed();
    let sort_page_count = resp.data.len();

    // ========== 5. DSQP Aggregate COUNT ==========
    println!("【5/9】DSQP Aggregate COUNT 测试...");
    let start = Instant::now();
    let _ = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Aggregate,
            table: "users".into(),
            aggregate: Some(AggregateSpec {
                aggregates: vec![AggregateField {
                    function: AggregateFunction::Count,
                    field: None,
                    alias: Some("total".into()),
                }],
                group_by: vec![],
                having: HashMap::new(),
            }),
            ..Default::default()
        })
        .unwrap();
    let dsqp_agg = start.elapsed();

    // ========== 6. DSQP Update ==========
    println!("【6/9】DSQP Update 测试...");
    let update_count = 1_000;
    let start = Instant::now();
    for i in 0..update_count {
        db.execute(&DsqpRequest {
            operation: DsqpOperation::Update,
            table: "users".into(),
            filters: HashMap::from([("id".into(), json!(i as i64))]),
            data: json!({"score": 999.99}),
            ..Default::default()
        })
        .unwrap();
    }
    let dsqp_update = start.elapsed();

    // ========== 7. DSQP Delete ==========
    println!("【7/9】DSQP Delete 测试...");
    let delete_count = 500;
    let start = Instant::now();
    for i in 0..delete_count {
        db.execute(&DsqpRequest {
            operation: DsqpOperation::Delete,
            table: "users".into(),
            filters: HashMap::from([("id".into(), json!(i as i64))]),
            ..Default::default()
        })
        .unwrap();
    }
    let dsqp_delete = start.elapsed();

    // ========== 8. DSQP Upsert ==========
    println!("【8/9】DSQP Upsert 测试...");
    let upsert_count = 1_000;
    let start = Instant::now();
    for i in 0..upsert_count {
        db.execute(&DsqpRequest {
            operation: DsqpOperation::Upsert,
            table: "users".into(),
            data: json!({
                "id": i as i64,
                "name": format!("upserted_{}", i),
                "score": (i as f64 * std::f64::consts::E) % 500.0,
                "age": (i % 60) + 25,
                "city": format!("new_city_{}", i % 100),
            }),
            ..Default::default()
        })
        .unwrap();
    }
    let dsqp_upsert = start.elapsed();

    // ========== 9. DSQP Pipeline ==========
    println!("【9/9】DSQP Pipeline 测试...");
    let start = Instant::now();
    let _ = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Pipeline,
            table: "users".into(),
            pipeline_steps: vec![pks_db::storage::pipeline::PipelineStep {
                name: "select_all".into(),
                operation: "select".into(),
                table: "users".into(),
                data: HashMap::new(),
                filters: HashMap::new(),
                when: None,
                retry: None,
                repeat: None,
                vector: None,
                query_text: None,
            }],
            error_policy: Some("fail_fast".into()),
            ..Default::default()
        })
        .unwrap();
    let dsqp_pipeline = start.elapsed();

    // ========== 输出报告 ==========
    println!("\n{}", sep);
    println!("       DSQP 协议层性能报告");
    println!("{}", sep);
    println!("测试数据量: {} 条", row_count);
    println!();

    println!("--- 1. Insert ---");
    println!(
        "  耗时: {:>10}  吞吐: {:>10.0} ops/s  延迟: {:.1} us/op",
        format!("{:.2?}", dsqp_insert),
        dsqp_ins_rate,
        dsqp_insert.as_micros() as f64 / row_count as f64
    );

    println!("\n--- 2. Select (全表) ---");
    println!(
        "  耗时: {:>10}  返回: {} 条",
        format!("{:.2?}", dsqp_select),
        select_count
    );

    println!("\n--- 3. Select + Filter (age>40) ---");
    println!(
        "  耗时: {:>10}  命中: {} 条",
        format!("{:.2?}", dsqp_filter),
        filter_count
    );

    println!("\n--- 4. Sort + Page (前100条) ---");
    println!(
        "  耗时: {:>10}  返回: {} 条",
        format!("{:.2?}", dsqp_sort_page),
        sort_page_count
    );

    println!("\n--- 5. Aggregate COUNT ---");
    println!("  耗时: {:>10}", format!("{:.2?}", dsqp_agg));

    println!("\n--- 6. Update ({}条) ---", update_count);
    println!(
        "  耗时: {:>10}  吞吐: {:>10.0} ops/s",
        format!("{:.2?}", dsqp_update),
        update_count as f64 / dsqp_update.as_secs_f64()
    );

    println!("\n--- 7. Delete ({}条) ---", delete_count);
    println!(
        "  耗时: {:>10}  吞吐: {:>10.0} ops/s",
        format!("{:.2?}", dsqp_delete),
        delete_count as f64 / dsqp_delete.as_secs_f64()
    );

    println!("\n--- 8. Upsert ({}条) ---", upsert_count);
    println!(
        "  耗时: {:>10}  吞吐: {:>10.0} ops/s",
        format!("{:.2?}", dsqp_upsert),
        upsert_count as f64 / dsqp_upsert.as_secs_f64()
    );

    println!("\n--- 9. Pipeline ---");
    println!("  耗时: {:>10}", format!("{:.2?}", dsqp_pipeline));

    println!("\n{}", sep);
}
