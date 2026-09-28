use super::{ReplicationCoordinator, ReplicationStats};
use crate::distributed::transport::{AppendEntriesRequest, AppendEntriesResponse};
use crate::distributed::types::{NodeRole, RaftLogEntry};
use parking_lot::Mutex;

impl ReplicationCoordinator {
    // ─── Follower 侧：处理 AppendEntries ───

    /// 处理 Leader 发来的 AppendEntries 请求
    ///
    /// Follower 节点调用此方法响应 Leader 的复制请求。
    pub fn handle_append_entries(&self, request: AppendEntriesRequest) -> AppendEntriesResponse {
        let mut inner = self.inner.lock();

        // 1. 检查 term
        if request.term < inner.current_term {
            return AppendEntriesResponse {
                shard_id: request.shard_id,
                term: inner.current_term,
                success: false,
                match_index: inner.commit_index,
            };
        }

        // 2. 更新任期（如果 Leader 的 term 更高）
        let term_changed = if request.term > inner.current_term {
            inner.current_term = request.term;
            inner.voted_for = None;
            true
        } else {
            false
        };
        inner.role = NodeRole::Follower;
        inner.known_leader = Some(request.leader_id);
        // P3 Pre-Vote 条件3 时效锚点（唯一入口）：此处已过 `term < current_term` 的
        // 过期过滤（步骤 1 提前返回），故必为**合法 Leader 消息**（含空心跳）。
        // `pre_vote()` 据此拒绝「Leader 仍在窗口内活着」时的探票——若缺这一条，
        // 一个日志已更新但被分区的节点可凭跟随者的无脑授予凑够 pre-vote 多数派，
        // 抬高任期并迫使仍能触达多数派的健康 Leader 退位。
        inner.last_leader_contact = Some(std::time::Instant::now());

        // 🟠-3 修复：prevLogIndex/prevLogTerm 一致性检查。
        // 此前仅比较 index（prev_log_index <= commit_index），不查 term，导致日志分叉场景下
        // Follower 错误接受冲突条目。改为：
        // 1. prev_log_index == 0：Follower 空日志，视为匹配（Leader 从头开始重传）
        // 2. prev_log_index <= commit_index：已 commit 的条目 term 隐含匹配（Raft 保证已 commit 不可撤）
        // 3. prev_log_index > commit_index：必须查本地 term_for_index 与 request.prev_log_term 比较
        let prev_ok = Self::check_prev_log_match(
            request.prev_log_index,
            request.prev_log_term,
            inner.commit_index,
            inner.next_log_index,
            &self.log_store,
        );

        if term_changed {
            drop(inner);
            self.persist_state();
        } else {
            drop(inner);
        }

        // CR-2026-09-06-E1/E2：接受合法 Leader 的消息（含心跳）→ 通知选举层与路由层。
        // 这是 🔴-1（Follower 计时器永不因心跳重置 → 周期性选举颠簸）与
        // 🔴-2（Leader 路由表永不更新 → Follower 本地执行读写）的修复接线点：
        // 回调由 runtime 装配（Weak<ElectionManager>::handle_leader_message +
        // RemoteShardBackend::update_known_leader），见 runtime/builder.rs。
        // 每条合法消息都触发（心跳频率 ~百 ms 级，回调是计时器重置 + RwLock 写，
        // 开销可忽略）；幂等：重复通知同 (leader, term) 无副作用。
        // 在 drop(inner) 后触发：回调可能锁 ElectionManager 内部状态，不在持锁内调用。
        {
            use std::sync::atomic::{AtomicU32, Ordering as AtomicOrdering};
            static AE_CNT: AtomicU32 = AtomicU32::new(0);
            let n = AE_CNT.fetch_add(1, AtomicOrdering::Relaxed);
        }
        self.notify_leader_change(Some(request.leader_id), request.term);

        // 3. 检查 prevLogIndex/prevLogTerm 匹配
        // 简化：如果 prev_log_index <= commit_index，视为匹配
        if !prev_ok {
            let inner = self.inner.lock();
            return AppendEntriesResponse {
                shard_id: request.shard_id,
                term: inner.current_term,
                success: false,
                match_index: inner.commit_index,
            };
        }

        // CR-2026-09-06-E4c：日志连续性防御（纵深防御，配合 Leader 端 E4/E4b）。
        // prev 匹配后，本批首条 index 必须恰为 prev_log_index + 1——大于它意味着
        // [prev+1, first) 区间会留下空洞（Follower 直接追加到日志尾部）。Leader 端
        // 已在重试路径保证对齐，这里挡住任何其他来源（版本混部/bug）的错位请求。
        // 小于它（重发已有序列）无害——幂等覆盖。
        if let Some(first) = request.entries.first()
            && first.index > request.prev_log_index + 1
        {
            tracing::warn!(
                prev_log_index = request.prev_log_index,
                first_index = first.index,
                "拒绝制造日志空洞的 AppendEntries（first.index != prev+1）"
            );
            let inner = self.inner.lock();
            return AppendEntriesResponse {
                shard_id: request.shard_id,
                term: inner.current_term,
                success: false,
                match_index: inner.commit_index,
            };
        }

        // 4. 应用日志条目到状态机（锁已在步骤 2 释放）
        let match_index = if request.entries.is_empty() {
            // Heartbeat
            request.prev_log_index
        } else {
            // P1-1: 截断分叉后缀——若本地已有相同 index 但不同 term 的条目，
            // 从该 index 起截断（Raft Log Matching Property）。
            // 不截断会导致日志分叉不被修复 + 双重 apply。
            // 截断失败（🟠-17.9）时拒绝本次 AppendEntries。
            if let Some(resp) = self.truncate_divergent_entries(&request.entries, request.shard_id)
            {
                return resp;
            }

            // CR-2026-09-06-E5：成员变更条目的 Follower 侧应用。
            // membership.rs:36-39 的设计文档声明 Follower"立即 apply_membership_change"，
            // 但实现从未接线——Leader 提交成员变更后单方面切 config，Follower 停在
            // 旧配置 → 新旧节点对 majority 的认知不同 → 单步变更的安全性前提被破坏。
            // 此处按文档契约接线：收到 membership 条目即应用（apply_membership_change
            // 幂等：已存在的 Add 跳过、不存在的 Remove 无效果，重放安全）。
            // 注意：成员变更先于 state machine apply——它不进存储引擎（只是 config）。
            for entry in &request.entries {
                if let Some(ref change) = entry.membership {
                    let new_count = self.config.write().apply_membership_change(change);
                    tracing::info!(
                        index = entry.index,
                        kind = ?change.kind,
                        target = ?change.target_id(),
                        new_node_count = new_count,
                        "Follower 应用成员变更（Raft 日志驱动）"
                    );
                }
            }

            // Follower 先持久化完整 Raft 日志（含 WalEntry 数据），再 Apply
            // Follower 必须同步 fsync（Raft 持久化承诺）。
            // 持久化失败必须拒绝本次 AppendEntries——原实现吞错后照常 apply 并回
            // success，崩溃恢复时这些条目不存在 → 已 ACK 数据静默丢失。
            if let Err(e) = self.persist_entries(&request.entries, true) {
                tracing::error!(error = %e, "Follower Raft 日志持久化失败，拒绝本次 AppendEntries");
                return AppendEntriesResponse {
                    shard_id: request.shard_id,
                    term: self.inner.lock().current_term,
                    success: false,
                    match_index: 0,
                };
            }

            if let Some(resp) = self.apply_entries_on_follower(&request.entries, request.shard_id) {
                return resp;
            }
            request
                .entries
                .last()
                .map(|e| e.index)
                .unwrap_or(request.prev_log_index)
        };

        // 5. 更新 commitIndex + next_log_index
        {
            let mut inner = self.inner.lock();
            if request.leader_commit > inner.commit_index {
                inner.commit_index = request.leader_commit.min(match_index);
            }
            // 内存模式（无 log_store）下，next_log_index 不由 persist_entries 更新，
            // 必须在此显式推进，否则后续 AppendEntries 的 prev_ok 检查
            // （prev_log_index < next_log_index）永远失败 → 必须重试。
            if match_index >= inner.next_log_index {
                inner.next_log_index = match_index + 1;
            }
        }

        AppendEntriesResponse {
            shard_id: request.shard_id,
            term: self.inner.lock().current_term,
            success: true,
            match_index,
        }
    }

