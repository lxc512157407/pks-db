/// Request validation logic
use serde_json::Value;

use super::operation::DsqpOperation;
use super::request::DsqpRequest;

pub fn validate_request(req: &DsqpRequest, max_limit: u64) -> crate::error::PksResult<()> {
    if req.table.is_empty() {
        return Err(crate::error::PksError::ValidationError(
            "table is empty".into(),
        ));
    }
    if let Some(pag) = &req.pagination {
        if pag.limit == 0 || pag.limit > max_limit {
            return Err(crate::error::PksError::CapacityExceeded(format!(
                "limit must be 1-{}",
                max_limit
            )));
        }
    }
    for (key, val) in &req.filters {
        if key.starts_with('_') || key.starts_with('$') {
            continue;
        }
        validate_value_depth(val, 4)?;
    }
    if req.operation == DsqpOperation::Aggregate && req.aggregate.is_none() {
        return Err(crate::error::PksError::ValidationError(
            "Aggregate requires aggregate spec".into(),
        ));
    }
    // B19: data payload 大小校验，防止超大请求导致内存耗尽
    const MAX_DATA_SIZE: usize = 16 * 1024 * 1024; // 16 MB
    let data_size = serde_json::to_vec(&req.data).map(|v| v.len()).unwrap_or(0);
    if data_size > MAX_DATA_SIZE {
        return Err(crate::error::PksError::CapacityExceeded(format!(
            "data payload size {} bytes exceeds limit {} bytes",
            data_size, MAX_DATA_SIZE
        )));
    }
    Ok(())
}

fn validate_value_depth(val: &Value, max_depth: usize) -> crate::error::PksResult<()> {
    // VAL2 修复：增加总节点计数限制，防止宽而浅的 JSON 导致遍历开销过大
    let mut node_count = 0usize;
    validate_depth(val, 0, max_depth, &mut node_count)
}

/// VAL2: 总节点数上限，防止宽而浅的 JSON 导致 CPU 耗尽
const MAX_VALUE_NODES: usize = 100_000;

fn validate_depth(
    val: &Value,
    current: usize,
    max: usize,
    node_count: &mut usize,
) -> crate::error::PksResult<()> {
    *node_count += 1;
    // VAL2: 超过总节点数上限则拒绝，防止 DoS
    if *node_count > MAX_VALUE_NODES {
        return Err(crate::error::PksError::ValidationError(format!(
            "value node count exceeds {} limit",
            MAX_VALUE_NODES
        )));
    }
    if current > max {
        return Err(crate::error::PksError::ValidationError(format!(
            "nesting exceeds {} levels",
            max
        )));
    }
    match val {
        Value::Object(map) => {
            for v in map.values() {
                validate_depth(v, current + 1, max, node_count)?;
            }
        }
        Value::Array(arr) => {
            for v in arr {
                validate_depth(v, current + 1, max, node_count)?;
            }
        }
        _ => {}
    }
    Ok(())
}
