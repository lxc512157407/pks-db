//! RPC 客户端契约与内置实现（Passthrough 单节点透传 / InMemory 多节点测试 / LocalBackendHandle 本地两阶段包装）。

use std::collections::HashMap;
use std::sync::Arc;

use crate::distributed::types::NodeId;
use crate::error::{PksError, PksResult};
use crate::storage::pks_backend::{CompactValue, Row, StorageBackend};

/// 节点 RPC 客户端抽象
///
/// 用于跨节点的 DML 转发（当请求路由到非本地节点时）。
pub trait NodeRpcClient: Send + Sync {
    /// 转发 insert 请求到目标节点
    ///
    /// `field_names`：values 的字段名序（与 values 一一对应）。CR-2026-09-08-P27：
    /// 转发 body 用命名字段格式（协议标准 `data: [{field: value}]`）——原
    /// `{key, values}` 位置数组格式对端 `data_array()` 会把 key/values 当作
    /// **字段名**解析：主键字段缺失 → auto_id 回退分配随机大数 key、`values`
    /// 被当作不存在的列（数据错位，E2E Follower 读回 id/val 互换的根因）。
    /// field_names 为空（无 schema 的裸 KV 场景）退回旧格式。
    fn remote_insert(
        &self,
        target: NodeId,
        table: &str,
        key: i64,
        values: &[CompactValue],
        field_names: &[String],
    ) -> PksResult<()>;

    /// 转发 update 请求到目标节点（field_names 语义同 remote_insert）
    fn remote_update(
        &self,
        target: NodeId,
        table: &str,
        key: i64,
        values: &[CompactValue],
        field_names: &[String],
    ) -> PksResult<()>;

    /// 转发 get 请求到目标节点
    fn remote_get(&self, target: NodeId, table: &str, key: i64) -> PksResult<Option<Arc<Row>>>;

    /// 转发 scan 请求到目标节点（支持可选过滤条件）
    fn remote_scan(
        &self,
        target: NodeId,
        table: &str,
        filters: &HashMap<String, serde_json::Value>,
    ) -> PksResult<Vec<Row>>;

    /// 转发 delete 请求到目标节点
    fn remote_delete(&self, target: NodeId, table: &str, key: i64) -> PksResult<()>;

    /// 转发 Prepare 请求到目标节点（2PC Phase 1）
    fn remote_prepare(
        &self,
        target: NodeId,
        txn_id: &str,
        ops: &[(String, i64, Vec<u8>)],
    ) -> PksResult<bool>;

    /// 转发 Commit 请求到目标节点（2PC Phase 2）
    fn remote_commit(&self, target: NodeId, txn_id: &str) -> PksResult<()>;

    /// 转发 Rollback 请求到目标节点（2PC Phase 2）
    fn remote_rollback(&self, target: NodeId, txn_id: &str) -> PksResult<()>;

    /// 存算分离：转发冷块读取到存储节点（计算节点 → 存储节点）。
    ///
    /// 返回 postcard 序列化的 WarmBlock bytes；`handle` 是 write_block 时存储节点
    /// 返回的不透明 token（对 SharedWal 是 LSN bytes）。
    /// 默认实现返回不支持，仅存算分离部署需要实现。
    fn remote_fetch_block(
        &self,
        target: NodeId,
        table: &str,
        block_idx: usize,
        handle: &[u8],
    ) -> PksResult<Vec<u8>> {
        let _ = (target, table, block_idx, handle);
        Err(PksError::ConfigError(
            pks_common::i18n::msg(
                "remote_fetch_block not configured: this RPC client does not support storage-compute split cold block reads",
                &[],
            )
            .into(),
        ))
    }

    /// 存算分离：转发冷块写入到存储节点（计算节点 evict → 存储节点落盘）。
    ///
    /// `warm_bytes` 是 postcard 序列化的 WarmBlock；返回存储节点分配的不透明 handle。
    /// 默认实现返回不支持。
    fn remote_store_block(
        &self,
        target: NodeId,
        table: &str,
        block_idx: usize,
        warm_bytes: &[u8],
    ) -> PksResult<Vec<u8>> {
        let _ = (target, table, block_idx, warm_bytes);
        Err(PksError::ConfigError(
            pks_common::i18n::msg(
                "remote_store_block not configured: this RPC client does not support storage-compute split cold block writes",
                &[],
            )
            .into(),
        ))
    }
}

