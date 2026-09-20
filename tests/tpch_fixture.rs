//! TPC-H 8 表 fixture（plan47 B4 共享模块）
//!
//! 自 benches/llm_sql_gen_poc.rs 原样移植（注释随代码迁移）；
//! 消费方：tests/llm_e2e_a1_sql_replay.rs、tests/llm_e2e_v2_tlp_replay.rs
//! 经 `#[path = "tpch_fixture.rs"] mod tpch_fixture;` 引入。

use pks_db::auth::{Principal, principal_context::scope_with_auth_sync};
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::PksDb;
use serde_json::json;

// ════════════════════════════════════════════════════════════════════════════
// TPC-H 表定义（自 benches/llm_sql_gen_poc.rs 原样移植，注释随代码迁移）
// ════════════════════════════════════════════════════════════════════════════

pub fn tpch_tables() -> Vec<EntityDef> {
    vec![
        nation_entity(),
        region_entity(),
        supplier_entity(),
        customer_entity(),
        part_entity(),
        partsupp_entity(),
        orders_entity(),
        lineitem_entity(),
    ]
}

pub fn nation_entity() -> EntityDef {
    EntityDef {
        table_name: "nation".into(),
        cluster_by: None,
        fields: vec![
            FieldDef { name: "n_nationkey".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "n_name".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "n_regionkey".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "n_comment".into(), field_type: FieldType::String, nullable: true, ..Default::default() },
        ],
        ..Default::default()
    }
}

pub fn region_entity() -> EntityDef {
    EntityDef {
        table_name: "region".into(),
        cluster_by: None,
        fields: vec![
            FieldDef { name: "r_regionkey".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "r_name".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "r_comment".into(), field_type: FieldType::String, nullable: true, ..Default::default() },
        ],
        ..Default::default()
    }
}

pub fn supplier_entity() -> EntityDef {
    EntityDef {
        table_name: "supplier".into(),
        cluster_by: None,
        fields: vec![
            FieldDef { name: "s_suppkey".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "s_name".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "s_address".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "s_nationkey".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "s_phone".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "s_acctbal".into(), field_type: FieldType::Decimal { precision: 15, scale: 2 }, ..Default::default() },
            FieldDef { name: "s_comment".into(), field_type: FieldType::String, nullable: true, ..Default::default() },
        ],
        ..Default::default()
    }
}

pub fn customer_entity() -> EntityDef {
    EntityDef {
        table_name: "customer".into(),
        cluster_by: None,
        fields: vec![
            FieldDef { name: "c_custkey".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "c_name".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "c_address".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "c_nationkey".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "c_phone".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "c_acctbal".into(), field_type: FieldType::Decimal { precision: 15, scale: 2 }, ..Default::default() },
            FieldDef { name: "c_mktsegment".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "c_comment".into(), field_type: FieldType::String, nullable: true, ..Default::default() },
        ],
        ..Default::default()
    }
}

pub fn part_entity() -> EntityDef {
    EntityDef {
        table_name: "part".into(),
        cluster_by: None,
        fields: vec![
            FieldDef { name: "p_partkey".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "p_name".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "p_mfgr".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "p_brand".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "p_type".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "p_size".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "p_container".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "p_retailprice".into(), field_type: FieldType::Decimal { precision: 15, scale: 2 }, ..Default::default() },
            FieldDef { name: "p_comment".into(), field_type: FieldType::String, nullable: true, ..Default::default() },
        ],
        ..Default::default()
    }
}

pub fn partsupp_entity() -> EntityDef {
    EntityDef {
        table_name: "partsupp".into(),
        cluster_by: None,
        fields: vec![
            FieldDef { name: "ps_pk".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "ps_partkey".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "ps_suppkey".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "ps_availqty".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "ps_supplycost".into(), field_type: FieldType::Decimal { precision: 15, scale: 2 }, ..Default::default() },
            FieldDef { name: "ps_comment".into(), field_type: FieldType::String, nullable: true, ..Default::default() },
        ],
        ..Default::default()
    }
}

