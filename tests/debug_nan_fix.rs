//! Debug NaN fix
use pks_db::PksDb;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;

#[test]
fn debug_nan_weight() {
    let db = PksDb::open_memory().unwrap();

    let req = DsqpRequest {
        operation: DsqpOperation::GraphAddEdge,
        table: "test_graph".to_string(),
        data: json!({
            "from": "node1",
            "to": "node2",
            "weight": f64::NAN
        }),
        ..Default::default()
    };

    let result = db.execute(&req);
    println!("NaN weight result: {:?}", result);
    match &result {
        Ok(_) => println!("BUG: NaN 被接受"),
        Err(e) => println!("正确: NaN 被拒绝 - {}", e.to_string()),
    }
}
