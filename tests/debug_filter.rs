//! Debug filter parsing
use pks_db::protocol::filter::{FilterOp, parse_filter};
use serde_json::json;

fn main() {
    println!("=== 测试宽而浅的过滤器 ===");
    let mut conditions = Vec::new();
    for i in 0..5 {
        conditions.push(json!({ "key": i }));
    }

    let filter = json!({ "$and": conditions });
    println!("Filter: {}", filter);

    let result = parse_filter("test", &filter);
    println!("Result: {:?}", result);
    match &result {
        FilterOp::And(conds) => {
            println!("Parsed as And with {} conditions", conds.len());
        }
        FilterOp::Eq(_) => {
            println!("Parsed as Eq (unexpected)");
        }
        _ => {
            println!(
                "Parsed as something else: {:?}",
                std::mem::discriminant(&result)
            );
        }
    }
}
