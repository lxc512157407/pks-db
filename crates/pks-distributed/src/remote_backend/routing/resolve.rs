//! 路由解析与读写判定（自 routing.rs 1:1 下沉）：目标 shard 解析 / 安全读 / 本地读判定 / 远端 scan 归并。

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

    /// Phase 2：分片感知路由
    ///
    /// 根据 table + key 计算目标节点：
    /// - 有 ShardRouter → 返回 (shard_leader_node)
    /// - 无 ShardRouter（Phase 1）→ 返回集群 Leader
    ///
    /// 返回 `Some(node_id)` 表示本节点应处理（是目标 shard 的 Leader），
    /// 返回 `None` 表示本节点不是目标（需转发到目标节点）。
    /// CR-2026-09-08-P18b：shard 维度的 Leader 解析（merge_remote_scan 用）。
    /// 与 resolve_target_node 同语义但直接以 shard_id 入参。
    pub(crate) fn resolve_target_shard_leader(
        &self,
        shard: &crate::distributed::shard_router::ShardId,
    ) -> Option<NodeId> {
        // 本机仲裁（P18）：本机该 shard coordinator 是 Leader → 本机
        if let Some(coord) = self.shard_coordinators.read().get(shard)
            && coord.is_leader()
        {
            return Some(self.config.local_id);
        }
        // 动态认知优先
        if let Some(dynamic) = self.shard_leader_of(*shard) {
            return Some(dynamic);
        }
        // 静态回退
        self.shard_router
            .as_ref()?
            .shard_leader(*shard)
    }

    pub(crate) fn resolve_target_node(&self, table: &str, key: i64) -> NodeId {
        if let Some(ref router) = self.shard_router
            && let Some((shard_id, static_leader)) = router.route(table, key)
        {
            // CR-2026-09-08-P3：per-shard 动态 Leader 认知优先于静态 ShardMap
            // 分配（Multi-Raft 各 shard 独立选举，静态分配不随选举更新）。
            // 未知 shard（未接线/选举未发生）回退静态 leader。
            //
            // CR-2026-09-08-P18 环熔断：动态认知可能互相矛盾（A 认 B、B 认 A
            // ——更新时机差异），无条件信任会形成双向转发环（insert A→B→A→…
            // 直到超时）。仲裁：本机该 shard coordinator 实时 role 为 Leader →
            // 目标恒为本机（Leader 对自己身份的判断永远权威，term 已由选举
            // 层保证单调）。
            if let Some(coord) = self.shard_coordinators.read().get(&shard_id)
                && coord.is_leader()
            {
                return self.config.local_id;
            }
            if let Some(dynamic) = self.shard_leader_of(shard_id) {
                return dynamic;
            }
            return static_leader;
        }
        self.route_target()
    }

    /// 本节点是否应该处理该 table+key 的写操作
    ///
    /// - Phase 1：本节点是集群 Leader
    /// - Phase 2：本节点是目标 shard 的 Leader
    pub(crate) fn is_target_leader(&self, table: &str, key: i64) -> bool {
        let target = self.resolve_target_node(table, key);
        target == self.config.local_id
    }

    /// 读前检查：Leader 或 lease 有效 → 允许本地读（返回 Ok(())）。
    ///
    /// Bug 1 加固：原实现仅对 ReadIndex/RedirectToLeader 记日志后仍本地读，导致
    /// Follower lease 过期时返回非线性一致（过期）数据。现改为返回错误，强制调用方
    /// 不读到过期数据。调用方（scan_*）应在 Err 时改走 Leader 路由或拒绝。
    /// LeaseRead / 本地是 Leader / 无 decider（单节点）三种安全情况仍返回 Ok。
    pub(crate) fn ensure_safe_read(&self) -> PksResult<()> {
        if self.read_decider.is_none() || self.is_local_leader() {
            return Ok(());
        }
        if let Some(ref decider) = self.read_decider {
            match decider.decide_read_mode() {
                crate::distributed::leader_lease::ReadMode::LeaseRead => Ok(()),
                crate::distributed::leader_lease::ReadMode::ReadIndex
                | crate::distributed::leader_lease::ReadMode::RedirectToLeader => {
                    tracing::warn!("follower lease expired; refusing local non-consistent read, reroute to leader");
                    Err(crate::error::PksError::DatabaseError(
                        pks_common::i18n::msg(
                            "follower lease expired; read must reroute to leader for linearizability",
                            &[],
                        ),
                    ))
                }
            }
        } else {
            Ok(())
        }
    }

    /// 跨分片扫描辅助：并行向所有分片发送 scan 请求，合并结果
    ///
    /// - 无 ShardRouter → 单分片，直接走本地 backend
    /// - 单节点模式 → 直接走本地 backend
    /// - 多分片 → 并行向各分片 Leader 发送 scan，合并结果
    ///
    /// `local_rows`：本节点持有的分片结果（调用方已扫描完毕）
    /// `filters`：过滤条件（远程分片推过滤下推，本地分片已在调用前过滤）
    pub(crate) fn merge_remote_scan(
        &self,
        table: &str,
        mut local_rows: Vec<Row>,
        filters: &HashMap<String, serde_json::Value>,
    ) -> PksResult<Vec<Row>> {
        // CR-2026-09-08-P13：内部表（`__` 前缀：审计/CDC 等系统表）是每节点
        // 本地表，不参与分片路由——此前无差别 merge 会把 __audit_log 跨节点
        // remote_scan（对端再触发自身审计读，转发风暴直至 5s 超时；真转发
        // E2E 首跑暴露）。本地行即全量。
        if crate::auth::is_internal_table(table) {
            return Ok(local_rows);
        }
        let Some(router) = &self.shard_router else {
            return Ok(local_rows);
        };
        if self.config.replication.is_single_node() {
            return Ok(local_rows);
        }

        // CR-2026-09-08-P19：分片按**表名**哈希（compute_shard_id 的分片键是
        // 表名/亲和组），一张表只存在于一个 shard——原实现对单表 scan 枚举
        // **全部**分片 leader 转发（其余分片无此表；对端为查不存在的表再
        // 转发/报错，嵌套成转发风暴直至超时）。改为只读该表所在 shard：
        // 本机不是其 leader 时转发该 shard leader 一次。
        //
        // CR-2026-09-08-P26：本机是该 shard 组**成员**（per-shard coordinator
        // 存在）→ Raft 复制保证本机持有该表全量副本，本地行即全量，**跳过
        // 远端合并**。当前 Multi-Raft 拓扑每个 shard 组 = 全集群（每节点都有
        // 所有 shard 的 coordinator），此判定下 merge 恒跳过——原转发只对
        // "shard 组 ⊂ 集群"（未来局部副本拓扑）才有意义，而当前拓扑下它
        // 只会把同一份数据从对端再拉一遍（E2E：N3 本地 3 行 + remote_scan
        // 3 行 = 6 行重复）。
        let target_shard = router
            .compute_shard_id(table, 0)
            .unwrap_or(crate::distributed::shard_router::ShardId::new(0));
        if self.shard_coordinators.read().contains_key(&target_shard) {
            return Ok(local_rows);
        }

        // 非成员拓扑（shard 组 ⊂ 集群，未来局部副本）：转发该 shard leader。
        let local_id = self.config.local_id;
        let rpc = Arc::clone(&self.rpc);
        let filters = filters.clone();
        let handles: Vec<_> = std::iter::once(target_shard).filter_map(|shard| {
                // CR-2026-09-08-P18b：转发目标用 resolve（动态认知 + 本机 leader
                // 仲裁）——直接读静态 shard_leader 会与 is_target_leader 的动态
                // 判定互相矛盾（A 静态转 B、B 动态转 A = 双向环）。
                let leader = self.resolve_target_shard_leader(&shard)?;
                // 跳过本节点（本地分片结果已在 local_rows 中）
                if leader == local_id {
                    return None;
                }
                let table_s = table.to_string();
                let rpc = Arc::clone(&rpc);
                let filters = filters.clone();
                Some(std::thread::spawn(move || -> PksResult<Vec<Row>> {
                    rpc.remote_scan(leader, &table_s, &filters)
                }))
            })
            .collect();

        for h in handles {
            match h.join() {
                Ok(Ok(rows)) => local_rows.extend(rows),
                Ok(Err(e)) => {
                    // 🟠-17.8: 部分分片失败必须传播——返回不完整结果当完整结果是静默数据丢失。
                    // 对齐 count 路径（L1262-1264）用 ?? 传播错误的语义。
                    tracing::error!(error = %e, "cross-shard scan shard failed; returning error instead of partial results");
                    return Err(e);
                }
                Err(e) => {
                    tracing::error!(panic = ?e, "cross-shard scan thread panicked");
                    return Err(PksError::Internal(
                        "cross-shard scan thread panicked".into(),
                    ));
                }
            }
        }

        Ok(local_rows)
    }

    /// 判断点查是否可以本地执行（Leader 或 Follower Lease 有效期内）
    ///
    /// - Leader / 单节点 → 本地读
    /// - Follower + LeaseRead（Lease 安全窗口内）→ 本地读（零 RTT）
    /// - Follower + ReadIndex / RedirectToLeader → 转发到 Leader（保证线性一致）
    /// - 存算分离（stateless_mode）→ 强制远程读，避免落到 EmptyStorageBackend
    pub(crate) fn should_read_locally(&self) -> bool {
        if self.stateless_mode {
            return false;
        }
        if self.is_local_leader() {
            return true;
        }
        match self.read_decider.as_ref() {
            None => true, // 无 decider（单节点或未配置）→ 本地读
            Some(decider) => {
                matches!(
                    decider.decide_read_mode(),
                    crate::distributed::leader_lease::ReadMode::LeaseRead
                )
            }
        }
    }

    /// CR-2026-09-08-P24：读路径的表级本地判定（scan/count/get 的统一入口）。
    ///
    /// 在 [`should_read_locally`]（全局 lease 视角）之上补两级先决判定：
    /// ① **本机是该表所在 shard 的 Leader → 权威本地读**——本机对该 shard
    ///   的数据就是最新（Raft leader 语义），不依赖全局 lease 视角。原判定
    ///   在"本机是 shard leader 但全局 follower"的场景会误转发到全局
    ///   leader，对端对这张表再 merge 转发回来 = ping-pong 环（E2E P20
    ///   残留卡点的病灶：点查转发的对端其内部 scan 再次向外转发）。
    /// ② **内部表（`__` 前缀）→ 每节点本地表**（P13/P13b 语义在读转发
    ///   路径的补全——策略表/审计表读不再被 lease 过期误转发）。
    /// ③ 其余沿用全局 lease 决策（原语义）。
    pub(crate) fn should_read_table_locally(&self, table: &str, key: i64) -> bool {
        if self.stateless_mode {
            return false;
        }
        if self.is_target_leader(table, key) {
            return true;
        }
        if crate::auth::is_internal_table(table) {
            return true;
        }
        self.should_read_locally()
    }

    /// CR-2026-09-08-P27：取表的 schema 字段名序（转发 body 的命名字段格式用）。
    ///
    /// 来源：注入的 entity graph（DDL 复制维护，与集群一致）。无 schema
    /// （未注入/表未注册）返回 None——调用方退回旧位置数组格式。
    pub(crate) fn schema_fields_of(&self, table: &str) -> Option<Vec<String>> {
        let guard = self.entity_graph.read();
        guard
            .as_ref()
            .and_then(|g| {
                pks_common::entity::registry::get_entity(g.as_ref(), table).map(|e| {
                    e.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>()
                })
            })
    }

    /// CR-2026-09-08-P24：lease 过期读的转发目标（表级 shard 路由）。
    ///
    /// 返回 `Some(target)` = 转发目标（≠ 本机）；`None` = 目标解析为本机
    /// （认知竞态兜底）——调用方应退回本地读而非自转发。
    pub(crate) fn read_redirect_target(&self, table: &str, key: i64) -> Option<NodeId> {
        let target = self.resolve_target_node(table, key);
        (target != self.config.local_id).then_some(target)
    }
}
