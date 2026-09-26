//! Leader 跟踪与 DML 路由（自 routing.rs 1:1 下沉）：known_leader 维护 / route_target / leader_dml / 缓存失效。

use super::super::RemoteShardBackend;
use super::super::rpc::{NodeRpcClient, PassthroughRpc};
use crate::distributed::shard_router::ShardRouter;
use crate::distributed::two_phase::TwoPhaseCoordinator;
use crate::distributed::types::{ClusterConfig, NodeId};
use crate::distributed::wal_hook::WalReplicationHook;
use crate::error::{PksError, PksResult};
use crate::storage::pks_backend::{CompactValue, Row, StorageBackend};
use crate::storage::wal::{TxnId, WalLsn};
use std::collections::HashMap;
use std::sync::Arc;
impl RemoteShardBackend {

    /// 当前是否 Leader
    /// P2-1: 更新已知 Leader 的 id + term（Raft 层收到更高 term 的 AppendEntries 时调用）
    ///
    /// CR-2026-09-06-E2：此方法此前全仓零生产调用（🔴-2 Leader 路由断裂）。
    /// 现由 `ReplicationCoordinator::notify_leader_change` 回调组驱动
    /// （engine 侧 build_distributed_runtime 在构造本 backend 后注册）。
    pub fn update_known_leader(&self, leader_id: NodeId, term: u64) {
        let mut lid = self.leader_id.write();
        let mut kt = self.known_leader_term.write();
        // 只接受更新的 term（防止旧消息覆盖）
        if term >= *kt {
            *lid = Some(leader_id);
            *kt = term;
        }
    }

    /// CR-2026-09-06-E2：step down 时清空已知 Leader（term 内无 Leader）。
    /// update_known_leader 只写 Some，退位后旧 Leader 残影会让 Follower
    /// 继续自认是 Leader（stale self-leadership）——清 None 让 is_local_leader
    /// 回到 hook.is_leader() 的实时判断（coordinator role 已随选举更新）。
    pub fn clear_known_leader(&self) {
        *self.leader_id.write() = None;
    }

    /// 当前已知 Leader term
    pub fn known_leader_term(&self) -> u64 {
        *self.known_leader_term.read()
    }

    pub fn is_local_leader(&self) -> bool {
        // P2-1: 优先用 hook.is_leader()（实时读 coordinator role，反映选举结果）
        // 只有多节点模式 hook 是 RaftReplicationHook 时才走它；
        // 单节点模式 hook 是 NoopReplicationHook（is_leader 恒 true），leader_id 为 None → true
        let leader = *self.leader_id.read();
        match leader {
            None => true, // 单节点：自己即 Leader
            Some(id) => {
                // 多节点：用 hook 实时判断（coordinator role 随选举更新）
                id == self.config.local_id && self.hook.is_leader()
            }
        }
    }

    /// 路由到目标节点（Phase 1 简化：所有数据路由到 Leader）
    pub(crate) fn route_target(&self) -> NodeId {
        let leader = *self.leader_id.read();
        leader.unwrap_or(self.config.local_id)
    }

    /// 序列化 CompactValue[] 为二进制载荷（用于 Raft 日志复制）
    ///
    /// 使用 `binary_codec` 的 `encode_value_to_bytes` 逐条编码。
    /// 状态机 Apply 时通过 `decode_value_from_bytes` 还原。
    pub(crate) fn serialize_values(&self, values: &[CompactValue]) -> Vec<u8> {
        use crate::storage::binary_codec::encoding::encode_value_to_bytes;
        let mut buf = Vec::new();
        for v in values {
            encode_value_to_bytes(v, &mut buf);
        }
        buf
    }