pub fn orders_entity() -> EntityDef {
    EntityDef {
        table_name: "orders".into(),
        cluster_by: None,
        fields: vec![
            FieldDef { name: "o_orderkey".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "o_custkey".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "o_orderstatus".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "o_totalprice".into(), field_type: FieldType::Decimal { precision: 15, scale: 2 }, ..Default::default() },
            FieldDef { name: "o_orderdate".into(), field_type: FieldType::Date, ..Default::default() },
            FieldDef { name: "o_orderpriority".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "o_clerk".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "o_shippriority".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "o_comment".into(), field_type: FieldType::String, nullable: true, ..Default::default() },
        ],
        ..Default::default()
    }
}

pub fn lineitem_entity() -> EntityDef {
    EntityDef {
        table_name: "lineitem".into(),
        cluster_by: None,
        fields: vec![
            FieldDef { name: "l_pk".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "l_orderkey".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "l_partkey".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "l_suppkey".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "l_linenumber".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "l_quantity".into(), field_type: FieldType::Decimal { precision: 15, scale: 2 }, ..Default::default() },
            FieldDef { name: "l_extendedprice".into(), field_type: FieldType::Decimal { precision: 15, scale: 2 }, ..Default::default() },
            FieldDef { name: "l_discount".into(), field_type: FieldType::Decimal { precision: 15, scale: 2 }, ..Default::default() },
            FieldDef { name: "l_tax".into(), field_type: FieldType::Decimal { precision: 15, scale: 2 }, ..Default::default() },
            FieldDef { name: "l_returnflag".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "l_linestatus".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "l_shipdate".into(), field_type: FieldType::Date, ..Default::default() },
            FieldDef { name: "l_commitdate".into(), field_type: FieldType::Date, ..Default::default() },
            FieldDef { name: "l_receiptdate".into(), field_type: FieldType::Date, ..Default::default() },
            FieldDef { name: "l_shipinstruct".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "l_shipmode".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "l_comment".into(), field_type: FieldType::String, nullable: true, ..Default::default() },
        ],
        ..Default::default()
    }
}


pub fn with_super_admin<F: FnOnce() -> R, R>(f: F) -> R {
    scope_with_auth_sync(Some(Principal::super_admin("llm-harness")), None, f)
}

pub fn init_tpch_db() -> PksDb {
    let db = PksDb::open_memory().expect("open_memory");
    with_super_admin(|| {
        for entity in tpch_tables() {
            db.create_table(entity).expect("create table");
        }
        insert_tpch_seed_data(&db);
    });
    db
}