// ────────────────────────────────────────────────────────────────────────────────
// 本地参与者（RemoteBackendHandle 实现）
// ────────────────────────────────────────────────────────────────────────────────

/// 本地存储后端的 2PC 参与者适配器
///
/// 实现 `RemoteBackendHandle`，将 `TwoPhaseCoordinator` 的 prepare/commit/rollback
/// 调用委托给本地 `StorageBackend` 的事务接口。
///
/// - **Prepare**：`begin(txn_id)` 打开事务（成功=可提交，失败=不可提交）
/// - **Commit**：`commit(txn_id)` 提交事务，使修改可见
/// - **Rollback**：`rollback(txn_id)` 回滚事务
///
/// 注：PKS-DB 的行级写锁在 `DsqpExecutor` 层（3-Phase Lock）维护，
/// 此处的 `begin/commit/rollback` 负责事务可见性的状态切换。
pub struct LocalBackendHandle {
    backend: Arc<dyn StorageBackend>,
}

impl LocalBackendHandle {
    pub fn new(backend: Arc<dyn StorageBackend>) -> Self {
        Self { backend }
    }
}

impl crate::distributed::two_phase::RemoteBackendHandle for LocalBackendHandle {
    fn prepare_commit(
        &self,
        txn_id: &str,
        _ops: &[crate::distributed::two_phase::TxnOp],
    ) -> PksResult<bool> {
        // Prepare = 打开事务。成功表示可以提交。
        // 实际写锁由 DsqpExecutor 的 3-Phase Lock 在 dispatch 时已持有，
        // 此处负责事务可见性的状态机转换。
        match self.backend.begin(txn_id) {
            Ok(_) => Ok(true),
            Err(e) => {
                tracing::warn!(txn_id = %txn_id, error = %e, "2pc prepare begin failed");
                Ok(false)
            }
        }
    }

    fn commit(&self, txn_id: &str) -> PksResult<()> {
        self.backend.commit(txn_id)
    }

    fn rollback(&self, txn_id: &str) -> PksResult<()> {
        self.backend.rollback(txn_id)
    }
}

/// Passthrough RPC 客户端（单节点模式）
pub struct PassthroughRpc;

impl NodeRpcClient for PassthroughRpc {
    fn remote_insert(
        &self,
        _target: NodeId,
        _table: &str,
        _key: i64,
        _values: &[CompactValue],
        _field_names: &[String],
    ) -> PksResult<()> {
        Err(PksError::Internal(
            pks_common::i18n::msg(
                "PassthroughRpc: single-node mode must not call remote_insert",
                &[],
            )
            .into(),
        ))
    }

    fn remote_update(
        &self,
        _target: NodeId,
        _table: &str,
        _key: i64,
        _values: &[CompactValue],
        _field_names: &[String],
    ) -> PksResult<()> {
        Err(PksError::Internal(
            pks_common::i18n::msg(
                "PassthroughRpc: single-node mode must not call remote_update",
                &[],
            )
            .into(),
        ))
    }

    fn remote_get(&self, _target: NodeId, _table: &str, _key: i64) -> PksResult<Option<Arc<Row>>> {
        Ok(None)
    }

    fn remote_scan(
        &self,
        _target: NodeId,
        _table: &str,
        _filters: &HashMap<String, serde_json::Value>,
    ) -> PksResult<Vec<Row>> {
        Ok(Vec::new())
    }

    fn remote_delete(&self, _target: NodeId, _table: &str, _key: i64) -> PksResult<()> {
        // 🟠-17.25 修复：与其他 remote_* 方法一致返回 Err——不应在单节点模式下静默成功。
        // 原实现返回 Ok(()) → 调用方认为已删但实际未删。
        Err(crate::error::PksError::Internal(
            pks_common::i18n::msg(
                "remote_delete must not be called in single-node mode",
                &[],
            )
            .into(),
        ))
    }

    fn remote_prepare(
        &self,
        _target: NodeId,
        _txn_id: &str,
        _ops: &[(String, i64, Vec<u8>)],
    ) -> PksResult<bool> {
        Err(PksError::Internal(
            pks_common::i18n::msg(
                "PassthroughRpc: single-node mode must not call remote_prepare",
                &[],
            )
            .into(),
        ))
    }

