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

            // Follower 先持久化完整 Raft 日志（含 WalEntry 数据），再 Apply
            // Follower 必须同步 fsync（Raft 持久化承诺）
            self.persist_entries(&request.entries, true);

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
    fn check_prev_log_match(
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
        ReplicationStats {
            role: inner.role,
            current_term: inner.current_term,
            commit_index: inner.commit_index,
            next_log_index: inner.next_log_index,
            match_index: inner.match_index.clone(),
            is_single_node: self.is_single_node(),
        }
    }
}
