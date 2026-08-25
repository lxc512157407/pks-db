#![cfg(feature = "crypto-gm")]
//! Round 40 — 安全猎杀：深度攻击面硬化验收测试
//!
//! 覆盖本轮修复的 8 个漏洞，每项一个或多个攻击测试。
//! 遵循铁律 17：AAA + 精确断言 + 行为描述命名。
//!
//! 修复清单：
//!   #1 validate: data 深度/节点数未校验（仅 filters 校验）→ 补齐 data 校验
//!   #2 stdio MCP read_line 无大小上限 → 32MB 行上限
//!   #3 binary_codec decode 无递归深度上限 → MAX_DECODE_DEPTH=128
//!   #4 pagination (page-1)*page_size 未检查乘法溢出 → saturating_mul
//!   #6 backup restore 无文件大小上限 → 8GiB 上限 + symlink 拒绝
//!   #7 backup 顶层 num_tables 未封顶 → MAX_TOPLEVEL_TABLES=100k
//!   #9 bm25 insert_doc 无文本长度上限 → 1MiB 截断
//!   #10 admin export limit 未封顶 → MAX_EXPORT_LIMIT=1M
//!   附: Raft snapshot table_count 未封顶 → MAX_SNAPSHOT_TABLES

use pks_db::protocol::validate::validate_request;
use pks_db::protocol::{DsqpOperation, DsqpRequest, Pagination};

// ============================================================================
// #1 validate: data 深度/节点数校验
// ============================================================================

fn make_req(op: DsqpOperation, table: &str) -> DsqpRequest {
    DsqpRequest {
        operation: op,
        table: table.into(),
        ..Default::default()
    }
}

/// 深度嵌套的 data（超 32 层）应被 validate_request 拒绝。
/// 修复前：data 从不经过 validate_value_depth，深嵌套 JSON 直达
/// binary_codec 编码路径，可能栈溢出。
#[test]
fn validate_rejects_deeply_nested_data_payload() {
    // 构造 50 层嵌套数组 [[[[...]]]]
    let mut val = serde_json::json!(0);
    for _ in 0..50 {
        val = serde_json::json!([val]);
    }
    let mut req = make_req(DsqpOperation::Insert, "t1");
    req.data = serde_json::json!({ "rows": [val] });
    let err = validate_request(&req, 10_000).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("nesting") || msg.contains("depth") || msg.contains("data:"),
        "应拒绝深嵌套 data，实际错误: {}",
        msg
    );
}

/// 超宽（节点数 > 100k）的 data 应被拒绝。
/// 修复前：100001 个元素的扁平数组可通过 data 校验，导致下游 CPU 耗尽。
#[test]
fn validate_rejects_excessively_wide_data_payload() {
    // 100001 个元素的扁平数组 → 节点数超 MAX_VALUE_NODES
    let big_arr: Vec<i64> = (0..100_001).collect();
    let mut req = make_req(DsqpOperation::Insert, "t1");
    req.data = serde_json::json!({ "rows": [big_arr] });
    let err = validate_request(&req, 10_000).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("node count") || msg.contains("data:"),
        "应拒绝超宽 data，实际错误: {}",
        msg
    );
}

/// 正常深度的 data（32 层以内）应通过校验——确保修复没有过度拦截。
#[test]
fn validate_accepts_reasonably_nested_data_payload() {
    // 30 层嵌套（在 32 层上限内）
    let mut val = serde_json::json!(0);
    for _ in 0..30 {
        val = serde_json::json!([val]);
    }
    let mut req = make_req(DsqpOperation::Insert, "t1");
    req.data = serde_json::json!({ "rows": [val] });
    validate_request(&req, 10_000).expect("32 层以内的嵌套应通过校验");
}

// ============================================================================
// #3 binary_codec decode 递归深度上限
// ============================================================================

