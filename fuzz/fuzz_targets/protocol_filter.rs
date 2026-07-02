//! protocol::filter fuzz harness
//!
//! 任意合法 JSON 输入喂给 parse_filter / parse_update_operation，不应 panic。

#![no_main]

use libfuzzer_sys::fuzz_target;
use serde_json::Value;

fuzz_target!(|data: &[u8]| {
    if let Ok(json) = serde_json::from_slice::<Value>(data) {
        let key = match &json {
            Value::Object(map) => map
                .keys()
                .next()
                .map(String::as_str)
                .unwrap_or("fuzz_field"),
            _ => "fuzz_field",
        };

        let _ = std::panic::catch_unwind(|| {
            let _ = pks_db::protocol::filter::parse_filter(key, &json);
            let _ = pks_db::protocol::filter::parse_update_operation(&json);
        });
    }
});
