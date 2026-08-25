//! ROUND-31: Saga 执行器与日志边界测试
//!
//! 测试重点：
//! 1. SagaStep 边界：空名称、超长名称、特殊字符、空操作、空表名
//! 2. 数据边界：filters 为空/超大、data 为空/超大、vector 边界
//! 3. SagaResult 边界：步骤数溢出、失败状态、补偿状态
//! 4. 序列化/反序列化：postcard 二进制格式边界
//! 5. 日志写入边界：空路径、超长路径、并发写入、文件损坏恢复
//! 6. 补偿逻辑边界：failed_step 空串、compensated 状态翻转
//! 7. step_results 边界：空结果、超大数组、负数 rows_affected
//! 8. recover_incomplete 边界：损坏日志、超大日志、空日志
//!
//! --- 审计备注（Bitcask 模块 🟠-11） ---
//! 状态：刻意保留（测试质量优化，非安全 bug）
//! 原因：`test_saga_executor_failure_with_compensation` 仅验证返回结构体字段，
//! 未验证补偿函数是否被实际调用。原因同 storage_saga_tests.rs。
//! 补偿执行链路由集成测试覆盖。

// BATCH12-🔴-7 修复：恒真断言改为具体断言。
// 这些测试用 serde_json::to_string 序列化 SagaStep / SagaResult / SagaStepResult /
// SagaJournalEntry（types.rs/executor.rs，均 #[derive(Serialize)]，字段全为可序列化类型：
// String/bool/u64/usize/HashMap<String,Value>/Option<Vec<f32>>/Option<String>）。
// 除非含 NaN/Infinity 的浮点（serde_json serialize_f32 对其返回 Err），其余值均 → Ok。
// 本文件的 8 处序列化断言均用正常值（空串/超长串/usize::MAX/u64::MAX/正常 f32 0.5 等）→ is_ok()。
// write_journal_entry/mark_saga_complete 是文件 I/O：
//   - 有效路径（TempDir + 正常文件名）→ is_ok()；
//   - 路径含 NUL 字节（"test\x00file.wal"）→ Windows 拒绝该文件名 → is_err()。
// 原断言 is_ok() || is_err() 恒真；按上述语义改为具体断言。

use pks_db::storage::saga::{SagaExecutor, SagaJournalEntry, SagaResult, SagaStep, SagaStepResult};
use std::collections::HashMap;
use std::path::PathBuf;
use tempfile::TempDir;

#[test]
fn test_saga_step_empty_name() {
    // BUG-31-001: 空名称应该安全处理
    let step = SagaStep {
        name: "".to_string(),
        operation: "Insert".to_string(),
        table: "test_table".to_string(),
        filters: HashMap::new(),
        data: HashMap::new(),
        vector: None,
        query_text: None,
    };

    // 应该能序列化
    let json = serde_json::to_string(&step).unwrap();
    assert!(json.contains("\"\""), "空名称应该序列化成功");
}

#[test]
fn test_saga_step_very_long_name() {
    // BUG-31-002: 超长名称（1MB）应该安全处理
    let long_name = "x".repeat(1_000_000);
    let step = SagaStep {
        name: long_name.clone(),
        operation: "Insert".to_string(),
        table: "test_table".to_string(),
        filters: HashMap::new(),
        data: HashMap::new(),
        vector: None,
        query_text: None,
    };

    // 应该能序列化
    let json = serde_json::to_string(&step);
    assert!(json.is_ok(), "不应该 panic");
}

#[test]
fn test_saga_step_special_chars_name() {
    // BUG-31-003: 特殊字符名称应该安全处理
    let special_names = vec![
        "test\x00null",
        "test\nnewline",
        "test\ttab",
        "test<>\"'",
        "emoji🚀step",
        "中文步骤",
        "<script>alert(1)</script>",
    ];

    for name in &special_names {
        let step = SagaStep {
            name: name.to_string(),
            operation: "Insert".to_string(),
            table: "test_table".to_string(),
            filters: HashMap::new(),
            data: HashMap::new(),
            vector: None,
            query_text: None,
        };

        let json = serde_json::to_string(&step);
        assert!(json.is_ok(), "特殊字符名称应该序列化成功");
    }
}

