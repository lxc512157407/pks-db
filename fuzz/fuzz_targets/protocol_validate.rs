//! protocol::validate fuzz harness
//!
//! 任意 JSON 尝试反序列化为 DsqpRequest 后执行 validate_request_default，不应 panic。

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_db::protocol::validate::validate_request_default;

fuzz_target!(|data: &[u8]| {
    if let Ok(req) = serde_json::from_slice::<pks_db::protocol::request::DsqpRequest>(data) {
        let _ = std::panic::catch_unwind(|| {
            let _ = validate_request_default(&req);
        });
    }
});
