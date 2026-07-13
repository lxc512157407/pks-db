//! Debug graph weight issues
use pks_db::PksDb;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;

#[test]
fn debug_weight_zero() {
    let db = PksDb::open_memory().unwrap();

    let req = DsqpRequest {
        operation: DsqpOperation::GraphAddEdge,
        table: "test_graph".to_string(),
        data: json!({
            "from": "node1",
            "to": "node2",
            "weight": 0.0
        }),
        ..Default::default()
    };

    let result = db.execute(&req);
    println!("Weight 0.0 result: {:?}", result);
    match &result {
        Ok(resp) => println!("Success: {:?}", resp),
        Err(e) => println!("Error: {}", e.to_string()),
    }
}

#[test]
fn debug_weight_negative_zero() {
    let db = PksDb::open_memory().unwrap();

    let req = DsqpRequest {
        operation: DsqpOperation::GraphAddEdge,
        table: "test_graph".to_string(),
        data: json!({
            "from": "node1",
            "to": "node2",
            "weight": -0.0
        }),
        ..Default::default()
    };

    let result = db.execute(&req);
    println!("Weight -0.0 result: {:?}", result);
    match &result {
        Ok(resp) => println!("Success: {:?}", resp),
        Err(e) => println!("Error: {}", e.to_string()),
    }
}