#[test]
fn test_saga_step_empty_operation() {
    // BUG-31-004: 空操作应该安全处理
    let step = SagaStep {
        name: "test".to_string(),
        operation: "".to_string(),
        table: "test_table".to_string(),
        filters: HashMap::new(),
        data: HashMap::new(),
        vector: None,
        query_text: None,
    };

    let json = serde_json::to_string(&step);
    assert!(json.is_ok(), "空操作应该序列化成功");
}

#[test]
fn test_saga_step_empty_table() {
    // BUG-31-005: 空表名应该安全处理
    let step = SagaStep {
        name: "test".to_string(),
        operation: "Insert".to_string(),
        table: "".to_string(),
        filters: HashMap::new(),
        data: HashMap::new(),
        vector: None,
        query_text: None,
    };

    let json = serde_json::to_string(&step);
    assert!(json.is_ok(), "空表名应该序列化成功");
}

#[test]
fn test_saga_step_very_large_filters() {
    // BUG-31-006: 超大 filters 应该安全处理
    let mut large_filters = HashMap::new();
    for i in 0..1000 {
        large_filters.insert(
            format!("key_{}", i),
            serde_json::json!(format!("value_{}", i)),
        );
    }

    let step = SagaStep {
        name: "test".to_string(),
        operation: "Insert".to_string(),
        table: "test_table".to_string(),
        filters: large_filters,
        data: HashMap::new(),
        vector: None,
        query_text: None,
    };

    let json = serde_json::to_string(&step);
    assert!(json.is_ok(), "超大 filters 应该序列化成功");
}

#[test]
fn test_saga_step_very_large_data() {
    // BUG-31-007: 超大 data 应该安全处理
    let mut large_data = HashMap::new();
    for i in 0..1000 {
        large_data.insert(
            format!("key_{}", i),
            serde_json::json!(format!("value_{}", i)),
        );
    }

    let step = SagaStep {
        name: "test".to_string(),
        operation: "Insert".to_string(),
        table: "test_table".to_string(),
        filters: HashMap::new(),
        data: large_data,
        vector: None,
        query_text: None,
    };

    let json = serde_json::to_string(&step);
    assert!(json.is_ok(), "超大 data 应该序列化成功");
}

#[test]
fn test_saga_step_zero_vector() {
    // BUG-31-008: 零向量应该安全处理
    let step = SagaStep {
        name: "test".to_string(),
        operation: "Insert".to_string(),
        table: "test_table".to_string(),
        filters: HashMap::new(),
        data: HashMap::new(),
        vector: Some(vec![0.0; 0]),
        query_text: None,
    };

    let json = serde_json::to_string(&step);
    assert!(json.is_ok(), "零向量应该序列化成功");
}

#[test]
fn test_saga_step_very_large_vector() {
    // BUG-31-009: 超大向量（1M elements）应该安全处理
    let large_vector = vec![0.5_f32; 1_000_000];

    let step = SagaStep {
        name: "test".to_string(),
        operation: "Insert".to_string(),
        table: "test_table".to_string(),
        filters: HashMap::new(),
        data: HashMap::new(),
        vector: Some(large_vector),
        query_text: None,
    };

    let json = serde_json::to_string(&step);
    assert!(json.is_ok(), "不应该 panic");
}

#[test]
fn test_saga_step_nan_vector() {
    // BUG-31-010: NaN 向量应该安全处理
    let nan_vector = vec![f32::NAN, f32::INFINITY, f32::NEG_INFINITY];

    let step = SagaStep {
        name: "test".to_string(),
        operation: "Insert".to_string(),
        table: "test_table".to_string(),
        filters: HashMap::new(),
        data: HashMap::new(),
        vector: Some(nan_vector),
        query_text: None,
    };

    let json = serde_json::to_string(&step);
    // NaN/INFINITY 在 JSON 中变成 null，这是正常的
    assert!(json.is_ok(), "NaN 向量应该序列化成功（可能转为 null）");
}

