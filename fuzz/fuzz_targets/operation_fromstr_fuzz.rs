//! Fuzz target: DsqpOperation FromStr + Display 往返
//!
//! 模糊测试 operation 字符串解析。
//! 目标：发现未知 operation 名称导致的 panic，或 Display→FromStr 非幂等。
//!
//! 运行（需 libFuzzer + nightly）：
//!   cargo +nightly fuzz run operation_fromstr_fuzz -- -runs=10000

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_db::protocol::DsqpOperation;
use std::str::FromStr;

fuzz_target!(|data: &[u8]| {
    if let Ok(s) = std::str::from_utf8(data) {
        // FromStr 不应 panic
        if let Ok(op) = DsqpOperation::from_str(s) {
            // Display→FromStr 幂等性：如果解析成功，Display 后再解析必须也成功且相等
            let display = op.to_string();
            let roundtrip = DsqpOperation::from_str(&display);
            assert!(
                roundtrip.is_ok(),
                "Display→FromStr 非幂等：op={:?} display={}",
                op,
                display
            );
            assert_eq!(
                roundtrip.unwrap(),
                op,
                "Display→FromStr 往返值不同"
            );
        }
    }
});
