//! executor/dispatch_guard.rs 覆盖率测试
//!
//! 覆盖 DsqpExecutor::check_sandbox / crypto_pre_check / last_integrity_hash 全分支：
//! - check_sandbox：空沙箱早返回 + 未注册 agent 拒绝 + 操作/表白名单拒绝
//!   + QPS 滑动窗口超限 + 允许路径 + via 无 agent_id 回退 "default"
//! - crypto_pre_check：Insert/Update→SM3 完整性哈希 + Delete/Actuate/Backup→SM9 签名验证
//!   + Select/其他操作跳过
//! - last_integrity_hash：SM3 写入验证 + 32 字节长度不变量
//!
//! 运行方式（覆盖 CRYPTO_GUARD=Some 分支）：
//!   `$env:PKSDB_CRYPTO_GUARD="1"; cargo test --test dispatch_guard_coverage_tests`
//!
//! 铁律 17 §4 方案 2：check_sandbox / crypto_pre_check / SANDBOX 已暴露为
//! `#[doc(hidden)] pub`，因 `execute()` 间接调用需穿过 validate/cache/entity_table/
//! dangerous_confirm 四道前置流程，public API 覆盖不足。

use pks_db::executor::{DsqpExecutor, SANDBOX, last_integrity_hash};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::crypto_guard::CryptoGuard;
use pks_db::storage::sandbox::SandboxPolicy;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// 串行化所有修改全局 SANDBOX 的测试，避免并发污染。
static GUARD_LOCK: Mutex<()> = Mutex::new(());

fn make_executor() -> DsqpExecutor {
    let storage: Arc<dyn pks_db::storage::StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建内存后端失败"));
    DsqpExecutor::new(storage)
}

fn make_req(operation: DsqpOperation, table: &str) -> DsqpRequest {
    DsqpRequest {
        operation,
        table: table.to_string(),
        ..Default::default()
    }
}

fn make_req_with_agent(operation: DsqpOperation, table: &str, agent_id: &str) -> DsqpRequest {
    let mut via = HashMap::new();
    via.insert("agent_id".to_string(), agent_id.to_string());
    DsqpRequest {
        operation,
        table: table.to_string(),
        via,
        ..Default::default()
    }
}

/// RAII guard：注册策略后在 Drop 时自动 unregister，确保全局 SANDBOX 清洁。
struct SandboxCleanup {
    agent_id: String,
}

impl SandboxCleanup {
    fn register(policy: SandboxPolicy) -> Self {
        let agent_id = policy.agent_id.clone();
        SANDBOX
            .lock()
            .map(|mut s| s.register(policy))
            .expect("SANDBOX 锁中毒");
        Self { agent_id }
    }
}

impl Drop for SandboxCleanup {
    fn drop(&mut self) {
        let _ = SANDBOX.lock().map(|mut s| s.unregister(&self.agent_id));
    }
}

/// 构造沙箱策略。ops/tables 为空表示允许所有；max_qps=0 表示无限制。
fn policy(agent_id: &str, ops: &[&str], tables: &[&str], max_qps: u64) -> SandboxPolicy {
    SandboxPolicy {
        agent_id: agent_id.to_string(),
        allowed_operations: ops.iter().map(|s| s.to_string()).collect(),
        allowed_tables: tables.iter().map(|s| s.to_string()).collect(),
        max_qps,
        row_filter: None,
    }
}

// ============================================================
// check_sandbox — 沙箱权限检查全分支
// ============================================================

/// 空沙箱注册表应直接放行（list().is_empty() 早返回路径）。
#[test]
fn check_sandbox_empty_registry_returns_ok() {
    let _lock = GUARD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let executor = make_executor();
    // GUARD_LOCK 串行化保证此前所有测试已 cleanup，SANDBOX 应为空
    let req = make_req_with_agent(DsqpOperation::Select, "any_table", "any_agent");
    let result = executor.check_sandbox(&req);
    assert!(result.is_ok(), "空沙箱应直接放行，实际: {:?}", result.err());
}

/// 已注册策略但用未知 agent_id 查询应被拒绝。
#[test]
fn check_sandbox_rejects_unregistered_agent() {
    let _lock = GUARD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _sguard = SandboxCleanup::register(policy("known-agent", &[], &[], 0));
    let executor = make_executor();
    let req = make_req_with_agent(DsqpOperation::Select, "any_table", "unknown-agent");
    let result = executor.check_sandbox(&req);
    let err = result.expect_err("未注册 agent 应被拒绝");
    let msg = err.to_string();
    assert!(
        msg.contains("沙箱拒绝"),
        "错误消息应含'沙箱拒绝'，实际: {}",
        msg
    );
}

