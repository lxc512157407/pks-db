//! Fuzz target: DSQP 更新操作解析与应用（plan41.1 §5 P1 pks-common fuzz 扩容）
//!
//! 模糊测试三条路径：
//! 1. `parse_update_operation`——任意 JSON → UpdateOperation（$set/$unset/$add/... 八算子）
//! 2. `apply_update_operation_to_value`——解析结果应用到种子值（I64/U64/F64/Str/Decimal128），
//!    验证类型保持/越界降级/负值拒绝/除零拒绝等守卫在 fuzz 下不 panic
//! 3. `parse_snapshot_key`——任意 UTF-8 文本的快照键解析
//!
//! 运行（需 libFuzzer + nightly）：
//!   cargo +nightly fuzz run update_op_fuzz -- -runs=10000

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_common::backend_utils::utils::update::{
    apply_update_operation_to_value, parse_snapshot_key,
};
use pks_common::protocol_types::update_operations::parse_update_operation;
use pks_common::value::CompactValue;

/// JSON 深度预检（与 filter_parse_fuzz 同款：防 serde_json 递归爆栈）
const MAX_JSON_DEPTH_PRECHECK: usize = 512;

fn precheck_json_depth(data: &[u8]) -> Result<(), ()> {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escape_next = false;

    for &b in data {
        if escape_next {
            escape_next = false;
            continue;
        }
        match b {
            b'\\' if in_string => escape_next = true,
            b'"' => in_string = !in_string,
            b'{' | b'[' if !in_string => {
                depth += 1;
                if depth > MAX_JSON_DEPTH_PRECHECK {
                    return Err(());
                }
            }
            b'}' | b']' if !in_string => {
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
    }
    Ok(())
}

fuzz_target!(|data: &[u8]| {
    if precheck_json_depth(data).is_err() {
        return;
    }
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(data) else {
        return;
    };

    // 路径 1+2：解析更新算子并应用到多种类型的种子值
    if let Some(op) = parse_update_operation(&v) {
        let seeds = [
            CompactValue::I64(5),
            CompactValue::U64(5),
            CompactValue::F64(5.5),
            CompactValue::I64(i64::MAX),
            CompactValue::U64(u64::MAX),
            CompactValue::Decimal128(250, 2),
        ];
        for seed in seeds {
            let _ = apply_update_operation_to_value(&mut seed.clone(), &op);
        }
        // 字符串数字种子：走 as_f64 强转分支
        let mut s = CompactValue::from_json_value(serde_json::json!("42"));
        let _ = apply_update_operation_to_value(&mut s, &op);
    }

    // 路径 3：快照键解析（任意字节按 UTF-8 lossy 转文本）
    let key = String::from_utf8_lossy(data);
    let _ = parse_snapshot_key(&key);
});