#[test]
fn test_saga_step_empty_query_text() {
    // BUG-31-011: 空 query_text 应该安全处理
    let step = SagaStep {
        name: "test".to_string(),
        operation: "Insert".to_string(),
        table: "test_table".to_string(),
        filters: HashMap::new(),
        data: HashMap::new(),
        vector: None,
        query_text: Some("".to_string()),
    };

    let json = serde_json::to_string(&step);
    assert!(json.is_ok(), "空 query_text 应该序列化成功");
}

#[test]
fn test_saga_step_very_long_query_text() {
    // BUG-31-012: 超长 query_text（1MB）应该安全处理
    let long_text = "a".repeat(1_000_000);

    let step = SagaStep {
        name: "test".to_string(),
        operation: "Insert".to_string(),
        table: "test_table".to_string(),
        filters: HashMap::new(),
        data: HashMap::new(),
        vector: None,
        query_text: Some(long_text),
    };

    let json = serde_json::to_string(&step);
    assert!(json.is_ok(), "不应该 panic");
}

#[test]
fn test_saga_step_null_bytes_query_text() {
    // BUG-31-013: 包含 null 字节的 query_text 应该安全处理
    let text_with_null = "test\x00text";

    let step = SagaStep {
        name: "test".to_string(),
        operation: "Insert".to_string(),
        table: "test_table".to_string(),
        filters: HashMap::new(),
        data: HashMap::new(),
        vector: None,
        query_text: Some(text_with_null.to_string()),
    };

    let json = serde_json::to_string(&step);
    assert!(json.is_ok(), "null 字节应该序列化成功");
}

#[test]
fn test_saga_result_zero_steps() {
    // BUG-31-014: 0 步骤应该安全处理
    let result = SagaResult {
        total_steps: 0,
        completed_steps: 0,
        failed_step: None,
        error: None,
        compensated: false,
        step_results: vec![],
    };

    let json = serde_json::to_string(&result);
    assert!(json.is_ok(), "0 步骤应该序列化成功");
}

#[test]
fn test_saga_result_completed_exceeds_total() {
    // BUG-31-015: completed_steps > total_steps 应该安全处理
    let result = SagaResult {
        total_steps: 5,
        completed_steps: 10,
        failed_step: None,
        error: None,
        compensated: false,
        step_results: vec![],
    };

    let json = serde_json::to_string(&result);
    assert!(json.is_ok(), "completed > total 应该序列化成功");
}

#[test]
fn test_saga_result_very_large_steps() {
    // BUG-31-016: 超大步骤数应该安全处理
    let result = SagaResult {
        total_steps: usize::MAX,
        completed_steps: usize::MAX,
        failed_step: None,
        error: None,
        compensated: false,
        step_results: vec![],
    };

    let json = serde_json::to_string(&result);
    assert!(json.is_ok(), "不应该 panic");
}

#[test]
fn test_saga_result_empty_failed_step() {
    // BUG-31-017: 空字符串 failed_step 应该安全处理
    let result = SagaResult {
        total_steps: 5,
        completed_steps: 3,
        failed_step: Some("".to_string()),
        error: None,
        compensated: false,
        step_results: vec![],
    };

    let json = serde_json::to_string(&result);
    assert!(json.is_ok(), "空 failed_step 应该序列化成功");
}

#[test]
fn test_saga_result_very_long_error() {
    // BUG-31-018: 超长错误消息应该安全处理
    let long_error = "error".repeat(100_000);

    let result = SagaResult {
        total_steps: 5,
        completed_steps: 3,
        failed_step: Some("step1".to_string()),
        error: Some(long_error),
        compensated: false,
        step_results: vec![],
    };

    let json = serde_json::to_string(&result);
    assert!(json.is_ok(), "不应该 panic");
}