    /// P1-1: 截断分叉后缀——若本地已有相同 index 但不同 term 的条目，
    /// 从该 index 起截断（Raft Log Matching Property）。
    ///
    /// 截断失败（🟠-17.9）时返回 `Some(拒绝响应)`，调用方应直接 return；
    /// 否则返回 `None`（继续 persist_entries + apply）。
    fn truncate_divergent_entries(
        &self,
        entries: &[RaftLogEntry],
        shard_id: u32,
    ) -> Option<AppendEntriesResponse> {
        let store = self.log_store.as_ref()?;
        #[allow(unreachable_code)]
        let store = self.log_store.as_ref()?;
        for entry in entries {
            let existing_term = store.lock().term_for_index(entry.index);
            if let Some(existing_term) = existing_term
                && existing_term != entry.term
            {
                tracing::warn!(
                    index = entry.index,
                    local_term = existing_term,
                    leader_term = entry.term,
                    "日志分叉：截断从 index {} 开始的冲突条目",
                    entry.index
                );
                if let Err(e) = store.lock().truncate(entry.index) {
                    tracing::error!(error = %e, "截断分叉日志失败");
                    // 🟠-17.9 修复：truncate 失败时拒绝本次 AppendEntries。
                    // 原实现只 break 循环但继续 persist_entries+apply——新条目
                    // 追加到未被截断的旧分叉后缀之上→日志破裂。
                    return Some(AppendEntriesResponse {
                        shard_id,
                        term: self.inner.lock().current_term,
                        success: false,
                        match_index: 0,
                    });
                }
                break; // truncate 已删掉该 index 及之后全部
            }
        }
        None
    }

