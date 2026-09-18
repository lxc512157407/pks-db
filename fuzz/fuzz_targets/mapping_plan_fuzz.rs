//! Fuzz target: mapping/plan 映射计划解析（plan41.1 §5 P1 pks-datafusion fuzz 新建）
//!
//! 模糊测试字段映射计划的不可信输入面（映射模板以 JSON 字符串持久化，
//! load_template 时反序列化即消费不可信数据）：
//! 1. `Vec<FieldMapping>` serde 反序列化——TransformRule/RiskLevel/FieldType
//!    全部变体的 rename 与 payload 在 fuzz 下不 panic
//! 2. `build_target_schema`——任意映射列表 → 目标 Arrow Schema（列名/类型任意）
//! 3. `RiskLevel::severity/message`——解析出的风险对象全变体可消费
//! 4. `stable_str_key`——任意 UTF-8 文本 → i64 稳定键（溢出/空串不 panic）
//!
//! 运行（需 libFuzzer + nightly）：
//!   cargo +nightly fuzz run mapping_plan_fuzz -- -runs=10000

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_datafusion::mapping_engine::{build_target_schema, stable_str_key, FieldMapping};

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

    // 路径 1+2+3：字段映射计划解析 → 目标 Schema 构建 → 风险消费
    // 接受裸数组或 {"mappings": [...]} 两种模板存储形态
    let mappings_json = if v.is_array() {
        Some(v.clone())
    } else {
        v.get("mappings").cloned()
    };
    if let Some(mj) = mappings_json {
        if let Ok(mappings) = serde_json::from_value::<Vec<FieldMapping>>(mj) {
            let schema = build_target_schema(&mappings);
            // schema 列数与映射数一致（build_target_schema 契约）
            assert_eq!(
                schema.fields().len(),
                mappings.len(),
                "目标 Schema 列数必须等于映射数"
            );
            for m in &mappings {
                if let Some(risk) = &m.risk {
                    // severity/message 对任意解析出的风险对象必须可消费
                    let _ = risk.severity();
                    let _ = risk.message();
                }
            }
        }
    }

    // 路径 4：稳定字符串键（任意文本 → i64）
    let text = String::from_utf8_lossy(data);
    let _ = stable_str_key(&text);
});