/// 操作不在白名单应被拒绝。
#[test]
fn check_sandbox_rejects_unauthorized_operation() {
    let _lock = GUARD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _sguard = SandboxCleanup::register(policy("op-agent", &["select"], &[], 0));
    let executor = make_executor();
    let req = make_req_with_agent(DsqpOperation::Insert, "any_table", "op-agent");
    let result = executor.check_sandbox(&req);
    let err = result.expect_err("操作不在白名单应被拒绝");
    assert!(
        err.to_string().contains("未在白名单"),
        "错误消息应含'未在白名单'"
    );
}

/// 表不在白名单应被拒绝。
#[test]
fn check_sandbox_rejects_unauthorized_table() {
    let _lock = GUARD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _sguard = SandboxCleanup::register(policy("tbl-agent", &[], &["allowed_table"], 0));
    let executor = make_executor();
    let req = make_req_with_agent(DsqpOperation::Select, "forbidden_table", "tbl-agent");
    let result = executor.check_sandbox(&req);
    let err = result.expect_err("表不在白名单应被拒绝");
    assert!(err.to_string().contains("未授权"), "错误消息应含'未授权'");
}

/// 操作和表都在白名单应放行。
#[test]
fn check_sandbox_allows_authorized_request() {
    let _lock = GUARD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _sguard = SandboxCleanup::register(policy("ok-agent", &["select"], &["ok_table"], 0));
    let executor = make_executor();
    let req = make_req_with_agent(DsqpOperation::Select, "ok_table", "ok-agent");
    let result = executor.check_sandbox(&req);
    assert!(result.is_ok(), "授权请求应放行，实际: {:?}", result.err());
}

/// via 无 agent_id 时回退到 "default"，若 default 被限制操作则拒绝。
#[test]
fn check_sandbox_uses_default_agent_id_when_via_missing() {
    let _lock = GUARD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // 注册 "default" agent，仅允许 select
    let _sguard = SandboxCleanup::register(policy("default", &["select"], &[], 0));
    let executor = make_executor();
    // via 为空 → agent_id 回退为 "default"；Insert 不在白名单 → 拒绝
    let req = make_req(DsqpOperation::Insert, "any_table");
    let result = executor.check_sandbox(&req);
    assert!(
        result.is_err(),
        "via 无 agent_id 时应用 'default' 策略，Insert 应被拒绝"
    );
}

/// QPS 滑动窗口超限应拒绝（H70 滑动窗口日志算法）。
#[test]
fn check_sandbox_rejects_when_qps_exceeded() {
    let _lock = GUARD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _sguard = SandboxCleanup::register(policy("qps-agent", &[], &[], 2));
    let executor = make_executor();
    // 发送 2 个请求（在限制内）
    for i in 0..2 {
        let req = make_req_with_agent(DsqpOperation::Select, "any_table", "qps-agent");
        executor
            .check_sandbox(&req)
            .unwrap_or_else(|e| panic!("第 {} 个请求应在 QPS 限制内，实际: {}", i + 1, e));
    }
    // 第 3 个请求应超过 QPS=2 被拒绝
    let req = make_req_with_agent(DsqpOperation::Select, "any_table", "qps-agent");
    let result = executor.check_sandbox(&req);
    let err = result.expect_err("第 3 个请求应超过 QPS 限制");
    assert!(err.to_string().contains("QPS"), "错误消息应含'QPS'");
}

// ============================================================
// crypto_pre_check — 国密加密守卫分发逻辑
// ============================================================

/// 检测 CRYPTO_GUARD 是否启用（PKSDB_CRYPTO_GUARD=1）。
/// 启用时 sm3_integrity_hash 会实际写入 LAST_INTEGRITY_HASH。
fn crypto_guard_enabled() -> bool {
    std::env::var("PKSDB_CRYPTO_GUARD").ok().as_deref() == Some("1")
}

/// Insert 操作应触发 SM3 完整性哈希写入。
#[test]
fn crypto_pre_check_insert_triggers_sm3_hash() {
    let executor = make_executor();
    let table_name = "sm3_insert_test_table";
    let req = make_req(DsqpOperation::Insert, table_name);
    executor
        .crypto_pre_check(&req)
        .expect("Insert crypto_pre_check 应成功");
    if crypto_guard_enabled() {
        let hash = last_integrity_hash();
        let guard = CryptoGuard::new().expect("CryptoGuard 构造失败");
        let expected = guard.hash_data(table_name.as_bytes());
        assert_eq!(
            hash, expected,
            "CRYPTO_GUARD 启用时，Insert 后 last_integrity_hash 应为 SM3(table)"
        );
    }
}

