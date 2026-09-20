/// Diagnostic test for 3 failing benchmark operations:
///   1. select_filter - 0/100 success
///   2. upsert - 0/1000 success
///   3. pipeline - 0/100 success
use pks_db::engine::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::DsqpRequest;
use serde_json::json;

fn req_from_json(s: &str) -> DsqpRequest {
    serde_json::from_str(s).unwrap()
}

fn create_table_crud(db: &PksDb, table: &str) {
    db.create_table(EntityDef {
        table_name: table.into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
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
                name: "score".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
        ],
        ..Default::default()
    })
    .unwrap();
}

fn create_table_upsert(db: &PksDb, table: &str) {
    db.create_table(EntityDef {
        table_name: table.into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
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
        ],
        ..Default::default()
    })
    .unwrap();
}

fn create_table_minimal(db: &PksDb, table: &str) {
    db.create_table(EntityDef {
        table_name: table.into(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    })
    .unwrap();
}

// ─── 1. select_filter diagnosis ──────────────────────────────────────
#[test]
fn diagnose_select_filter() {
    println!("\n=== DIAGNOSE: select_filter ===");

    let db = PksDb::open_memory().unwrap();
    create_table_crud(&db, "t_filt");

    // Insert 20 rows with age = 20..40
    for i in 0..20u64 {
        let req = req_from_json(&format!(
            r#"{{"operation":"insert","table":"t_filt","data":{{"id":{},"name":"u{}","age":{},"score":{}}}}}"#,
            i,
            i,
            20 + i,
            i as f64 * 1.5
        ));
        let res = db.execute(&req).unwrap();
        assert!(res.error.is_none(), "insert {} failed: {:?}", i, res.error);
    }
    println!("  inserted 20 rows (age 20..39)");

    // 1a. Verify basic select works
    {
        let req = req_from_json(r#"{"operation":"select","table":"t_filt"}"#);
        let res = db.execute(&req).unwrap();
        println!(
            "  [1a] select ALL: error={:?}, rows={}",
            res.error,
            res.data.len()
        );
    }

    // 1b. select with PK filter — also triggers the JOIN bug
    {
        let req = req_from_json(r#"{"operation":"select","table":"t_filt","filters":{"id":5}}"#);
        match db.execute(&req) {
            Ok(res) => println!(
                "  [1b] select PK=id=5: error={:?}, rows={}",
                res.error,
                res.data.len()
            ),
            Err(e) => {
                println!("  [1b] select PK=id=5: EXECUTE ERR: {}", e);
                println!(
                    "  >>> detect_join_tables treats 'id' as a table name because 'id' != 't_filt'"
                );
            }
        }
    }

    // 1c. The failing case: select with $gt filter
    {
        let req = req_from_json(
            r#"{"operation":"select","table":"t_filt","filters":{"age":{"$gt":30}}}"#,
        );
        match db.execute(&req) {
            Ok(res) => {
                println!(
                    "  [1c] select filter age>$gt:30: error={:?}, rows={}",
                    res.error,
                    res.data.len()
                );
                if res.data.is_empty() {
                    println!(
                        "  >>> BUG: expected rows with age>30 (ages 31-39 exist), got 0 rows!"
                    );
                }
            }
            Err(e) => {
                println!("  [1c] select filter age>$gt:30: EXECUTE ERR: {}", e);
                println!(
                    "  >>> ROOT CAUSE: detect_join_tables() treats filter field name 'age' as"
                );
                println!("      a table name because 'age' != 't_filt' and !starts_with('$').");
                println!("      This wrongly triggers the JOIN path, then execute_select_joined");
                println!("      fails: 'cannot find association path from t_filt to age'.");
                println!(
                    "      FIX: detect_join_tables should check ENTITY_GRAPH to verify the key"
                );
                println!("      is an actual table name before treating it as a JOIN target.");
            }
        }
    }

    // 1d. Also test $lt
    {
        let req = req_from_json(
            r#"{"operation":"select","table":"t_filt","filters":{"age":{"$lt":25}}}"#,
        );
        match db.execute(&req) {
            Ok(res) => println!(
                "  [1d] select filter age<$lt:25: error={:?}, rows={}",
                res.error,
                res.data.len()
            ),
            Err(e) => println!("  [1d] select filter age<$lt:25: EXECUTE ERR: {}", e),
        }
    }
}

// ─── 2. upsert diagnosis ─────────────────────────────────────────────
#[test]
fn diagnose_upsert() {
    println!("\n=== DIAGNOSE: upsert ===");

    let db = PksDb::open_memory().unwrap();
    create_table_upsert(&db, "t_ups");

    // 2a. Try upsert (the failing benchmark operation)
    {
        let req = req_from_json(
            r#"{"operation":"upsert","table":"t_ups","filters":{"id":1},"data":{"name":"up1","age":30}}"#,
        );
        let res = db.execute(&req).unwrap();
        println!(
            "  [2a] upsert (new row id=1): error={:?}, error_code={:?}",
            res.error, res.error_code
        );
        if let Some(ref err) = res.error {
            println!("  >>> ERROR MESSAGE: {}", err);
            println!("  >>> Root cause: The execute() dispatch match in executor.rs is MISSING");
            println!("      the DsqpOperation::Upsert arm. Upsert falls through to the default");
            println!("      arm which returns '操作 \"upsert\" 尚未实现'.");
            println!("      The execute_upsert() function exists but is never wired up.");
        }
    }

    // 2b. Verify insert works fine
    {
        let req = req_from_json(
            r#"{"operation":"insert","table":"t_ups","data":{"id":1,"name":"orig","age":20}}"#,
        );
        let res = db.execute(&req).unwrap();
        println!(
            "  [2b] insert id=1: error={:?}, rows={}",
            res.error,
            res.data.len()
        );
    }
}

// ─── 3. pipeline diagnosis ──────────────────────────────────────────
#[test]
fn diagnose_pipeline() {
    println!("\n=== DIAGNOSE: pipeline ===");

    let db = PksDb::open_memory().unwrap();
    create_table_minimal(&db, "t_pipe");
    create_table_minimal(&db, "tp1");
    create_table_minimal(&db, "tp2");

    // 3a. Try pipeline (the failing benchmark operation)
    {
        let payload = json!({
            "operation": "pipeline",
            "table": "t_pipe",
            "pipeline_steps": [
                {"name": "p1", "operation": "insert", "table": "tp1", "data": {"id": 1}},
                {"name": "p2", "operation": "insert", "table": "tp2", "data": {"id": 2}}
            ],
            "error_policy": "fail_fast"
        });
        let req: DsqpRequest = serde_json::from_value(payload).unwrap();
        let res = db.execute(&req).unwrap();
        println!(
            "  [3a] pipeline: error={:?}, error_code={:?}",
            res.error, res.error_code
        );
        if let Some(ref err) = res.error {
            println!("  >>> ERROR MESSAGE: {}", err);
            println!("  >>> Root cause: Same as upsert — the execute() dispatch match in");
            println!("      executor.rs is MISSING the DsqpOperation::Pipeline arm.");
            println!("      Falls through to default: '操作 \"pipeline\" 尚未实现'.");
            println!("      The execute_pipeline() function exists but is never wired up.");
        }
    }

    // 3b. Verify the individual inserts work
    {
        let req = req_from_json(r#"{"operation":"insert","table":"tp1","data":{"id":99}}"#);
        let res = db.execute(&req).unwrap();
        println!(
            "  [3b] single insert tp1: error={:?}, rows={}",
            res.error,
            res.data.len()
        );
    }
}