pub fn insert_tpch_seed_data(db: &PksDb) {
    // nation: 5 条
    let nations = vec![
        json!({"n_nationkey": 0, "n_name": "CHINA", "n_regionkey": 0, "n_comment": "test"}),
        json!({"n_nationkey": 1, "n_name": "USA", "n_regionkey": 1, "n_comment": "test"}),
        json!({"n_nationkey": 2, "n_name": "JAPAN", "n_regionkey": 2, "n_comment": "test"}),
        json!({"n_nationkey": 3, "n_name": "GERMANY", "n_regionkey": 3, "n_comment": "test"}),
        json!({"n_nationkey": 4, "n_name": "UK", "n_regionkey": 4, "n_comment": "test"}),
    ];
    db.execute(&DsqpRequest { operation: DsqpOperation::Insert, table: "nation".into(), data: json!(nations), ..Default::default() }).ok();

    // region: 5 条
    let regions = vec![
        json!({"r_regionkey": 0, "r_name": "ASIA", "r_comment": "test"}),
        json!({"r_regionkey": 1, "r_name": "AMERICA", "r_comment": "test"}),
        json!({"r_regionkey": 2, "r_name": "EUROPE", "r_comment": "test"}),
        json!({"r_regionkey": 3, "r_name": "MIDDLE EAST", "r_comment": "test"}),
        json!({"r_regionkey": 4, "r_name": "AFRICA", "r_comment": "test"}),
    ];
    db.execute(&DsqpRequest { operation: DsqpOperation::Insert, table: "region".into(), data: json!(regions), ..Default::default() }).ok();

    // supplier: 10 条
    let suppliers: Vec<serde_json::Value> = (0..10).map(|i| json!({
        "s_suppkey": i, "s_name": format!("Supplier-{}", i), "s_address": format!("Address-{}", i),
        "s_nationkey": i % 5, "s_phone": format!("+1-000-{:04}", i), "s_acctbal": 1000.0 + i as f64, "s_comment": "test"
    })).collect();
    db.execute(&DsqpRequest { operation: DsqpOperation::Insert, table: "supplier".into(), data: json!(suppliers), ..Default::default() }).ok();

    // customer: 10 条
    let customers: Vec<serde_json::Value> = (0..10).map(|i| json!({
        "c_custkey": i, "c_name": format!("Customer-{}", i), "c_address": format!("CAddress-{}", i),
        "c_nationkey": i % 5, "c_phone": format!("+1-001-{:04}", i), "c_acctbal": 2000.0 + i as f64,
        "c_mktsegment": "BUILDING", "c_comment": "test"
    })).collect();
    db.execute(&DsqpRequest { operation: DsqpOperation::Insert, table: "customer".into(), data: json!(customers), ..Default::default() }).ok();

    // part: 10 条
    let parts: Vec<serde_json::Value> = (0..10).map(|i| json!({
        "p_partkey": i, "p_name": format!("Part-{}", i), "p_mfgr": "Manufacturer1", "p_brand": "Brand12",
        "p_type": "SMALL PLATED COPPER", "p_size": 10 + i, "p_container": "SM CASE",
        "p_retailprice": 100.0 + i as f64, "p_comment": "test"
    })).collect();
    db.execute(&DsqpRequest { operation: DsqpOperation::Insert, table: "part".into(), data: json!(parts), ..Default::default() }).ok();

    // partsupp: 20 条
    let partsupps: Vec<serde_json::Value> = (0..20).map(|i| json!({
        "ps_pk": i, "ps_partkey": i % 10, "ps_suppkey": i % 10, "ps_availqty": 100,
        "ps_supplycost": 50.0 + i as f64, "ps_comment": "test"
    })).collect();
    db.execute(&DsqpRequest { operation: DsqpOperation::Insert, table: "partsupp".into(), data: json!(partsupps), ..Default::default() }).ok();

    // orders: 20 条
    let orders: Vec<serde_json::Value> = (0..20).map(|i| json!({
        "o_orderkey": i + 1000, "o_custkey": i % 10, "o_orderstatus": "O", "o_totalprice": 1000.0 + i as f64,
        "o_orderdate": "1996-01-01", "o_orderpriority": "1-URGENT", "o_clerk": "Clerk-001", "o_shippriority": 0, "o_comment": "test"
    })).collect();
    db.execute(&DsqpRequest { operation: DsqpOperation::Insert, table: "orders".into(), data: json!(orders), ..Default::default() }).ok();

    // lineitem: 50 条
    let lineitems: Vec<serde_json::Value> = (0..50).map(|i| json!({
        "l_pk": i, "l_orderkey": (i / 3) + 1000, "l_partkey": i % 10, "l_suppkey": i % 10,
        "l_linenumber": i % 5 + 1, "l_quantity": 5.0, "l_extendedprice": 100.0 + i as f64,
        "l_discount": 0.05, "l_tax": 0.02, "l_returnflag": "N", "l_linestatus": "O",
        "l_shipdate": "1996-01-01", "l_commitdate": "1996-01-01", "l_receiptdate": "1996-01-01",
        "l_shipinstruct": "DELIVER IN PERSON", "l_shipmode": "TRUCK", "l_comment": "test"
    })).collect();
    db.execute(&DsqpRequest { operation: DsqpOperation::Insert, table: "lineitem".into(), data: json!(lineitems), ..Default::default() }).ok();
}