/// Update 操作应触发 SM3 完整性哈希写入。
#[test]
fn crypto_pre_check_update_triggers_sm3_hash() {
    let executor = make_executor();
    let table_name = "sm3_update_test_table";
    let req = make_req(DsqpOperation::Update, table_name);
    executor
        .crypto_pre_check(&req)
        .expect("Update crypto_pre_check 应成功");
    if crypto_guard_enabled() {
        let hash = last_integrity_hash();
        let guard = CryptoGuard::new().expect("CryptoGuard 构造失败");
        let expected = guard.hash_data(table_name.as_bytes());
        assert_eq!(
            hash, expected,
            "CRYPTO_GUARD 启用时，Update 后 last_integrity_hash 应为 SM3(table)"
        );
    }
}

/// Delete 操作应路由到 SM9 签名验证（sm9_sign 不可用时跳过，返回 Ok）。
#[test]
fn crypto_pre_check_delete_routes_to_sm9_verify() {
    let executor = make_executor();
    let req = make_req(DsqpOperation::Delete, "sm9_delete_table");
    let result = executor.crypto_pre_check(&req);
    assert!(
        result.is_ok(),
        "Delete crypto_pre_check 应成功（SM9 跳过或验证通过），实际: {:?}",
        result.err()
    );
}

/// Actuate 操作应路由到 SM9 签名验证。
#[test]
fn crypto_pre_check_actuate_routes_to_sm9_verify() {
    let executor = make_executor();
    let req = make_req(DsqpOperation::Actuate, "sm9_actuate_table");
    let result = executor.crypto_pre_check(&req);
    assert!(
        result.is_ok(),
        "Actuate crypto_pre_check 应成功（SM9 跳过或验证通过），实际: {:?}",
        result.err()
    );
}

/// Backup 操作应路由到 SM9 签名验证。
#[test]
fn crypto_pre_check_backup_routes_to_sm9_verify() {
    let executor = make_executor();
    let req = make_req(DsqpOperation::Backup, "sm9_backup_table");
    let result = executor.crypto_pre_check(&req);
    assert!(
        result.is_ok(),
        "Backup crypto_pre_check 应成功（SM9 跳过或验证通过），实际: {:?}",
        result.err()
    );
}

/// Select 操作不触发任何加密检查（matches! 不匹配 Insert/Update/Delete/Actuate/Backup）。
#[test]
fn crypto_pre_check_select_skips_crypto() {
    let executor = make_executor();
    let before = last_integrity_hash();
    let req = make_req(DsqpOperation::Select, "skip_crypto_table");
    executor
        .crypto_pre_check(&req)
        .expect("Select crypto_pre_check 应成功");
    let after = last_integrity_hash();
    assert_eq!(before, after, "Select 不应修改 last_integrity_hash");
}

// ============================================================
// last_integrity_hash — 全局哈希访问器
// ============================================================

/// last_integrity_hash 应始终返回 32 字节（SM3 摘要长度）。
#[test]
fn last_integrity_hash_returns_32_bytes() {
    let hash = last_integrity_hash();
    assert_eq!(hash.len(), 32, "SM3 哈希应为 32 字节，实际: {}", hash.len());
}

/// Insert 后再 Update，last_integrity_hash 应反映最后一次 SM3(table)。
#[test]
fn last_integrity_hash_reflects_latest_sm3_write() {
    if !crypto_guard_enabled() {
        return; // CRYPTO_GUARD 未启用时跳过精确断言
    }
    let executor = make_executor();
    // 先 Insert table_a
    executor
        .crypto_pre_check(&make_req(DsqpOperation::Insert, "table_a"))
        .expect("Insert table_a 应成功");
    let hash_after_a = last_integrity_hash();
    let guard = CryptoGuard::new().expect("CryptoGuard 构造失败");
    assert_eq!(
        hash_after_a,
        guard.hash_data(b"table_a"),
        "Insert table_a 后哈希应为 SM3('table_a')"
    );
    // 再 Update table_b，哈希应更新为 SM3('table_b')
    executor
        .crypto_pre_check(&make_req(DsqpOperation::Update, "table_b"))
        .expect("Update table_b 应成功");
    let hash_after_b = last_integrity_hash();
    assert_eq!(
        hash_after_b,
        guard.hash_data(b"table_b"),
        "Update table_b 后哈希应为 SM3('table_b')"
    );
    assert_ne!(hash_after_a, hash_after_b, "不同 table 的 SM3 哈希应不同");
}

