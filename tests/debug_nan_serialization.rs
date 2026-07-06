//! Debug NaN serialization
use serde_json::json;

#[test]
fn debug_nan_json_serialization() {
    let nan_val = f64::NAN;
    let json_obj = json!({
        "weight": nan_val
    });

    println!("JSON object: {}", json_obj);

    // Try to extract it back
    if let Some(weight) = json_obj.get("weight").and_then(|v| v.as_f64()) {
        println!("Extracted weight: {}", weight);
        println!("Is NaN: {}", weight.is_nan());
    } else {
        println!("Failed to extract weight as f64");
    }

    // Check the actual value type
    let weight_val = json_obj.get("weight").unwrap();
    println!("Value type: {:?}", weight_val);
}
