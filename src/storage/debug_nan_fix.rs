//! Debug NaN fix
use crate::protocol::{DsqpOperation, DsqpRequest};
use pks_db::PksDb;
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
        Ok(_) => println!("BUG: NaN accepted"),
        Err(e) => println!("correct: NaN rejected - {}", e.to_string()),
    }
}