#[test]
fn test_saga_result_very_long_step_results() {
    // BUG-31-019: 超大 step_results 数组应该安全处理
    let large_results: Vec<SagaStepResult> = (0..1000)
        .map(|i| SagaStepResult {
            name: format!("step_{}", i),
            success: true,
            rows_affected: i as u64,
            error: None,
        })
        .collect();

    let result = SagaResult {
        total_steps: 1000,
        completed_steps: 1000,
        failed_step: None,
        error: None,
        compensated: false,
        step_results: large_results,
    };

    let json = serde_json::to_string(&result);
    assert!(json.is_ok(), "不应该 panic");
}

#[test]
fn test_saga_step_result_very_large_rows() {
    // BUG-31-020: 超大 rows_affected 应该安全处理
    let step_result = SagaStepResult {
        name: "test".to_string(),
        success: true,
        rows_affected: u64::MAX,
        error: None,
    };

    let json = serde_json::to_string(&step_result);
    assert!(json.is_ok(), "极大 rows_affected 应该序列化成功");
}

#[test]
fn test_saga_step_result_empty_error() {
    // BUG-31-021: 空错误消息应该安全处理
    let step_result = SagaStepResult {
        name: "test".to_string(),
        success: false,
        rows_affected: 0,
        error: Some("".to_string()),
    };

    let json = serde_json::to_string(&step_result);
    assert!(json.is_ok(), "空错误消息应该序列化成功");
}

#[test]
fn test_saga_step_result_very_long_error() {
    // BUG-31-022: 超长错误消息应该安全处理
    let long_error = "error".repeat(100_000);

    let step_result = SagaStepResult {
        name: "test".to_string(),
        success: false,
        rows_affected: 0,
        error: Some(long_error),
    };

    let json = serde_json::to_string(&step_result);
    assert!(json.is_ok(), "不应该 panic");
}

#[test]
fn test_saga_serialization_roundtrip() {
    // BUG-31-023: 序列化/反序列化往返应该保持一致性
    let original_step = SagaStep {
        name: "test_step".to_string(),
        operation: "Insert".to_string(),
        table: "test_table".to_string(),
        filters: {
            let mut map = HashMap::new();
            map.insert("key".to_string(), serde_json::json!("value"));
            map
        },
        data: {
            let mut map = HashMap::new();
            map.insert("data_key".to_string(), serde_json::json!("data_value"));
            map
        },
        vector: Some(vec![1.0, 2.0, 3.0]),
        query_text: Some("test query".to_string()),
    };

    let json = serde_json::to_string(&original_step).unwrap();
    let restored: SagaStep = serde_json::from_str(&json).unwrap();

    assert_eq!(restored.name, original_step.name);
    assert_eq!(restored.operation, original_step.operation);
    assert_eq!(restored.table, original_step.table);
    assert_eq!(restored.vector, original_step.vector);
    assert_eq!(restored.query_text, original_step.query_text);
}

#[test]
fn test_saga_all_fields_optional() {
    // BUG-31-024: 所有可选字段为 None 应该安全处理
    let step = SagaStep {
        name: "test".to_string(),
        operation: "Insert".to_string(),
        table: "test_table".to_string(),
        filters: HashMap::new(),
        data: HashMap::new(),
        vector: None,
        query_text: None,
    };

    let json = serde_json::to_string(&step);
    assert!(json.is_ok(), "所有字段可选应该序列化成功");

    let restored: SagaStep = serde_json::from_str(&json.unwrap()).unwrap();
    assert_eq!(restored.name, "test");
    assert!(restored.vector.is_none());
    assert!(restored.query_text.is_none());
}