    /// P1-3: Leader 执行 DML 操作
    ///
    /// - **单节点模式**（NoopReplicationHook）：直接写本地 storage（零开销透传）
    /// - **多节点模式**（RaftReplicationHook）：构造 WalEntry → 调用 hook →
    ///   coordinator 分配 term/index → 本地 Apply（state machine 写入 storage）
    ///   → 复制到 Followers
    pub(crate) fn leader_dml(
        &self,
        op_type: crate::storage::wal::WalOpType,
        table: &str,
        key: i64,
        values: &[CompactValue],
    ) -> PksResult<()> {
        // P5：在此客户端发起的 DML 入口建立根追踪上下文。
        // `distributed` feature 关闭时该模块整体不编译——这里 cfg 门控仅为防御性，
        // 同时保持本方法在非分布式配置下零追踪开销。
        #[cfg(feature = "distributed")]
        let _trace_guard = {
            let op_name = match op_type {
                crate::storage::wal::WalOpType::Insert => "dml.insert",
                crate::storage::wal::WalOpType::Update => "dml.update",
                crate::storage::wal::WalOpType::Delete => "dml.delete",
                _ => "dml.other",
            };
            let span_name = format!("{}.{}.{}", op_name, table, key);
            crate::distributed::w3c_trace::enter_trace_context(None, &span_name)
        };

        // 【统一钩子体系】③ 闸门前置（before_gate，可短路：权限/限流/新鲜度）。
        // 这是 DML 的唯一前置闸门（DDL/batch 等无 Principal 的内部写路径不挂此门，
        // 旧 hook_manager 已删除，不再有 run_leader_before 回退）。
        if let Some(reg) = &self.hook_registry {
            let mut hctx = crate::hooks::HookCtx::request(op_type, table, key);
            hctx.values = Some(values.to_vec());
            if let Some(r) = reg.run_before_gate(&hctx) {
                return r; // ShortCircuit：不进 WAL
            }
        }

        // 单节点模式：直接写本地（Noop hook 不做 Apply，需显式写）
        if self.config.replication.is_single_node() {
            let result = match op_type {
                crate::storage::wal::WalOpType::Insert => {
                    self.local.insert_binary(table, key, values)
                }
                crate::storage::wal::WalOpType::Update => {
                    self.local.update_binary(table, key, values)
                }
                crate::storage::wal::WalOpType::Delete => self.local.delete_binary(table, key),
                _ => Ok(()),
            };
            // 【统一钩子体系】④ 单节点 WAL（bitcask 即 WAL）落盘后的 after_wal。
            // 单节点也注册热区/审计取值——以前埋在 PaxBackend 深处、漏单节点路径。
            if let Some(reg) = &self.hook_registry {
                let mut hctx = crate::hooks::HookCtx::request(op_type, table, key);
                hctx.values = Some(values.to_vec());
                if result.is_ok() {
                    reg.run_after_wal(&hctx);
                }
                reg.run_after_gate(&hctx);
            }
            return result;
        }

        // 多节点模式：通过 Raft hook 复制
        let entry = crate::storage::wal::WalEntry::new(
            WalLsn(0),
            TxnId(
                // LSN 由 ReplicationCoordinator 分配
                0,
            ),
            WalLsn(
                // txn_id = 0 表示非事务性操作
                0,
            ),
            // prev_lsn = 0
            op_type,
            table.to_string(),
            key,
            self.serialize_values(values),
        );
        let result = self
            .hook
            .on_batch_flushed(&[entry], crate::distributed::types::AckLevel::Majority);

        // 【统一钩子体系】③ 闸门后置（after_gate）。多节点的 after_wal/on_batch 由
        // LocalSharedWal 触发（那里有 WalEntry 列表 + ack_level）；此处只补 after_gate。
        if let Some(reg) = &self.hook_registry {
            let hctx = crate::hooks::HookCtx::request(op_type, table, key);
            reg.run_after_gate(&hctx);
        }

        result
    }

    /// Phase 1b: 失效计算节点缓存中的单行（写操作成功后调用）。
    ///
    /// 🟡-1 修复（batch 07 审计）：本方法仅在 `stateless_mode=true` 时被调用，
    /// 此时 `self.local` 是 `EmptyStorageBackend`（不存储任何数据），
    /// 原 `self.local.delete_binary()` 是永远空跑的无操作，容易误导读者以为
    /// 「本地 PaxBackend 缓存」真的被清掉了。现移除该调用，仅保留
    /// `compute_cache.invalidate()`——stateless 计算节点只需要失效热行缓存，
    /// 不需要（也不能）碰本地存储。
    ///
    /// stateful 模式（stateless_mode=false）的缓存失效由写路径自身负责，
    /// 不经过本方法。
    pub(crate) fn invalidate_cache_entry(&self, table: &str, key: i64) {
        if self.stateless_mode
            && let Some(ref cache) = self.compute_cache
        {
            cache.invalidate(table, key);
        }
    }
}
