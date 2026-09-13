use super::RemoteShardBackend;
use super::rpc::{NodeRpcClient, PassthroughRpc};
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
    /// 创建 RemoteShardBackend
    pub fn new(
        local: Arc<dyn StorageBackend>,
        config: ClusterConfig,
        hook: Arc<dyn WalReplicationHook>,
        rpc: Arc<dyn NodeRpcClient>,
    ) -> Self {
        Self {
            local,
            config,
            hook,
            rpc,
            leader_id: parking_lot::RwLock::new(None),
            known_leader_term: parking_lot::RwLock::new(0),
            read_decider: None,
            shard_router: None,
            two_phase: None,
            hook_registry: None,
            entity_graph: parking_lot::RwLock::new(None),
            stateless_mode: false,
            compute_cache: None,
            per_shard_leader_slot: parking_lot::RwLock::new(None),
            shard_coordinators: parking_lot::RwLock::new(std::collections::HashMap::new()),
        }
    }

    /// CR-2026-09-08-P18：注入 per-shard coordinator（engine 装配）。
    pub fn set_shard_coordinators(
        &self,
        map: std::collections::HashMap<
            crate::distributed::shard_router::ShardId,
            Arc<crate::distributed::replication::ReplicationCoordinator>,
        >,
    ) {
        *self.shard_coordinators.write() = map;
    }

    /// CR-2026-09-08-P3：启用 per-shard Leader 认知表（Multi-Raft 部署）。
    ///
    /// 启用后路由优先查动态表（`update_shard_leader` 同步），miss 回退静态
    /// ShardMap。由 engine builder 在注册 shard 级 leader_change_hook 前调用。
    pub fn enable_per_shard_leader_tracking(&self) {
        let mut w = self.per_shard_leader_slot.write();
        if w.is_none() {
            *w = Some(parking_lot::RwLock::new(HashMap::new()));
        }
    }

    /// CR-2026-09-08-P3：更新某 shard 的 Leader 认知（leader_change_hook 驱动）。
    ///
    /// `(Some(leader), term)` = 该 shard 确认 Leader；`(None, term)` = 该 shard
    /// step down（移除条目，路由回退静态 ShardMap，等待新选举）。
    /// 同 shard 只接受 ≥ 已知 term 的更新（防旧消息回写）。
    pub fn update_shard_leader(
        &self,
        shard: crate::distributed::shard_router::ShardId,
        leader: Option<NodeId>,
        term: u64,
    ) {
        let slot = self.per_shard_leader_slot.read();
        if let Some(ref table) = *slot {
            let mut w = table.write();
            match leader {
                Some(id) => {
                    let accept = w
                        .get(&shard)
                        .map(|(_, known_term)| term >= *known_term)
                        .unwrap_or(true);
                    if accept {
                        w.insert(shard, (id, term));
                    }
                }
                None => {
                    w.remove(&shard);
                }
            }
        }
    }

    /// CR-2026-09-08-P3：查询某 shard 的动态 Leader 认知（未启用/未知 → None）。
    pub fn shard_leader_of(
        &self,
        shard: crate::distributed::shard_router::ShardId,
    ) -> Option<NodeId> {
        let slot = self.per_shard_leader_slot.read();
        slot.as_ref()?
            .read()
            .get(&shard)
            .map(|(id, _)| *id)
    }

    /// Phase 2：注入分片路由器
    pub fn with_shard_router(mut self, router: Arc<ShardRouter>) -> Self {
        self.shard_router = Some(router);
        self
    }

    /// Phase 2：注入 2PC 协调器
    pub fn with_two_phase(mut self, coord: Arc<TwoPhaseCoordinator>) -> Self {
        self.two_phase = Some(coord);
        self
    }

    /// 统一钩子体系：注入 `HookRegistry`（PksHook）。
    ///
    /// 不设置则 hook_registry = None，leader_dml 跳过③闸门/单节点 after_wal——
    /// 即权限/新鲜度/归属/审计钩子全部失效（非"零开销"的良性跳过，是安全能力缺失）。
    /// 生产构建路径（PksDbBuilder.build → build_remote_backend）恒注入；
    /// None 仅出现在直接构造 RemoteShardBackend 的测试。
    /// 注入后 leader_dml 的③闸门、单节点 after_wal、节点前/后经此 registry 触发。
    pub fn with_hook_registry(mut self, registry: Arc<crate::hooks::HookRegistry>) -> Self {
        self.hook_registry = Some(registry);
        self
    }

    /// 注入 Lease 读决策器（由 DistributedRuntime 在构造时调用）
    pub fn with_read_decider(
        mut self,
        decider: Arc<crate::distributed::leader_lease::FollowerReadDecider>,
    ) -> Self {
        self.read_decider = Some(decider);
        self
    }

    /// Phase 3：标记为存算分离模式（计算节点无本地状态）。
    ///
    /// 设置后 `should_read_locally()` 强制返回 false，所有读操作经 shard_router 转发到存储节点，
    /// 避免落到 EmptyStorageBackend 返回空结果。
    pub fn with_stateless_mode(mut self, stateless: bool) -> Self {
        self.stateless_mode = stateless;
        self
    }

    /// Phase 1b: 注入计算节点热行缓存（仅 stateless_mode 下生效）。
    pub fn with_compute_cache(
        mut self,
        cache: crate::distributed::compute_cache::ComputeNodeCache,
    ) -> Self {
        self.compute_cache = Some(cache);
        self
    }

    /// 若 cache 存在则注入，否则返回 self（供 StatelessComputeNode::storage_backend 链式调用）。
    pub fn with_compute_cache_if_any(
        mut self,
        cache: Option<crate::distributed::compute_cache::ComputeNodeCache>,
    ) -> Self {
        if cache.is_some() {
            self.compute_cache = cache;
        }
        self
    }

    /// 单节点模式（passthrough 透传到本地 backend，零开销）
    pub fn single_node(local: Arc<dyn StorageBackend>) -> Self {
        Self {
            local,
            config: ClusterConfig::single_node(),
            hook: Arc::new(crate::distributed::wal_hook::NoopReplicationHook),
            rpc: Arc::new(PassthroughRpc),
            leader_id: parking_lot::RwLock::new(Some(NodeId::new(1))),
            known_leader_term: parking_lot::RwLock::new(1), // 单节点 term 1
            read_decider: None,
            shard_router: None,
            two_phase: None,
            hook_registry: None,
            entity_graph: parking_lot::RwLock::new(None),
            stateless_mode: false,
            compute_cache: None,
            per_shard_leader_slot: parking_lot::RwLock::new(None),
            shard_coordinators: parking_lot::RwLock::new(std::collections::HashMap::new()),
        }
    }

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
    pub(super) fn resolve_target_shard_leader(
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

    pub(super) fn resolve_target_node(&self, table: &str, key: i64) -> NodeId {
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
    pub(super) fn is_target_leader(&self, table: &str, key: i64) -> bool {
        let target = self.resolve_target_node(table, key);
        target == self.config.local_id
    }

    /// 读前检查：Leader 或 lease 有效 → 允许本地读（返回 Ok(())）。
    ///
    /// Bug 1 加固：原实现仅对 ReadIndex/RedirectToLeader 记日志后仍本地读，导致
    /// Follower lease 过期时返回非线性一致（过期）数据。现改为返回错误，强制调用方
    /// 不读到过期数据。调用方（scan_*）应在 Err 时改走 Leader 路由或拒绝。
    /// LeaseRead / 本地是 Leader / 无 decider（单节点）三种安全情况仍返回 Ok。
    pub(super) fn ensure_safe_read(&self) -> PksResult<()> {
        if self.read_decider.is_none() || self.is_local_leader() {
            return Ok(());
        }
        if let Some(ref decider) = self.read_decider {
            match decider.decide_read_mode() {
                crate::distributed::leader_lease::ReadMode::LeaseRead => Ok(()),
                crate::distributed::leader_lease::ReadMode::ReadIndex
                | crate::distributed::leader_lease::ReadMode::RedirectToLeader => {
                    tracing::warn!("Follower lease 已过期，拒绝本地非一致读；请重路由到 Leader");
                    Err(crate::error::PksError::DatabaseError(
                        "Follower lease 已过期，读取需重路由到 Leader 以保证线性一致".into(),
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
    pub(super) fn merge_remote_scan(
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
                    tracing::error!(error = %e, "跨分片 scan 分片失败——返回错误而非不完整结果");
                    return Err(e);
                }
                Err(e) => {
                    tracing::error!(panic = ?e, "跨分片 scan 线程 panic");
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
    pub(super) fn should_read_locally(&self) -> bool {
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
    pub(super) fn should_read_table_locally(&self, table: &str, key: i64) -> bool {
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
    pub(super) fn schema_fields_of(&self, table: &str) -> Option<Vec<String>> {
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
    pub(super) fn read_redirect_target(&self, table: &str, key: i64) -> Option<NodeId> {
        let target = self.resolve_target_node(table, key);
        (target != self.config.local_id).then_some(target)
    }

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
    pub(super) fn route_target(&self) -> NodeId {
        let leader = *self.leader_id.read();
        leader.unwrap_or(self.config.local_id)
    }

    /// 序列化 CompactValue[] 为二进制载荷（用于 Raft 日志复制）
    ///
    /// 使用 `binary_codec` 的 `encode_value_to_bytes` 逐条编码。
    /// 状态机 Apply 时通过 `decode_value_from_bytes` 还原。
    pub(super) fn serialize_values(&self, values: &[CompactValue]) -> Vec<u8> {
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
    pub(super) fn leader_dml(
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
    pub(super) fn invalidate_cache_entry(&self, table: &str, key: i64) {
        if self.stateless_mode
            && let Some(ref cache) = self.compute_cache
        {
            cache.invalidate(table, key);
        }
    }
}