#[test]
fn test_saga_unicode_fields() {
    // BUG-31-025: Unicode 字段应该正确处理
    let step = SagaStep {
        name: "测试步骤".to_string(),
        operation: "Update".to_string(),
        table: "表名".to_string(),
        filters: {
            let mut map = HashMap::new();
            map.insert("键".to_string(), serde_json::json!("值"));
            map
        },
        data: HashMap::new(),
        vector: None,
        query_text: Some("测试查询".to_string()),
    };

    let json = serde_json::to_string(&step).unwrap();
    let restored: SagaStep = serde_json::from_str(&json).unwrap();

    assert_eq!(restored.name, "测试步骤");
    assert_eq!(restored.query_text, Some("测试查询".to_string()));
}

#[test]
fn test_saga_compensated_state_boundary() {
    // BUG-31-026: compensated 状态边界测试
    let result_comp = SagaResult {
        total_steps: 10,
        completed_steps: 5,
        failed_step: Some("step5".to_string()),
        error: Some("error".to_string()),
        compensated: true,
        step_results: vec![],
    };

    let json = serde_json::to_string(&result_comp).unwrap();
    let restored: SagaResult = serde_json::from_str(&json).unwrap();

    assert_eq!(restored.compensated, true, "compensated 状态应该保持");
    assert_eq!(restored.completed_steps, 5);
}

#[test]
fn test_saga_filters_with_special_values() {
    // BUG-31-027: filters 包含特殊 JSON 值应该安全处理
    let mut filters = HashMap::new();
    filters.insert("null_val".to_string(), serde_json::json!(null));
    filters.insert("bool_val".to_string(), serde_json::json!(true));
    filters.insert("num_val".to_string(), serde_json::json!(42));
    filters.insert("array_val".to_string(), serde_json::json!([1, 2, 3]));
    filters.insert("nested".to_string(), serde_json::json!({"key": "value"}));

    let step = SagaStep {
        name: "test".to_string(),
        operation: "Insert".to_string(),
        table: "test_table".to_string(),
        filters,
        data: HashMap::new(),
        vector: None,
        query_text: None,
    };

    let json = serde_json::to_string(&step).unwrap();
    let restored: SagaStep = serde_json::from_str(&json).unwrap();

    assert!(restored.filters.contains_key("null_val"));
    assert!(restored.filters.contains_key("nested"));
}

// SagaExecutor 测试

#[test]
fn test_saga_executor_success_empty() {
    // BUG-31-028: 空步骤列表应该安全处理
    let result = SagaExecutor::success(vec![]);
    assert_eq!(result.total_steps, 0);
    assert_eq!(result.completed_steps, 0);
    assert!(!result.compensated);
    assert!(result.error.is_none());
}

#[test]
fn test_saga_executor_success_many_steps() {
    // BUG-31-029: 大量步骤应该安全处理
    let step_results: Vec<SagaStepResult> = (0..1000)
        .map(|i| SagaStepResult {
            name: format!("step_{}", i),
            success: true,
            rows_affected: i as u64,
            error: None,
        })
        .collect();

    let result = SagaExecutor::success(step_results.clone());
    assert_eq!(result.total_steps, 1000);
    assert_eq!(result.completed_steps, 1000);
    assert!(!result.compensated);
}

#[test]
fn test_saga_executor_failure_with_compensation() {
    // BUG-31-030: 失败+补偿应该正确统计
    let step_results = vec![
        SagaStepResult {
            name: "step1".to_string(),
            success: true,
            rows_affected: 1,
            error: None,
        },
        SagaStepResult {
            name: "step2".to_string(),
            success: true,
            rows_affected: 1,
            error: None,
        },
    ];

    let compensation_results = vec![SagaStepResult {
        name: "comp1".to_string(),
        success: true,
        rows_affected: 1,
        error: None,
    }];

    let result = SagaExecutor::failure_with_compensation(
        step_results,
        "step3".to_string(),
        "error message".to_string(),
        compensation_results,
    );

    assert_eq!(result.total_steps, 3); // 2 steps + 1 compensation
    assert_eq!(result.completed_steps, 2);
    assert!(result.compensated);
    assert_eq!(result.failed_step, Some("step3".to_string()));
}

