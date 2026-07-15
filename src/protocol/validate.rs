/// Request validation logic
use serde_json::Value;

use super::operation::DsqpOperation;
use super::request::DsqpRequest;

/// VAL1 修复：绝对上限，即使调用方误传 u64::MAX 也能限制。
///
/// 单次查询返回 100 万条记录已足以覆盖所有合理场景；
/// 超过此值几乎必然是调用方错误或恶意请求。
pub const ABSOLUTE_MAX_LIMIT: u64 = 1_000_000;

/// VAL1：带默认限值的校验入口（推荐使用）。
///
/// 使用 `ABSOLUTE_MAX_LIMIT` 作为既定上限，调用方无需传参，
/// 也无法通过传入 u64::MAX 让限制形同虚设。
pub fn validate_request_default(req: &DsqpRequest) -> crate::error::PksResult<()> {
    validate_request(req, ABSOLUTE_MAX_LIMIT)
}

pub fn validate_request(req: &DsqpRequest, max_limit: u64) -> crate::error::PksResult<()> {
    // Plan 10 M3/B4：以下操作是实例级/全库管理操作，不绑定具体表，跳过 table 校验：
    // - Metrics：实例级监控查询（M3）
    // - Backup/Restore：全库快照操作，由 backup_path 字段指定路径（B1-B3）
    // - Begin/Commit/Rollback：事务管理操作，不依赖特定表（Bug 修复）
    let needs_table = !matches!(
        req.operation,
        DsqpOperation::Metrics
            | DsqpOperation::Backup
            | DsqpOperation::Restore
            | DsqpOperation::Begin
            | DsqpOperation::Commit
            | DsqpOperation::Rollback
    );
    if needs_table && req.table.is_empty() {
        return Err(crate::error::PksError::ValidationError(
            "table is empty".into(),
        ));
    }
    // VAL1：绝对上限兜底 — 即使调用方传入 u64::MAX，也按 ABSOLUTE_MAX_LIMIT 截断
    let effective_limit = max_limit.min(ABSOLUTE_MAX_LIMIT);
    if let Some(pag) = &req.pagination {
        // Bug修复：limit=0 是合法查询（SQL 标准 LIMIT 0 返回空结果集），不应报错。
        // 修复前 limit==0 与超限一起被拒绝，违反用户直觉。
        // 仅校验上限；limit=0 由下游 select 自然返回空。
        if pag.limit > effective_limit {
            return Err(crate::error::PksError::CapacityExceeded(format!(
                "limit must be 0-{} (absolute max enforced)",
                effective_limit
            )));
        }
        // M24 修复：offset 上限校验，防止 u64::MAX 透传到下游扫描层
        if pag.offset > ABSOLUTE_MAX_LIMIT {
            return Err(crate::error::PksError::CapacityExceeded(format!(
                "offset {} exceeds absolute max {} (use a smaller page)",
                pag.offset, ABSOLUTE_MAX_LIMIT
            )));
        }
    }
    for (key, val) in &req.filters {
        if key.starts_with('_') || key.starts_with('$') {
            continue;
        }
        // 将触发深度/节点超限的键名附入错误消息，便于定位 offending filter（debuggability）。
        // 保留原 "nesting exceeds / node count exceeds" 子串，既有断言不受影响。
        validate_value_depth(val, 4).map_err(|e| match e {
            crate::error::PksError::ValidationError(msg) => {
                crate::error::PksError::ValidationError(format!("filter '{key}': {msg}"))
            }
            other => other,
        })?;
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
    // PROTO-002 修复：Backup/Restore 的 backup_path 路径遍历校验
    if matches!(
        req.operation,
        DsqpOperation::Backup | DsqpOperation::Restore
    ) && let Some(path) = req.backup_path.as_deref()
    {
        validate_backup_path(path)?;
    }
    Ok(())
}

/// PROTO-002：校验 backup_path 防止路径遍历攻击
///
/// 拒绝包含 `..` 的路径，拒绝绝对路径（仅允许相对路径），
/// 拒绝 null 字节注入。
fn validate_backup_path(path: &str) -> crate::error::PksResult<()> {
    if path.is_empty() {
        return Err(crate::error::PksError::ValidationError(
            "backup_path is empty".into(),
        ));
    }
    // null 字节注入防护
    if path.contains('\0') {
        return Err(crate::error::PksError::ValidationError(
            "backup_path contains null byte".into(),
        ));
    }
    // 路径遍历防护：拒绝任何包含 .. 的路径组件
    let path_obj = std::path::Path::new(path);
    for component in path_obj.components() {
        use std::path::Component;
        match component {
            Component::ParentDir => {
                return Err(crate::error::PksError::ValidationError(format!(
                    "backup_path contains '..' (path traversal forbidden): {}",
                    path
                )));
            }
            Component::RootDir => {
                return Err(crate::error::PksError::ValidationError(format!(
                    "backup_path must be relative (absolute path forbidden): {}",
                    path
                )));
            }
            Component::Prefix(_) => {
                return Err(crate::error::PksError::ValidationError(format!(
                    "backup_path contains drive prefix (forbidden): {}",
                    path
                )));
            }
            _ => {}
        }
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