    /// Follower 端顺序 Apply 一批条目。
    ///
    /// 任一条目 Apply 失败时返回 `Some(拒绝响应)`，调用方应直接 return；
    /// 全部成功返回 `None`。
    fn apply_entries_on_follower(
        &self,
        entries: &[RaftLogEntry],
        shard_id: u32,
    ) -> Option<AppendEntriesResponse> {
        // plan41 §11.19：⑥节点 apply 环节注入点（容错恢复核心——nemesis 验证
        // "apply 中途故障 → Leader 重试/重启后 WAL 重放恢复一致性"）。
        // failpoints 关闭时零开销；注入形态 = apply 整批拒绝（成功位置不受控）。
        #[cfg(feature = "failpoints")]
        fail::fail_point!("follower_apply_entries", |_| {
            Some(AppendEntriesResponse {
                shard_id,
                term: self.inner.lock().current_term,
                success: false,
                match_index: 0,
            })
        });

        for entry in entries {
            if let Err(e) = self.state_machine.apply(entry) {
                tracing::error!(
                    error = %e,
                    index = entry.index,
                    "Follower Apply 失败"
                );
                return Some(AppendEntriesResponse {
                    shard_id,
                    term: self.inner.lock().current_term,
                    success: false,
                    match_index: 0,
                });
            }
        }
        None
    }