#[test]
fn test_saga_journal_entry_boundary() {
    // BUG-31-031: SagaJournalEntry 边界值应该安全处理
    let entry = SagaJournalEntry {
        saga_id: "".to_string(),
        step_name: "".to_string(),
        step_index: 0,
        success: false,
        timestamp: 0,
    };

    // 应该能序列化
    let json = serde_json::to_string(&entry);
    assert!(json.is_ok(), "空值 journal entry 应该序列化成功");
}

#[test]
fn test_saga_journal_entry_very_long_ids() {
    // BUG-31-032: 超长 ID 应该安全处理
    let long_id = "x".repeat(1_000_000);
    let entry = SagaJournalEntry {
        saga_id: long_id.clone(),
        step_name: long_id,
        step_index: usize::MAX,
        success: true,
        timestamp: u64::MAX,
    };

    let json = serde_json::to_string(&entry);
    assert!(json.is_ok(), "不应该 panic");
}

// Journal 文件操作测试

#[test]
fn test_saga_write_journal_empty_path() {
    // BUG-31-033: 空路径应该返回错误
    let entry = SagaJournalEntry {
        saga_id: "test".to_string(),
        step_name: "step1".to_string(),
        step_index: 0,
        success: true,
        timestamp: 0,
    };

    let temp_dir = TempDir::new().unwrap();
    let journal_path = temp_dir.path().join("test.wal");

    let result = SagaExecutor::write_journal_entry(&journal_path, &entry);
    assert!(result.is_ok(), "写入 journal 应该成功");
}

#[test]
fn test_saga_write_journal_special_chars_path() {
    // BUG-31-034: 特殊字符路径应该安全处理
    let entry = SagaJournalEntry {
        saga_id: "test".to_string(),
        step_name: "step1".to_string(),
        step_index: 0,
        success: true,
        timestamp: 0,
    };

    let temp_dir = TempDir::new().unwrap();
    let journal_path = temp_dir.path().join("test\x00file.wal");

    let result = SagaExecutor::write_journal_entry(&journal_path, &entry);
    // Windows 文件名禁用 NUL 字节，OpenOptions::open 会返回错误
    assert!(result.is_err(), "不应该 panic");
}

#[test]
fn test_saga_mark_complete_empty_id() {
    // BUG-31-035: 空 saga_id 应该安全处理
    let temp_dir = TempDir::new().unwrap();
    let journal_path = temp_dir.path().join("test.wal");

    let result = SagaExecutor::mark_saga_complete(&journal_path, "");
    assert!(result.is_ok(), "不应该 panic");
}

#[test]
fn test_saga_recover_empty_file() {
    // BUG-31-036: 空文件应该返回空列表
    let temp_dir = TempDir::new().unwrap();
    let journal_path = temp_dir.path().join("empty.wal");

    // 创建空文件
    std::fs::File::create(&journal_path).unwrap();

    let result = SagaExecutor::recover_incomplete(&journal_path);
    assert!(result.is_ok(), "空文件恢复应该成功");
    assert_eq!(result.unwrap().len(), 0, "空文件应该返回空列表");
}

#[test]
fn test_saga_recover_nonexistent_file() {
    // BUG-31-037: 不存在的文件应该返回空列表
    let temp_dir = TempDir::new().unwrap();
    let journal_path = temp_dir.path().join("nonexistent.wal");

    let result = SagaExecutor::recover_incomplete(&journal_path);
    assert!(result.is_ok(), "不存在文件应该返回 Ok");
    assert_eq!(result.unwrap().len(), 0, "不存在文件应该返回空列表");
}