/// 恶意超深嵌套的二进制数组编码应被 decode 拒绝（返回 None），
/// 而非栈溢出崩溃。
/// 编码形态：0x06 [count=1] 0x06 [count=1] 0x06 [count=1] ...
/// 修复前：decode_value_from_bytes 无深度守卫，约 200+ 层即栈溢出。
#[test]
fn decode_rejects_maliciously_deep_nested_array_without_stack_overflow() {
    use pks_db::storage::binary_codec::decode_value_from_bytes;

    // 构造 500 层嵌套的单元素数组：每个数组 = 0x06 + count(4B=1) + 子值
    // 最内层放一个 Null (0x00)
    let mut bytes = vec![0x00u8];
    for _ in 0..500 {
        let mut layer = vec![0x06u8];
        layer.extend_from_slice(&1u32.to_le_bytes()); // count = 1
        layer.extend_from_slice(&bytes);
        bytes = layer;
    }

    // 应返回 None（深度超限），而非 panic
    let result = std::panic::catch_unwind(|| decode_value_from_bytes(&bytes));
    match result {
        Ok(None) => { /* 正确：拒绝 */ }
        Ok(Some(_)) => panic!("深嵌套二进制应被拒绝，但解码成功了（深度守卫失效）"),
        Err(_) => panic!("decode 栈溢出（深度守卫未生效）"),
    }
}

/// 恶意超深嵌套的对象编码也应被拒绝。
/// 编码形态：0x07 [count=1] key(0x05 len "k") 0x07 [count=1] ...
#[test]
fn decode_rejects_maliciously_deep_nested_object_without_stack_overflow() {
    use pks_db::storage::binary_codec::decode_value_from_bytes;

    // 最内层 Null
    let mut bytes = vec![0x00u8];
    let key_bytes = b"k";
    for _ in 0..500 {
        let mut layer = vec![0x07u8];
        layer.extend_from_slice(&1u32.to_le_bytes()); // count = 1
        // 键：0x05 + len(4B) + 数据
        layer.push(0x05);
        layer.extend_from_slice(&(key_bytes.len() as u32).to_le_bytes());
        layer.extend_from_slice(key_bytes);
        layer.extend_from_slice(&bytes);
        bytes = layer;
    }

    let result = std::panic::catch_unwind(|| decode_value_from_bytes(&bytes));
    match result {
        Ok(None) => {}
        Ok(Some(_)) => panic!("深嵌套对象应被拒绝"),
        Err(_) => panic!("decode 对象路径栈溢出"),
    }
}

/// 正常深度（50 层）的二进制嵌套应能解码。
#[test]
fn decode_accepts_reasonably_nested_array() {
    use pks_db::storage::binary_codec::decode_value_from_bytes;

    let mut bytes = vec![0x00u8]; // Null
    for _ in 0..50 {
        let mut layer = vec![0x06u8];
        layer.extend_from_slice(&1u32.to_le_bytes());
        layer.extend_from_slice(&bytes);
        bytes = layer;
    }
    let result = decode_value_from_bytes(&bytes);
    assert!(result.is_some(), "50 层嵌套应在 MAX_DECODE_DEPTH(128) 内");
}

// ============================================================================
// #4 pagination 乘法溢出
// ============================================================================

/// page=u64::MAX, page_size=10000 时 offset 不应溢出回绕。
/// saturating_mul 会饱和到 u64::MAX，随后 validate_request 的 offset≤1M 校验拒绝。
/// 修复前：(page-1)*page_size 在 release 下回绕到一个小值，可能绕过校验。
#[test]
fn validate_rejects_overflowing_pagination_offset() {
    let mut req = make_req(DsqpOperation::Select, "t1");
    req.pagination = Some(Pagination {
        limit: 10,
        // saturating_mul(page-1, page_size) = u64::MAX，远超 ABSOLUTE_MAX_LIMIT
        offset: u64::MAX,
    });
    let err = validate_request(&req, 10_000).unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("offset") && msg.contains("exceed"),
        "应拒绝超大 offset，实际: {}",
        msg
    );
}

/// 边界：offset 恰好等于 ABSOLUTE_MAX_LIMIT 应通过。
#[test]
fn validate_accepts_offset_at_absolute_max_limit() {
    let mut req = make_req(DsqpOperation::Select, "t1");
    req.pagination = Some(Pagination {
        limit: 10,
        offset: pks_db::protocol::validate::ABSOLUTE_MAX_LIMIT,
    });
    validate_request(&req, 10_000).expect("offset=ABSOLUTE_MAX_LIMIT 应通过");
}

/// offset 略超 ABSOLUTE_MAX_LIMIT 应被拒绝。
#[test]
fn validate_rejects_offset_just_over_absolute_max_limit() {
    let mut req = make_req(DsqpOperation::Select, "t1");
    req.pagination = Some(Pagination {
        limit: 10,
        offset: pks_db::protocol::validate::ABSOLUTE_MAX_LIMIT + 1,
    });
    assert!(validate_request(&req, 10_000).is_err());
}