    /// 🟠-3: prevLogIndex/prevLogTerm 一致性检查（纯函数，避免持锁嵌套）。
    ///
    /// 规则：
    /// 1. prev_log_index == 0：Follower 空日志，视为匹配（Leader 从头开始重传）
    /// 2. prev_log_index <= commit_index：已 commit 的条目 term 隐含匹配（Raft 保证已 commit 不可撤）
    /// 3. prev_log_index > commit_index：查本地 term_for_index 与 prev_log_term 比较；
    ///    无 log_store（纯内存模式）则用 next_log_index 判定（按顺序 apply 保证 index 连续）。
    pub(crate) fn check_prev_log_match(
        prev_log_index: u64,
        prev_log_term: u64,
        commit_index: u64,
        next_log_index: u64,
        log_store: &Option<Mutex<crate::distributed::raft_log::RaftLogStore>>,
    ) -> bool {
        // prev_log_index == 0（首条日志）或已 commit 的日志必然匹配
        if prev_log_index == 0 || prev_log_index <= commit_index {
            true
        } else if let Some(store) = log_store {
            match store.lock().term_for_index(prev_log_index) {
                Some(local_term) => local_term == prev_log_term,
                None => false,
            }
        } else {
            // 无 log_store（纯内存模式）：next_log_index 是下一个预期 index——
            // prev_log_index >= next_log_index 说明请求指向尚未到达的位置（空洞）。
            //
            // ⚠️ 已知边界：内存模式不保留 term 历史，无法对 prev_log_term 做
            // 精确校验（RaftLogStore 的 term_for_index 不在）。Raft 生产部署必须
            // 用 with_persistence（RaftLogStore）才获 Log Matching Property 完整
            // 保证；内存模式依赖"顺序 apply + 同 term 不并发 Leader"假设——跨 term
            // 分叉场景（分区后新 Leader）此保证不成立。
            // wal_divergence_tests::divergent_entry_rejected 用持久日志模式锚定
            // 此边界；内存模式走保守路径（index 连续性判定 + 空 panic 防倒退）。
            prev_log_index < next_log_index
        }
    }

    /// 获取复制统计信息
    pub fn stats(&self) -> ReplicationStats {
        let inner = self.inner.lock();
        // CR-2026-09-08-P8：暴露快照边界——自动 compaction 判定依据
        // （next_log_index - last_included_index），内存模式无日志恒 0。
        let last_included_index = self
            .log_store
            .as_ref()
            .map(|s| s.lock().last_included_index())
            .unwrap_or(0);
        ReplicationStats {
            role: inner.role,
            current_term: inner.current_term,
            commit_index: inner.commit_index,
            next_log_index: inner.next_log_index,
            last_included_index,
            match_index: inner.match_index.clone(),
            is_single_node: self.is_single_node(),
        }
    }
}

#[cfg(test)]
mod tests {
    //! plan41 批 16: replication follower 集成档测试
    //! 覆盖: handle_append_entries 核心路径 + check_prev_log_match 矩阵 + term/role 状态转换
    
    use super::*;
    use crate::distributed::transport::{AppendEntriesRequest, AppendEntriesResponse};
    use crate::distributed::types::{NodeRole, RaftLogEntry};
    use crate::storage::wal::{WalEntry, WalLsn, WalOpType, TxnId};

    /// 复用已有 TestStorage（lib.rs pub(crate) 导出，勿手写内联 mock——trait 20+ 方法）
    fn make_test_coordinator() -> ReplicationCoordinator {
        use crate::distributed::transport::PassthroughTransport;
        use crate::distributed::state_machine::PksDbStateMachine;
        use crate::integration_tests::TestStorage;
        use std::sync::Arc;

        let config = crate::ClusterConfig::single_node();
        let transport = Arc::new(PassthroughTransport) as Arc<dyn crate::distributed::transport::ReplicationTransport>;
        let sm = Arc::new(PksDbStateMachine::new(Arc::new(TestStorage::new())));
        let hlc = Arc::new(crate::HlcClock::new(crate::distributed::types::NodeId::new(1)));

        // 单机模式：不需要 log_store（纯内存）
        ReplicationCoordinator::new(config, transport, sm, hlc)
    }

    fn make_entry(term: u64, index: u64) -> RaftLogEntry {
        let wal = WalEntry::new(
            WalLsn(index),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "t1".into(),
            index as i64,
            vec![index as u8],
        );
        RaftLogEntry::new(term, index, wal)
    }

