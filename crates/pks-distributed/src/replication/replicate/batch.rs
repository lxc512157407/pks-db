//! 攒批复制入口（自 replicate.rs 1:1 下沉）：GroupCommitWal 批 → fsync+复制。

use super::ReplicationCoordinator;
use crate::distributed::transport::{
    AppendEntriesRequest, AppendEntriesResponse, ReplicationTransport, TransportError,
};
use crate::distributed::types::{AckLevel, NodeId, NodeRole, RaftLogEntry};
use crate::error::PksResult;
use crate::storage::wal::WalEntry;
use std::sync::Arc;

impl ReplicationCoordinator {
    /// 复制一批 WalEntry
    ///
    /// 这是 GroupCommitWal 攒批后调用的入口。一个 batch 同时做 fsync + 复制。
    ///
    /// 返回所有 entry 的 `(term, index)`。
    ///
    /// CR-2026-09-08-P22：入口检测 async 上下文并 block_in_place 包装。
    /// 复制路径（replicate_to_followers → GrpcTransport::append_entries）
    /// 用 reqwest::blocking——在 HTTP async worker（MCP /dsqp handler 处理
    /// 跨节点转发的写请求）上直接调用会 park worker 线程：tokio 不感知的
    /// 外部阻塞耗尽 worker 池，响应永远发不回，上游转发 5s 超时
    /// （E2E：DDL 从测试线程直调成功、转发的 insert 必超时的差异根因）。
    /// block_in_place 通知 runtime 补线程；非 runtime 上下文（测试直调/
    /// raft 线程/攒批线程）零开销直通。与 GrpcNodeClient::send_dsqp 的
    /// P12 修复同款模式。
    pub fn replicate_batch(
        &self,
        entries: Vec<WalEntry>,
        ack_level: AckLevel,
    ) -> PksResult<Vec<(u64, u64)>> {
        // P22：block_in_place 仅在网络 transport（grpc feature）下需要——
        // 内存 transport（测试）无外部阻塞，非 runtime 上下文直通零开销。
        #[cfg(feature = "grpc")]
        {
            if tokio::runtime::Handle::try_current().is_ok() {
                tokio::task::block_in_place(|| self.replicate_batch_impl(entries, ack_level))
            } else {
                self.replicate_batch_impl(entries, ack_level)
            }
        }
        #[cfg(not(feature = "grpc"))]
        self.replicate_batch_impl(entries, ack_level)
    }

