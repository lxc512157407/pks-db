//! Fuzz target: FORMAT_V3 schema-aware 值扫描
//!
//! 模糊测试 `fast_scan_values_v3` 的解码路径。
//! V3 是无 tag 的 schema 驱动格式（[bitmap:8B][raw LE values]），
//! fuzz 验证各种 field_types 组合下不 panic / OOB。
//!
//! 运行（需 libFuzzer + nightly）：
//!   cargo +nightly fuzz run v3_scan_fuzz -- -runs=10000

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_bitcask::bitcask_backend::serialize::fast_scan::fast_scan_values_v3;
use pks_common::entity::FieldType;
use std::sync::Arc;

fuzz_target!(|data: &[u8]| {
    // V3 需要 schema（field_types）——测试几种典型 schema 组合
    let schemas: &[&[FieldType]] = &[
        &[FieldType::String, FieldType::I64, FieldType::F64],
        &[FieldType::I64, FieldType::I64],
        &[FieldType::String],
        &[
            FieldType::Bool,
            FieldType::I64,
            FieldType::String,
            FieldType::F64,
        ],
    ];

    for field_types in schemas {
        let shared_fn = Arc::new(
            field_types
                .iter()
                .enumerate()
                .map(|(i, _)| format!("field_{i}"))
                .collect::<Vec<_>>(),
        );
        // 不 panic 即可
        let _ = fast_scan_values_v3(0, data, &shared_fn, field_types);
    }
});