    fn remote_commit(&self, _target: NodeId, _txn_id: &str) -> PksResult<()> {
        Err(PksError::Internal(
            pks_common::i18n::msg(
                "PassthroughRpc: single-node mode must not call remote_commit",
                &[],
            )
            .into(),
        ))
    }

    fn remote_rollback(&self, _target: NodeId, _txn_id: &str) -> PksResult<()> {
        Err(PksError::Internal(
            pks_common::i18n::msg(
                "PassthroughRpc: single-node mode must not call remote_rollback",
                &[],
            )
            .into(),
        ))
    }
}

/// InMemory RPC 客户端（多节点测试用）
pub struct InMemoryRpc {
    /// target → 本地 backend 的映射
    backends: HashMap<NodeId, Arc<dyn StorageBackend>>,
}

impl InMemoryRpc {
    pub fn new(backends: HashMap<NodeId, Arc<dyn StorageBackend>>) -> Self {
        Self { backends }
    }
}

impl NodeRpcClient for InMemoryRpc {
    fn remote_insert(
        &self,
        target: NodeId,
        table: &str,
        key: i64,
        values: &[CompactValue],
        _field_names: &[String],
    ) -> PksResult<()> {
        let backend = self
            .backends
            .get(&target)
            .ok_or_else(|| PksError::Internal(format!("unknown node: {}", target)))?;
        backend.insert_binary(table, key, values)
    }

    fn remote_update(
        &self,
        target: NodeId,
        table: &str,
        key: i64,
        values: &[CompactValue],
        _field_names: &[String],
    ) -> PksResult<()> {
        let backend = self
            .backends
            .get(&target)
            .ok_or_else(|| PksError::Internal(format!("unknown node: {}", target)))?;
        backend.update_binary(table, key, values)
    }

    fn remote_get(&self, target: NodeId, table: &str, key: i64) -> PksResult<Option<Arc<Row>>> {
        let backend = self
            .backends
            .get(&target)
            .ok_or_else(|| PksError::Internal(format!("unknown node: {}", target)))?;
        backend.get(table, key)
    }

    fn remote_scan(
        &self,
        target: NodeId,
        table: &str,
        filters: &HashMap<String, serde_json::Value>,
    ) -> PksResult<Vec<Row>> {
        let backend = self
            .backends
            .get(&target)
            .ok_or_else(|| PksError::Internal(format!("unknown node: {}", target)))?;
        if filters.is_empty() {
            backend.scan(table)
        } else {
            backend.scan_filtered(table, filters)
        }
    }

    fn remote_delete(&self, target: NodeId, table: &str, key: i64) -> PksResult<()> {
        let backend = self
            .backends
            .get(&target)
            .ok_or_else(|| PksError::Internal(format!("unknown node: {}", target)))?;
        backend.delete_binary(table, key)
    }

    fn remote_prepare(
        &self,
        target: NodeId,
        txn_id: &str,
        ops: &[(String, i64, Vec<u8>)],
    ) -> PksResult<bool> {
        let backend = self
            .backends
            .get(&target)
            .ok_or_else(|| PksError::Internal(format!("unknown node: {}", target)))?;
        // 模拟 prepare：begin + 执行所有操作（成功=可提交，失败=不可提交）
        backend.begin(txn_id)?;
        for (table, key, values) in ops {
            let mut vals = Vec::new();
            let mut cursor = 0;
            while cursor < values.len() {
                if let Some((cv, consumed)) =
                    crate::storage::binary_codec::decoding::decode_value_from_bytes(
                        &values[cursor..],
                    )
                {
                    vals.push(cv);
                    cursor += consumed;
                } else {
                    break;
                }
            }
            backend.insert_binary(table, *key, &vals)?;
        }
        Ok(true)
    }

    fn remote_commit(&self, target: NodeId, txn_id: &str) -> PksResult<()> {
        let backend = self
            .backends
            .get(&target)
            .ok_or_else(|| PksError::Internal(format!("unknown node: {}", target)))?;
        backend.commit(txn_id)
    }

    fn remote_rollback(&self, target: NodeId, txn_id: &str) -> PksResult<()> {
        let backend = self
            .backends
            .get(&target)
            .ok_or_else(|| PksError::Internal(format!("unknown node: {}", target)))?;
        backend.rollback(txn_id)
    }
}