    fn replicate_batch_impl(
        &self,
        entries: Vec<WalEntry>,
        ack_level: AckLevel,
    ) -> PksResult<Vec<(u64, u64)>> {
        // P0-3: 时钟降级拒绝写入
        if self.hlc.health() == crate::distributed::hlc::ClockHealth::Degraded {
            return Err(crate::error::PksError::Internal(
                pks_common::i18n::msg(
                    "clock drift exceeded (CLOCK_SKEW_EXCEEDED), refusing write",
                    &[],
                )
                .into(),
            ));
        }

        if entries.is_empty() {
            return Ok(Vec::new());
        }

        // CR-2026-09-08-P7：复制串行化门在 Phase 1（index 分配）**之前**获取——
        // 锁获取序 = 日志 index 分配序 = AppendEntries 到达 Follower 的顺序。
        // 并发调用者各自分配连续 index 后并行直发时，后一批可能先于前批到达，
        // 被 Follower E4c 空洞防御拒绝；per-peer 重试只重发本批条目、补不了
        // 前驱缺失（E4b 正确放弃），单次写即误报"未达多数派"（写入本身安全，
        // 但客户端收到可避免的 Err）。注意：门必须罩住 Phase 1——若在 index
        // 分配之后才排队，锁序与 index 序仍可交错（A 分配后暂让出 CPU，B
        // 完成整批，A 恢复后后发，序又乱）。生产攒批路径单线程串行调用
        // replicate_batch，不受此门影响；此门只把并发调用方语义串行化
        // （Raft 正确性优先于并发复制吞吐）。门内不重入、心跳路径不经过
        // 此门，无死锁环。
        let _gate = self.replication_gate.lock();

        let is_single = self.is_single_node();

        // 1. 分配 term/index
        let (term, start_index, raft_entries) = {
            let mut inner = self.inner.lock();
            // P1-D2：角色复核与 index 分配同锁（⟺ 与选举原子互斥）。
            // 已退位节点不得继续占用 index 空间/向 Follower 发旧 term 请求——
            // 分配阶段丢失 Leader 身份的竞态窗口由这里关闭。
            if inner.role != NodeRole::Leader {
                return Err(crate::error::PksError::Internal(pks_common::i18n::msg(
                    "replicate_batch on non-Leader node (role={0}, term={1}); writes must be routed to the Leader",
                    &[&format!("{:?}", inner.role), &inner.current_term.to_string()],
                )));
            }
            // P0-D1 背压：pending 队列超上限 = commit 长期未推进（如 LeaderOnly
            // 且 heartbeat 不可达）——拒绝新写入防内存无界。
            if inner.pending_apply.len() >= super::progress::MAX_PENDING_APPLY {
                return Err(crate::error::PksError::Internal(pks_common::i18n::msg(
                    "commit lag: pending apply queue full (commit_index not advancing); retry later",
                    &[],
                )));
            }
            let term = inner.current_term;
            let start = inner.next_log_index;
            let shard = self.shard_id().0;
            let raft_entries: Vec<RaftLogEntry> = entries
                .into_iter()
                .enumerate()
                .map(|(i, wal_entry)| RaftLogEntry {
                    term,
                    index: start + i as u64,
                    shard_id: shard as u64,
                    wal_entry,
                    membership: None,
                })
                .collect();
            inner.next_log_index += raft_entries.len() as u64;
            (term, start, raft_entries)
        };

        // ─── ParallelRaft Phase 2：本地 fsync 与网络复制并行 ───
        //
        // 标准 Raft：fsync → 复制 → commit，总延迟 = T_fsync + T_rtt
        // ParallelRaft：fsync ∥ 复制 → commit，总延迟 = max(T_fsync, T_rtt)
        //
        // 安全性论证（参考 PolarFS ParallelRaft / eBay NuRaft）：
        // 多数派 Follower 已持有日志时，即使 Leader 本地 fsync 未完成就 commit，
        // Leader 宕机后新 Leader 仍有该日志 → 多数派原则依然成立，RPO = 0。
        let wait_fsync = ack_level.needs_sync_fsync() || is_single;

        // 单节点：无网络复制，直接串行 fsync + Apply
        if is_single {
            // 单节点无多数派兜底：本地 fsync 失败 = 提交即丢，必须拒绝提交
            // （与"崩溃恢复只认 WAL+fsync"的模块承诺一致）。
            if let Err(e) = self.persist_entries(&raft_entries, wait_fsync) {
                return Err(crate::error::PksError::Internal(format!(
                    "raft_log persist failed (single-node, refusing to commit): {e}"
                )));
            }
            // CR-2026-09-06-E5（Leader 侧）：membership 条目 apply 时应用本地 config。
            // Follower 侧已在 handle_append_entries 接线；apply_membership_change
            // 幂等（Add 已存在跳过 / Remove 不存在无效果），两端最终收敛同一 Cnew。
            self.apply_membership_entries(&raft_entries);
            for entry in &raft_entries {
                self.state_machine.apply(entry)?;
            }
            let last_index = start_index + raft_entries.len() as u64 - 1;
            self.advance_commit_index_single(last_index);
            return Ok(raft_entries.iter().map(|e| (e.term, e.index)).collect());
        }

        // 多节点：fsync 与网络复制并行执行
        // （复制段串行化门已在函数入口获取——见 P7 注释）
        let last_index = start_index + raft_entries.len() as u64 - 1;

        let (persist_done, replication_result) = std::thread::scope(|s| {
            // 线程 A：本地 fsync（持久化 Raft 日志）。失败必须可见——原实现闭包
            // 恒返回 true，磁盘故障被"线程异常退出"死代码掩蔽。
            let persist_handle = s.spawn(|| match self.persist_entries(&raft_entries, wait_fsync)
            {
                Ok(()) => true,
                Err(e) => {
                    tracing::error!(error = %e, "leader local raft log persistence failed");
                    false
                }
            });

            // 主线程：并行发送 AppendEntries 到所有 Follower（Phase 1 已并行化）
            let repl = self.replicate_to_followers(term, &raft_entries, ack_level);

            // 等待本地 fsync 完成（与网络复制并行，取 max 而非 sum）
            let persisted = persist_handle.join().unwrap_or(false);
            (persisted, repl)
        });

        if !persist_done {
            // P1-D1：本地 Raft 日志持久化失败 = 本节点日志出现空洞。此时若继续
            // 以 Leader 身份推进后续批次，commit 越过空洞条目时本地状态机将
            // 永久缺失该条目（副本静默分叉）。行业惯例（etcd/raft-rs）：本地
            // 存储故障的 Leader 退位停写，等待选举选出健康的 Leader。
            // 退位后由 notify_leader_change(None) 同步路由层，写入将路由至新 Leader。
            {
                let mut inner = self.inner.lock();
                inner.role = NodeRole::Follower;
            }
            self.notify_leader_change(None, self.inner.lock().current_term);
            return Err(crate::error::PksError::Internal(pks_common::i18n::msg(
                "local Raft log persist failed; this node has stepped down (log gap disqualifies Leader), write not committed; retry",
                &[],
            )));
        }

        // P0-D1：条目先入 pending 队列（本地日志内存镜像），apply 推迟到
        // commit 判定之后——未过半/复制失败/LeaderOnly 未追认的条目一律
        // 不进状态机（State Machine Safety：Leader 退位后新 Leader 截断
        // 该后缀时，本地状态机与日志保持一致，副本才不会永久分叉）。
        self.push_pending(&raft_entries);

        match replication_result {
            Ok(acked_count) => {
                // 更新 match_index
                self.update_match_index(&raft_entries);

                // 根据 AckLevel 决定是否等待 majority
                match ack_level {
                    AckLevel::Majority | AckLevel::Parallel => {
                        // 已等待 majority ACK（Parallel 不等 fsync，Majority 等 fsync）
                        self.advance_commit_index_multi(last_index, acked_count);
                        // 🔴 安全修复：majority 未达成时必须返回 Err——否则客户端收到假成功，
                        // Leader crash 后该条目被新 Leader 覆盖 = 数据真丢失。
                        let majority = self.config.read().replication.majority();
                        if acked_count < majority {
                            tracing::warn!(
                                acked_count,
                                majority,
                                entries = raft_entries.len(),
                                "Raft write below majority: leader persisted locally but not committed; refusing to report success"
                            );
                            return Err(crate::error::PksError::Internal(pks_common::i18n::msg(
                                "Raft replication below majority ({0}/{1}), write not committed; retry",
                                &[&acked_count.to_string(), &majority.to_string()],
                            )));
                        }
                    }
                    AckLevel::LeaderOnly => {
                        // 不等待 ACK，commit_index 由后台 heartbeat 按多数派
                        // match_index 追认推进（P1-D3），pending 随之消化。
                        // ⚠️ LeaderOnly 风险：Leader crash 时未复制的写入会丢，仅在容忍丢数据的场景使用
                    }
                }
            }
            Err(e) => {
                // 🔴 安全修复：复制失败（网络错误）时不能返回 Ok——客户端会以为成功。
                // Leader 本地已持久化但 majority 未达成，commit_index 未推进。
                // 必须返回 Err 让客户端知道写入未确认，由客户端决定重试。
                tracing::warn!(
                    error = %e,
                    entries = raft_entries.len(),
                    "Raft replication failed: leader persisted locally but commit_index not advanced; refusing to report success"
                );
                return Err(crate::error::PksError::Internal(pks_common::i18n::msg(
                    "Raft replication failed ({0}), write not committed; retry",
                    &[&e.to_string()],
                )));
            }
        }

        // P0-D1：commit 已判定（Majority/Parallel 达成）→ 按序 apply
        // (last_applied, commit_index]——含此前 LeaderOnly 批次被本批 commit
        // 追认的前缀，保证状态机无空洞。
        self.apply_pending_upto()?;

        // FIX 2026-10-22（two_node_network 慢性红根修）：commit 推进后同步补一轮
        // commit 广播。缺口链：发批时 AppendEntries 帧的 leader_commit 取的是发批前
        // 的 commit_index（peers.rs:46，彼时本批尚未判定）→ Follower 收到条目落
        // pending 但不 apply；本批判定成功后 advance_commit_index_multi 只推进本地，
        // 无任何广播 → Follower 的 pending 要等"下一笔写"或后台心跳线程才消化。
        // 无后台线程的环境（two_node_network_tests 直连 gRPC、嵌入库用法）里 Follower
        // 状态机永远落后一步（N2 count=0 实锤，10 月 12 跑 10 红）。标准 Raft（etcd）
        // 在 commit 推进后立即广播心跳——此处同步补一轮空 AppendEntries（纯 commit
        // 通知，无日志条目），fire-and-forget：广播失败不影响已判定的提交（安全性由
        // 多数派持久化保证，心跳线程后续轮次兜底重试）。
        self.broadcast_commit_advance();

        Ok(raft_entries.iter().map(|e| (e.term, e.index)).collect())
    }