    /// handle_append_entries: term 过时 → 拒绝
    #[test]
    fn append_entries_term_outdated_rejected() {
        let coord = make_test_coordinator();
        // 先推进 term 到 5
        let req = AppendEntriesRequest {
            shard_id: 0,
            term: 5,
            leader_id: crate::distributed::types::NodeId::new(2),
            prev_log_index: 0,
            prev_log_term: 0,
            entries: vec![],
            leader_commit: 0,
            leader_hlc_ts: 0,
        };
        let resp = coord.handle_append_entries(req);
        assert!(resp.success, "term 5 > 0 应接受");
        
        // 再发过时 term
        let req = AppendEntriesRequest {
            shard_id: 0,
            term: 3,  // 过时
            leader_id: crate::distributed::types::NodeId::new(3),
            prev_log_index: 1,
            prev_log_term: 5,
            entries: vec![make_entry(5, 2)],
            leader_commit: 2,
            leader_hlc_ts: 0,
        };
        let resp = coord.handle_append_entries(req);
        assert!(!resp.success, "term 3 < 5 应拒绝");
        assert_eq!(resp.term, 5, "响应 term 应回传 5");
    }

    /// handle_append_entries: term 更新 → 角色切换 Follower
    #[test]
    fn append_entries_term_update_switches_to_follower() {
        let coord = make_test_coordinator();
        assert_eq!(coord.role(), NodeRole::Leader, "单机模式默认 Leader");
        
        // 发更高 term
        let req = AppendEntriesRequest {
            shard_id: 0,
            term: 10,
            leader_id: crate::distributed::types::NodeId::new(2),
            prev_log_index: 0,
            prev_log_term: 0,
            entries: vec![],
            leader_commit: 0,
            leader_hlc_ts: 0,
        };
        let resp = coord.handle_append_entries(req);
        assert!(resp.success);
        assert_eq!(coord.role(), NodeRole::Follower, "term 更新后应变为 Follower");
        assert_eq!(coord.current_term(), 10, "term 应更新到 10");
    }

    /// check_prev_log_match: 纯函数矩阵（零依赖测试）
    #[test]
    fn check_prev_log_match_matrix() {
        use crate::distributed::replication::follower::ReplicationCoordinator;
        use std::sync::Arc;
        use parking_lot::Mutex;
        
        // 空 log_store = 内存模式
        let store: Option<Mutex<crate::distributed::raft_log::RaftLogStore>> = None;
        
        // 规则 1: prev_log_index == 0 → true
        assert!(ReplicationCoordinator::check_prev_log_match(0, 100, 5, 10, &store));
        
        // 规则 2: prev_log_index <= commit_index → true
        assert!(ReplicationCoordinator::check_prev_log_match(3, 5, 5, 10, &store));
        
        // 规则 3 内存模式: prev_log_index < next_log_index → true
        assert!(ReplicationCoordinator::check_prev_log_match(8, 5, 5, 10, &store));
        
        // 规则 3 内存模式: prev_log_index >= next_log_index → false (空洞)
        assert!(!ReplicationCoordinator::check_prev_log_match(10, 5, 5, 10, &store));
        assert!(!ReplicationCoordinator::check_prev_log_match(11, 5, 5, 10, &store));
    }

    /// handle_append_entries: 空 entries = 心跳（prev_log_index=0 空日志匹配）
    #[test]
    fn append_entries_heartbeat_succeeds() {
        let coord = make_test_coordinator();
        
        let req = AppendEntriesRequest {
            shard_id: 0,
            term: 5,
            leader_id: crate::distributed::types::NodeId::new(2),
            prev_log_index: 0,
            prev_log_term: 0,
            entries: vec![],  // 空 = 心跳
            leader_commit: 0,
            leader_hlc_ts: 0,
        };
        let resp = coord.handle_append_entries(req);
        assert!(resp.success, "空日志心跳（prev_log_index=0）应成功");
        assert_eq!(resp.term, 5);
    }

    /// handle_append_entries: entries 批量写入
    #[test]
    fn append_entries_batch_entries() {
        let coord = make_test_coordinator();
        
        let entries = vec![make_entry(1, 1), make_entry(1, 2), make_entry(1, 3)];
        let req = AppendEntriesRequest {
            shard_id: 0,
            term: 1,
            leader_id: crate::distributed::types::NodeId::new(2),
            prev_log_index: 0,
            prev_log_term: 0,
            entries,
            leader_commit: 3,
            leader_hlc_ts: 0,
        };
        let resp = coord.handle_append_entries(req);
        assert!(resp.success);
        assert_eq!(coord.commit_index(), 3, "leader_commit=3 应推进 commit_index");
    }
}