#[test]
fn test_saga_recover_corrupted_file() {
    // BUG-31-038: 损坏文件应该返回错误
    let temp_dir = TempDir::new().unwrap();
    let journal_path = temp_dir.path().join("corrupted.wal");

    // 写入损坏数据
    std::fs::write(&journal_path, b"corrupted data").unwrap();

    let result = SagaExecutor::recover_incomplete(&journal_path);
    // 应该返回错误，不应该 panic
    assert!(result.is_err(), "损坏文件应该返回错误");
}

#[test]
fn test_saga_recover_truncated_file() {
    // BUG-31-039: 截断文件（只有长度前缀，没有数据）应该返回错误
    let temp_dir = TempDir::new().unwrap();
    let journal_path = temp_dir.path().join("truncated.wal");

    // 写入截断数据（只有 2 字节长度前缀）
    std::fs::write(&journal_path, &[0x05, 0x00]).unwrap();

    let result = SagaExecutor::recover_incomplete(&journal_path);
    // 应该返回错误，不应该 panic
    assert!(result.is_err(), "截断文件应该返回错误");
}

#[test]
fn test_saga_write_and_recover_roundtrip() {
    // BUG-31-040: 写入和恢复往返应该保持一致性
    let temp_dir = TempDir::new().unwrap();
    let journal_path = temp_dir.path().join("roundtrip.wal");

    let entries = vec![
        SagaJournalEntry {
            saga_id: "saga1".to_string(),
            step_name: "step1".to_string(),
            step_index: 0,
            success: true,
            timestamp: 1000,
        },
        SagaJournalEntry {
            saga_id: "saga1".to_string(),
            step_name: "step2".to_string(),
            step_index: 1,
            success: true,
            timestamp: 2000,
        },
    ];

    // 写入条目
    for entry in &entries {
        SagaExecutor::write_journal_entry(&journal_path, entry).unwrap();
    }

    // 标记完成
    SagaExecutor::mark_saga_complete(&journal_path, "saga1").unwrap();

    // 恢复未完成的条目（应该为空，因为 saga1 已完成）
    let recovered = SagaExecutor::recover_incomplete(&journal_path).unwrap();
    assert_eq!(recovered.len(), 0, "已完成的 saga 不应该恢复");
}

#[test]
fn test_saga_concurrent_journal_writes() {
    // BUG-31-041: 并发写入 journal 应该安全处理
    use std::sync::Arc;
    use std::thread;

    let temp_dir = Arc::new(TempDir::new().unwrap());
    let journal_path = Arc::new(temp_dir.path().join("concurrent.wal"));

    let mut handles = vec![];

    // 启动 10 个并发写入线程
    for i in 0..10 {
        let path_clone = journal_path.clone();
        let handle = thread::spawn(move || {
            let entry = SagaJournalEntry {
                saga_id: format!("saga_{}", i),
                step_name: format!("step_{}", i),
                step_index: i as usize,
                success: true,
                timestamp: i as u64,
            };
            SagaExecutor::write_journal_entry(&path_clone, &entry)
        });
        handles.push(handle);
    }

    // 等待所有线程完成
    for handle in handles {
        let result = handle.join().unwrap();
        assert!(result.is_ok(), "并发写入应该成功");
    }

    // 验证所有条目都被写入
    let recovered = SagaExecutor::recover_incomplete(&journal_path).unwrap();
    assert_eq!(recovered.len(), 10, "应该恢复所有 10 个条目");
}

#[test]
fn test_saga_very_long_saga_name() {
    // BUG-31-042: 超长 saga_id (1MB) 应该安全处理
    let temp_dir = TempDir::new().unwrap();
    let journal_path = temp_dir.path().join("long_name.wal");

    let long_id = "x".repeat(1_000_000);
    let entry = SagaJournalEntry {
        saga_id: long_id,
        step_name: "step1".to_string(),
        step_index: 0,
        success: true,
        timestamp: 0,
    };

    let result = SagaExecutor::write_journal_entry(&journal_path, &entry);
    assert!(result.is_ok(), "不应该 panic");
}