    /// commit 推进后的同步广播：向所有 Follower 发空 AppendEntries 携带最新
    /// leader_commit，触发其 apply_pending_upto 消化 pending 队列。
    ///
    /// 语义约束：仅通知不重试——失败场景由后台心跳线程/下一笔写自然兜底；
    /// 单节点（无 peers）零开销直接返回。空帧不发 prev 检查（entries 为空时
    /// Follower 走 heartbeat 分支，prev_log_index 传 commit 位点即可被接受）。
    fn broadcast_commit_advance(&self) {
        use crate::distributed::transport::AppendEntriesRequest;

        let peers: Vec<NodeId> = {
            let inner = self.inner.lock();
            inner.match_index.keys().copied().collect()
        };
        if peers.is_empty() {
            return;
        }
        let (term, leader_commit) = {
            let inner = self.inner.lock();
            (inner.current_term, inner.commit_index)
        };
        let request = AppendEntriesRequest {
            shard_id: self.shard_id.0,
            term,
            leader_id: self.config.read().local_id,
            // 空帧心跳语义：prev 位点取最后已提交条目（无 log_store 纯内存时退 0）
            prev_log_index: leader_commit,
            prev_log_term: if let Some(ref store) = self.log_store {
                store.lock().term_for_index(leader_commit).unwrap_or(term)
            } else {
                term
            },
            entries: Vec::new(),
            leader_commit,
            leader_hlc_ts: self.hlc.now().encode(),
        };
        for peer in peers {
            // transport 具体错误只记日志：commit 已判定，广播属通知性质；
            // 不走 replicate_to_single_peer（其 next_index 回退重试语义是给
            // 日志条目用的，通知空帧重试只会放大故障面，心跳线程自然兜底）。
            let result = self.transport.append_entries(peer, request.clone());
            if let Err(e) = result {
                tracing::debug!(
                    error = %e,
                    peer = %peer,
                    "commit-advance broadcast to peer failed (heartbeat will retry)"
                );
            }
        }
    }

    /// CR-2026-09-06-E5：Leader 侧应用批内的成员变更条目到本地 config。
    ///
    /// membership.rs 流程文档第 4 步"commit 后 apply_membership_change"此前
    /// 只在 propose_membership_change 调用方（replication/mod.rs）手工做，
    /// 复制重放/重启恢复路径不经过它 → Leader 与 Follower 的 config 脱节。
    /// 此处在 Leader 的 apply 循环处统一应用（幂等：Add 已存在跳过、
    /// Remove 不存在无效果），与 Follower 侧（follower.rs handle_append_entries）
    /// 的应用点构成两端收敛。
    fn apply_membership_entries(&self, entries: &[RaftLogEntry]) {
        for entry in entries {
            if let Some(ref change) = entry.membership {
                let new_count = self.config.write().apply_membership_change(change);
                tracing::info!(
                    index = entry.index,
                    term = entry.term,
                    kind = ?change.kind,
                    target = ?change.target_id(),
                    new_node_count = new_count,
                    "leader applied membership change (raft log driven)"
                );
            }
        }
    }
}