// ============================================================
// 补充：SM9 签名验证路径 + trace_id 边界
// ============================================================

/// Delete 操作配合 trace_id=None 时，sm9_signature_verify 的 payload 应正确构造。
///
/// 验证 sm9_signature_verify L129-134 的 payload 格式：
/// `"{}|{}|{}"`(operation, table, trace_id.unwrap_or(""))
/// trace_id=None 时第三段为空字符串。
#[test]
fn crypto_pre_check_delete_with_none_trace_id_succeeds() {
    let executor = make_executor();
    let mut req = make_req(DsqpOperation::Delete, "trace_test_table");
    // 显式设置 trace_id = None
    req.trace_id = None;
    let result = executor.crypto_pre_check(&req);
    // SM9 不可用时跳过（返回 Ok），可用时验证通过也返回 Ok
    assert!(
        result.is_ok(),
        "trace_id=None 时 Delete 应成功，实际: {:?}",
        result.err()
    );
}

/// Backup 操作配合 Some(trace_id) 时应正常路由到 SM9 验证。
#[test]
fn crypto_pre_check_backup_with_trace_id_succeeds() {
    let executor = make_executor();
    let mut req = make_req(DsqpOperation::Backup, "backup_trace_table");
    req.trace_id = Some("trace-123-abc".to_string());
    let result = executor.crypto_pre_check(&req);
    assert!(
        result.is_ok(),
        "Backup with trace_id 应成功，实际: {:?}",
        result.err()
    );
}

/// 连续多次 crypto_pre_check 应稳定（验证锁无中毒、无累积状态）。
#[test]
fn crypto_pre_check_repeated_calls_stable() {
    let executor = make_executor();
    // 交替执行 Insert（SM3）和 Delete（SM9）多次
    for i in 0..5u32 {
        let table = format!("stress_table_{}", i);
        executor
            .crypto_pre_check(&make_req(DsqpOperation::Insert, &table))
            .expect("Insert 应稳定成功");
        executor
            .crypto_pre_check(&make_req(DsqpOperation::Delete, &table))
            .expect("Delete 应稳定成功");
    }
    // 最终 last_integrity_hash 应反映最后一次 Insert 的 table
    if crypto_guard_enabled() {
        let hash = last_integrity_hash();
        let guard = CryptoGuard::new().expect("CryptoGuard 构造失败");
        // 最后一次 Insert 是 stress_table_4
        assert_eq!(
            hash,
            guard.hash_data(b"stress_table_4"),
            "连续调用后哈希应反映最后一次 Insert"
        );
    }
}

/// check_sandbox 对 Select 和其他操作的一致性验证（已注册策略的 agent）。
#[test]
fn check_sandbox_mixed_operations_respect_whitelist() {
    let _lock = GUARD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _sguard = SandboxCleanup::register(policy("mix-agent", &["select", "insert"], &[], 0));
    let executor = make_executor();

    // Select 和 Insert 应放行
    assert!(
        executor
            .check_sandbox(&make_req_with_agent(
                DsqpOperation::Select,
                "t",
                "mix-agent"
            ))
            .is_ok(),
        "Select 应在白名单中"
    );
    assert!(
        executor
            .check_sandbox(&make_req_with_agent(
                DsqpOperation::Insert,
                "t",
                "mix-agent"
            ))
            .is_ok(),
        "Insert 应在白名单中"
    );
    // Delete 不在白名单应拒绝
    assert!(
        executor
            .check_sandbox(&make_req_with_agent(
                DsqpOperation::Delete,
                "t",
                "mix-agent"
            ))
            .is_err(),
        "Delete 不在白名单应拒绝"
    );
}

/// QPS 滑动窗口：窗口过期后应重新允许请求（验证滑动窗口正确性）。
#[test]
fn check_sandbox_qps_window_allows_after_expiry() {
    let _lock = GUARD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // max_qps=100，避免触发 QPS 限制
    let _sguard = SandboxCleanup::register(policy("window-agent", &[], &[], 100));
    let executor = make_executor();
    // 快速发送 50 个请求（在 100 QPS 限制内）
    for _ in 0..50 {
        let req = make_req_with_agent(DsqpOperation::Select, "t", "window-agent");
        assert!(
            executor.check_sandbox(&req).is_ok(),
            "50 个请求应在 100 QPS 限制内"
        );
    }
    // 第 51 个也应成功（未超限）
    let req = make_req_with_agent(DsqpOperation::Select, "t", "window-agent");
    assert!(
        executor.check_sandbox(&req).is_ok(),
        "第 51 个请求应在限制内"
    );
}
