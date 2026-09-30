/// Request validation logic
use serde_json::Value;

use super::operation::DsqpOperation;
use super::request::DsqpRequest;

/// VAL1 修复：绝对上限，即使调用方误传 u64::MAX 也能限制。
///
/// ⚪-18.109: 从 1,000,000 降到 100,000——降低单请求 DoS 放大因子。
/// 10 万行仍覆盖合理批量场景，同时把最坏情况内存/带宽消耗降 10 倍。
pub const ABSOLUTE_MAX_LIMIT: u64 = 100_000;

/// VAL1：带默认限值的校验入口（推荐使用）。
///
/// 使用 `ABSOLUTE_MAX_LIMIT` 作为既定上限，调用方无需传参，
/// 也无法通过传入 u64::MAX 让限制形同虚设。
pub fn validate_request_default(req: &DsqpRequest) -> pks_common::error::PksResult<()> {
    validate_request(req, ABSOLUTE_MAX_LIMIT)
}

pub fn validate_request(req: &DsqpRequest, max_limit: u64) -> pks_common::error::PksResult<()> {
    // P1-3 修复：使用 DsqpOperation::requires_table() 方法消除硬编码操作列表
    // 将"哪些操作需要表名字段"的判断逻辑集中到 enum 定义处，避免手动同步错误
    if req.operation.requires_table() && req.table.is_empty() {
        return Err(pks_common::error::PksError::ValidationError(
            "table is empty".into(),
        ));
    }
    // 硬化：任何非空表名必须通过路径遍历校验。表名会在存储层进入
    // `format!("{}.pax", table)` 等路径拼接（见 pax_backend/mod.rs），
    // 若含 `/` `..` `\0` 等可跨目录读写，造成路径遍历 / 任意文件覆盖。
    // 在 dispatch 层统一拦截，比在每个 `format!` 调用点分散校验更可靠。
    if !req.table.is_empty() {
        // B9 系统前缀防仿冒 + 白名单放行（J1 接缝修复）：__audit_log 等精确
        // 系统表名走 validate_table_name_system（storage 建表同款白名单），
        // 使"不可变表仅允许 Select/Insert"的第一层防御对系统表真正可达——
        // 此前严格版在校验层就把 Select __audit_log 拒了，白名单只在建表侧
        // 生效，audit 查询设计目标（允许 Select）被堵死。仿冒名（__fake 等）
        // 仍被拒：白名单是精确匹配。
        validate_table_name_system(&req.table)?;
        // 凭证敏感表（plan31 2.1）：__pks_users/__pks_credentials/__pks_roles
        // 拒绝一切外部 DSQP 操作（含 Select）——key_hash 外读即凭证泄露。
        // 管理面走内部 storage 扫描，不经此层。注意与不可变表（限改不限读）
        // 语义不同：本分支在 op 判断之前，读也拒。
        if super::system_tables::is_credential_sensitive_table(&req.table) {
            return Err(pks_common::error::PksError::PermissionDenied(format!(
                "table '{}' holds credential material; external DSQP access is not allowed \
                 (manage users/roles via the admin API)",
                req.table
            )));
        }
        // 不可变系统表保护（第一层防御）：__audit_log 等表只允许 Select/Insert/BulkInsert。
        // 覆盖所有 DSQP 操作（含 Forget 直删路径），在 route_operation 之前统一拦截。
        if super::system_tables::is_immutable_table(&req.table)
            && !super::system_tables::is_op_allowed_on_immutable(&req.operation)
        {
            return Err(pks_common::error::PksError::PermissionDenied(
                pks_common::i18n::msg(
                    "table '{0}' is an immutable system table (append-only); operation {1} is forbidden (only select/insert allowed)",
                    &[&req.table, &format!("{:?}", req.operation)],
                ),
            ));
        }
    }
    // VAL1：绝对上限兜底 — 即使调用方传入 u64::MAX，也按 ABSOLUTE_MAX_LIMIT 截断
    let effective_limit = max_limit.min(ABSOLUTE_MAX_LIMIT);
    if let Some(pag) = &req.pagination {
        // Bug修复：limit=0 是合法查询（SQL 标准 LIMIT 0 返回空结果集），不应报错。
        // 修复前 limit==0 与超限一起被拒绝，违反用户直觉。
        // 仅校验上限；limit=0 由下游 select 自然返回空。
        if pag.limit > effective_limit {
            return Err(pks_common::error::PksError::CapacityExceeded(format!(
                "limit must be 0-{} (absolute max enforced)",
                effective_limit
            )));
        }
        // M24 修复：offset 上限校验，防止 u64::MAX 透传到下游扫描层
        if pag.offset > ABSOLUTE_MAX_LIMIT {
            return Err(pks_common::error::PksError::CapacityExceeded(format!(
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
            pks_common::error::PksError::ValidationError(msg) => {
                pks_common::error::PksError::ValidationError(format!("filter '{key}': {msg}"))
            }
            other => other,
        })?;
    }
    if req.operation == DsqpOperation::Aggregate && req.aggregate.is_none() {
        return Err(pks_common::error::PksError::ValidationError(
            // F3（testhub e2e 20260904）：legacy "aggregate" 直发形态经
            // build_request_legacy 不提取 aggregate spec，会走到本分支报错——
            // 错误文案保留原子串（既有断言依赖），追加正确形态指引。
            "Aggregate requires aggregate spec (via /dsqp use {\"operation\":\"query\",\"aggregate\":{...}}; a top-level operation:\"aggregate\" request is routed through the legacy builder which drops the aggregate spec)".into(),
        ));
    }
    // B19: data payload 大小校验，防止超大请求导致内存耗尽
    const MAX_DATA_SIZE: usize = 16 * 1024 * 1024; // 16 MB
    let data_size = serde_json::to_vec(&req.data).map(|v| v.len()).unwrap_or(0);
    if data_size > MAX_DATA_SIZE {
        return Err(pks_common::error::PksError::CapacityExceeded(format!(
            "data payload size {} bytes exceeds limit {} bytes",
            data_size, MAX_DATA_SIZE
        )));
    }
    // 请求侧 Arrow 载荷校验（对称响应侧 data_arrow）：
    // ①仅 BulkInsert 允许携带——其他操作（含 Insert 单条）出现即拒（fail-closed，
    //   防载荷混淆：Insert 单条走 data，混入 data_arrow 语义不明）；
    // ②字节门用 base64 编码长度估算（膨胀率 ~1.37），避免在 validate 层解码。
    //   base64 长度 / 1.37 ≈ 原文 ≤ 64MB → decoded ≤ 64MB。
    //   64MB（二进制列式）≈ 192MB~640MB JSON 载荷的行量，同等行量比 JSON 路径宽松。
    // 字面量须带 u64 后缀：裸整数字面量按 i32 推断，64MiB×137 在 const 求值期溢出（E0080）。
    const MAX_DATA_ARROW_B64_LEN: usize = (64u64 * 1024 * 1024 * 137 / 100) as usize;
    if let Some(b64) = &req.data_arrow {
        if req.operation != DsqpOperation::BulkInsert {
            return Err(pks_common::error::PksError::ValidationError(format!(
                "data_arrow is only allowed for bulk_insert operations (got {:?})",
                req.operation
            )));
        }
        if b64.len() > MAX_DATA_ARROW_B64_LEN {
            return Err(pks_common::error::PksError::CapacityExceeded(format!(
                "data_arrow base64 length {} exceeds estimated limit {} (decoded > 64MB)",
                b64.len(), MAX_DATA_ARROW_B64_LEN
            )));
        }
    }
    // 安全修复：data 的深度/节点数校验。此前 validate_value_depth 只作用于
    // req.filters，req.data（INSERT/UPDATE 真正载荷）无任何嵌套守卫——
    // 一个 16MB 的深度嵌套 JSON（如 [[[[...]]]] 数千层）能打穿下游 binary_codec
    // 编码/解码栈。此处补齐对称校验：data 深度放宽到 32 层（比 filters 的 4 层
    // 宽松，因为真实文档嵌套更常见），节点数仍受 MAX_VALUE_NODES=100k 约束。
    validate_value_depth(&req.data, 32).map_err(|e| match e {
        pks_common::error::PksError::ValidationError(msg) => {
            pks_common::error::PksError::ValidationError(format!("data: {msg}"))
        }
        other => other,
    })?;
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

/// 校验表名，防止路径遍历和其他注入攻击
///
/// 表名最终会作为文件系统路径段（`{table}.pax` / `schemas/{table}.json`，
/// 见 src/storage/pax_backend/mod.rs 与 backend_impl.rs），因此必须拒绝
/// 任何能跨目录或破坏文件系统的字符序列。
///
/// 拒绝条件：
/// - 空 / 过长（> 256 字符，防止超长名 DoS）
/// - 包含 null 字节（`\0`）
/// - 包含路径分隔符 `/` `\`
/// - 包含 `..`（路径遍历）
/// - 以 `.` 或 `-` 开头（避免 `.` 隐藏文件 / `-` 被误解析为 CLI flag）
pub fn validate_table_name(name: &str) -> pks_common::error::PksResult<()> {
    if name.is_empty() {
        return Err(pks_common::error::PksError::ValidationError(
            "table name is empty".into(),
        ));
    }
    if name.len() > 256 {
        return Err(pks_common::error::PksError::ValidationError(format!(
            "table name too long: {} chars (max 256)",
            name.len()
        )));
    }
    if name.contains('\0') {
        return Err(pks_common::error::PksError::ValidationError(
            "table name contains null byte".into(),
        ));
    }
    // 路径分隔符与遍历组件：表名只应是单段标识符
    if name.contains('/') || name.contains('\\') || name.contains("..") {
        return Err(pks_common::error::PksError::ValidationError(format!(
            "table name contains path separator or '..' (forbidden): {}",
            name
        )));
    }
    // Windows 保留名（CON/PRN/AUX/NUL/COM1-9/LPT1-9）也会破坏文件创建，
    // 但多数场景下表名含扩展名后缀（.pax），不会真正撞上保留名，这里不额外列举。
    if name.starts_with('.') || name.starts_with('-') {
        return Err(pks_common::error::PksError::ValidationError(format!(
            "table name cannot start with '.' or '-' (forbidden): {}",
            name
        )));
    }
    // 系统前缀保留（B9 防仿冒）：用户表不得使用系统命名空间前缀，防止
    // 混淆内部表豁免判定（`__` 前缀 = 审计/CDC 等内部表，绕过归属注入/
    // 过滤）或伪造系统列语义（`_pks_` 前缀 = _pks_uid/_pks_owner 系统列）。
    if name.starts_with("__") || name.starts_with("_pks_") {
        return Err(pks_common::error::PksError::ValidationError(format!(
            "table name cannot start with system-reserved prefix '__' or '_pks_' (forbidden): {}",
            name,
        )));
    }
    Ok(())
}

/// storage 层建表校验：与 [`validate_table_name`] 同规则，但放行
/// [`system_tables::SYSTEM_TABLES`] 白名单里的**精确**系统表名（内部
/// ensure 路径建 `__audit_log`/`__pks_identity_links` 等系统表用）。
///
/// B9 边界不变：白名单是精确匹配——`__fake`、`__audit_log_x` 等仿冒名
/// 依旧被拒；只有可信内部代码以字面量常量调用才进得来。
pub fn validate_table_name_system(name: &str) -> pks_common::error::PksResult<()> {
    if crate::system_tables::is_system_table(name) {
        return Ok(());
    }
    validate_table_name(name)
}

/// PROTO-002：校验 backup_path 防止路径遍历攻击
///
/// 拒绝包含 `..` 的路径，拒绝绝对路径（仅允许相对路径），
/// 拒绝 null 字节注入。
///
/// 安全修复：除了拒绝 .. / 绝对路径 / null 字节外，
/// 还强制 backup_path 必须以 .pksb 扩展名结尾，防止覆盖系统配置文件
/// （如 .env / Cargo.toml / config/settings.json）。
pub fn validate_backup_path(path: &str) -> pks_common::error::PksResult<()> {
    if path.is_empty() {
        return Err(pks_common::error::PksError::ValidationError(
            "backup_path is empty".into(),
        ));
    }
    // null 字节注入防护
    if path.contains('\0') {
        return Err(pks_common::error::PksError::ValidationError(
            "backup_path contains null byte".into(),
        ));
    }
    // 路径遍历防护：拒绝任何包含 .. 的路径组件
    let path_obj = std::path::Path::new(path);
    for component in path_obj.components() {
        use std::path::Component;
        match component {
            Component::ParentDir => {
                return Err(pks_common::error::PksError::ValidationError(format!(
                    "backup_path contains '..' (path traversal forbidden): {}",
                    path
                )));
            }
            Component::RootDir => {
                return Err(pks_common::error::PksError::ValidationError(format!(
                    "backup_path must be relative (absolute path forbidden): {}",
                    path
                )));
            }
            Component::Prefix(_) => {
                return Err(pks_common::error::PksError::ValidationError(format!(
                    "backup_path contains drive prefix (forbidden): {}",
                    path
                )));
            }
            _ => {}
        }
    }
    // 安全修复：强制 .pksb 扩展名，防止覆盖系统文件（.env / Cargo.toml 等）
    if !path.ends_with(".pksb") {
        return Err(pks_common::error::PksError::ValidationError(format!(
            "backup_path must end with '.pksb' extension (got: {}). This prevents overwriting system files.",
            path
        )));
    }
    // 安全修复：拒绝隐藏文件（以 . 开头的文件名组件）
    for component in path_obj.components() {
        if let std::path::Component::Normal(os_str) = component
            && let Some(s) = os_str.to_str()
            && s.starts_with('.')
            && s != "."
            && s != ".."
        {
            return Err(pks_common::error::PksError::ValidationError(format!(
                "backup_path contains hidden file component '{}': {}",
                s, path
            )));
        }
    }
    Ok(())
}

/// 🟠-18.104: 校验目录路径（backup/restore 端点用）。
/// 拒绝 `..` / null 字节 / 绝对路径 / Windows 盘符前缀 / 隐藏文件。
/// 与 `validate_backup_path` 区别：不强求 `.pksb` 扩展名（目录可含多文件）。
pub fn validate_dir_path(path: &str) -> pks_common::error::PksResult<()> {
    if path.is_empty() {
        return Err(pks_common::error::PksError::ValidationError(
            "dir path is empty".into(),
        ));
    }
    if path.contains('\0') {
        return Err(pks_common::error::PksError::ValidationError(
            "dir path contains null byte".into(),
        ));
    }
    let path_obj = std::path::Path::new(path);
    for component in path_obj.components() {
        use std::path::Component;
        match component {
            Component::ParentDir => {
                return Err(pks_common::error::PksError::ValidationError(format!(
                    "dir path contains '..' (path traversal forbidden): {}",
                    path
                )));
            }
            Component::RootDir => {
                return Err(pks_common::error::PksError::ValidationError(format!(
                    "dir path must be relative (absolute path forbidden): {}",
                    path
                )));
            }
            Component::Prefix(_) => {
                return Err(pks_common::error::PksError::ValidationError(format!(
                    "dir path contains drive prefix (forbidden): {}",
                    path
                )));
            }
            _ => {}
        }
    }
    for component in path_obj.components() {
        if let std::path::Component::Normal(os_str) = component
            && let Some(s) = os_str.to_str()
            && s.starts_with('.')
            && s != "."
            && s != ".."
        {
            return Err(pks_common::error::PksError::ValidationError(format!(
                "dir path contains hidden component '{}': {}",
                s, path
            )));
        }
    }
    Ok(())
}

fn validate_value_depth(val: &Value, max_depth: usize) -> pks_common::error::PksResult<()> {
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
) -> pks_common::error::PksResult<()> {
    *node_count += 1;
    // VAL2: 超过总节点数上限则拒绝，防止 DoS
    if *node_count > MAX_VALUE_NODES {
        return Err(pks_common::error::PksError::ValidationError(format!(
            "value node count exceeds {} limit",
            MAX_VALUE_NODES
        )));
    }
    if current > max {
        return Err(pks_common::error::PksError::ValidationError(format!(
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

#[cfg(test)]
mod tests {
    use super::*;

    // ── validate_table_name tests ──────────────────────────────────────

    #[test]
    fn validate_table_name_accepts_normal() {
        assert!(validate_table_name("users").is_ok());
        assert!(validate_table_name("my_table_v2").is_ok());
        assert!(validate_table_name("Table123").is_ok());
    }

    #[test]
    fn validate_table_name_rejects_empty() {
        assert!(validate_table_name("").is_err());
    }

    #[test]
    fn validate_table_name_rejects_path_separators() {
        assert!(validate_table_name("a/b").is_err());
        assert!(validate_table_name("a\\b").is_err());
        assert!(validate_table_name("../etc/passwd").is_err());
        assert!(validate_table_name("..\\..\\windows").is_err());
    }

    #[test]
    fn validate_table_name_rejects_null_byte() {
        assert!(validate_table_name("test\0table").is_err());
    }

    #[test]
    fn validate_table_name_rejects_too_long() {
        let long_name = "a".repeat(257);
        assert!(validate_table_name(&long_name).is_err());
    }

    #[test]
    fn validate_table_name_rejects_dot_prefix() {
        assert!(validate_table_name(".hidden").is_err());
    }

    #[test]
    fn validate_table_name_rejects_dash_prefix() {
        assert!(validate_table_name("-table").is_err());
    }

    // ── B9：系统保留前缀（归属章/系统列防仿冒）─────────────────────────

    #[test]
    fn validate_table_name_rejects_system_prefixes() {
        // `__` = 内部表（审计/CDC）豁免前缀；`_pks_` = 系统列前缀。
        // 用户仿冒任一前缀可豁免归属过滤/混淆系统表语义。
        assert!(validate_table_name("__audit_log").is_err(), "'__' 前缀应拒绝");
        assert!(validate_table_name("_pks_orders").is_err(), "'_pks_' 前缀应拒绝");
        // 正常表名不受影响（含下划线开头但不撞前缀）。
        assert!(validate_table_name("_orders").is_ok());
        assert!(validate_table_name("pkx_orders").is_ok());
    }

    #[test]
    fn validate_table_name_system_whitelist_is_exact() {
        // 系统变体：白名单精确表名放行（storage 层内部 ensure 路径用）。
        assert!(validate_table_name_system("__audit_log").is_ok());
        assert!(validate_table_name_system("__pks_identity_links").is_ok());
        // 仿冒名（前缀相似但不在白名单）依旧拒绝——B9 边界不变。
        assert!(validate_table_name_system("__fake").is_err());
        assert!(validate_table_name_system("__audit_log_x").is_err());
        assert!(validate_table_name_system("__pks_identity_links2").is_err());
        // 普通表名走原规则（放行），其余用户面拒绝项也原样拒绝。
        assert!(validate_table_name_system("orders").is_ok());
        assert!(validate_table_name_system("../evil").is_err());
    }

    // ── validate_request table name integration ────────────────────────

    #[test]
    fn validate_request_rejects_path_traversal_in_table() {
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "../../etc/passwd".into(),
            ..Default::default()
        };
        assert!(validate_request_default(&req).is_err());
    }

    // ── validate_backup_path tests (existing, keep passing) ────────────

    #[test]
    fn validate_backup_path_accepts_relative() {
        assert!(validate_backup_path("backup/data.pksb").is_ok());
    }

    #[test]
    fn validate_backup_path_rejects_parent_ref() {
        assert!(validate_backup_path("../secret").is_err());
    }

    #[test]
    fn validate_backup_path_rejects_absolute() {
        assert!(validate_backup_path("/etc/passwd").is_err());
    }

    #[test]
    fn validate_backup_path_rejects_null_byte() {
        assert!(validate_backup_path("backup\0data").is_err());
    }
}

#[cfg(test)]
mod validate_data_arrow_tests {
    use super::*;
    use pks_common::protocol_types::operation::DsqpOperation;
    use pks_common::protocol_types::request::DsqpRequest;

    fn req(op: DsqpOperation, data_arrow: Option<String>) -> DsqpRequest {
        DsqpRequest {
            operation: op,
            table: "t".into(),
            data_arrow,
            ..Default::default()
        }
    }

    #[test]
    fn data_arrow_only_for_bulk_insert() {
        // Insert 单条携带 → 拒（fail-closed 防载荷混淆）
        let r = req(DsqpOperation::Insert, Some("AAAA".into()));
        let err = validate_request_default(&r).unwrap_err();
        assert!(err.to_string().contains("only allowed for bulk_insert"), "{err}");
        // BulkInsert 携带 → 放行（4 字节 base64 远低于 64MB 门）
        let r = req(DsqpOperation::BulkInsert, Some("AAAA".into()));
        assert!(validate_request_default(&r).is_ok());
        // 无 data_arrow → 任何操作不受影响
        let r = req(DsqpOperation::Select, None);
        assert!(validate_request_default(&r).is_ok());
    }

    #[test]
    fn data_arrow_oversize_rejected() {
        // base64 长度超 64MiB×1.37 → 拒
        let huge = "A".repeat(64 * 1024 * 1024 * 137 / 100 + 1);
        let r = req(DsqpOperation::BulkInsert, Some(huge));
        let err = validate_request_default(&r).unwrap_err();
        assert!(err.to_string().contains("exceeds estimated limit"), "{err}");
    }

    #[test]
    fn credential_sensitive_table_rejected() {
        // plan31 2.1：__pks_users 等凭证表拒一切外部 DSQP（含 Select）
        for t in ["__pks_users", "__pks_credentials", "__pks_roles"] {
            let mut r = req(DsqpOperation::Select, None);
            r.table = t.into();
            let err = validate_request_default(&r).unwrap_err();
            assert!(err.to_string().contains("credential material"), "{t}: {err}");
        }
    }

    #[test]
    fn immutable_table_write_rejected_read_allowed() {
        // __audit_log：Select 放行 / Delete 拒
        let mut sel = req(DsqpOperation::Select, None);
        sel.table = "__audit_log".into();
        assert!(validate_request_default(&sel).is_ok(), "审计表可读");
        let mut del = req(DsqpOperation::Delete, None);
        del.table = "__audit_log".into();
        let err = validate_request_default(&del).unwrap_err();
        assert!(err.to_string().contains("不可变系统表"), "{}", err);
    }
}
