use super::ReplicationCoordinator;
use crate::distributed::transport::{
    AppendEntriesRequest, AppendEntriesResponse, ReplicationTransport, TransportError,
};
use crate::distributed::types::{AckLevel, NodeId, RaftLogEntry};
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
                "时钟漂移超限（CLOCK_SKEW_EXCEEDED），拒绝写入".into(),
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
            let term = inner.current_term;
            let start = inner.next_log_index;
            let raft_entries: Vec<RaftLogEntry> = entries
                .into_iter()
                .enumerate()
                .map(|(i, wal_entry)| RaftLogEntry {
                    term,
                    index: start + i as u64,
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
                    tracing::error!(error = %e, "Leader 本地 Raft 日志持久化失败");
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
            tracing::warn!("本地 Raft 日志持久化线程异常退出");
        }

        // Apply 到本地状态机（fsync 与复制均已完成）
        // CR-2026-09-06-E5（Leader 侧）：membership 条目随批 apply 到本地 config。
        self.apply_membership_entries(&raft_entries);
        for entry in &raft_entries {
            self.state_machine.apply(entry)?;
        }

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
                                "Raft 写入未达 majority：Leader 本地已持久化但未 committed，拒绝向客户端报告成功"
                            );
                            return Err(crate::error::PksError::Internal(format!(
                                "Raft 复制未达多数派（{}/{}），写入未 committed，请重试",
                                acked_count, majority
                            )));
                        }
                    }
                    AckLevel::LeaderOnly => {
                        // 不等待 ACK，commit_index 由后台 heartbeat 推进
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
                    "Raft 复制失败：Leader 本地已持久化但 commit_index 未推进，拒绝向客户端报告成功"
                );
                return Err(crate::error::PksError::Internal(format!(
                    "Raft 复制失败（{}），写入未 committed，请重试",
                    e
                )));
            }
        }

        Ok(raft_entries.iter().map(|e| (e.term, e.index)).collect())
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
                    "Leader 应用成员变更（Raft 日志驱动）"
                );
            }
        }
    }

    /// 将日志条目复制到所有 Follower
    ///
    /// 返回成功 ACK 的节点数（含 Leader 自己）。
    pub(super) fn replicate_to_followers(
        &self,
        term: u64,
        entries: &[RaftLogEntry],
        _ack_level: AckLevel,
    ) -> Result<usize, TransportError> {
        let peers: Vec<NodeId> = {
            let inner = self.inner.lock();
            inner.match_index.keys().copied().collect()
        };

        if peers.is_empty() {
            return Ok(1); // 只有 Leader 自己
        }

        // CR-2026-09-06-E4：本批首条 index（重试切片锚点）。
        // entries 由 replicate_batch 按 start..start+n 连续分配，first().index 即锚。
        let start_index = entries.first().map(|e| e.index).unwrap_or(1);

        // 🟠-3 修复：prev_log_term 不再简化假设为当前 term，而是从本地日志查真实 term。
        // 日志分叉场景下（分区+选举），同一 index 可能有不同 term 的条目，
        // prevLogTerm 检查是 Raft 防止冲突的核心机制。
        let prev_log_index = entries.first().map(|e| e.index).unwrap_or(1) - 1;
        let prev_log_term = if prev_log_index == 0 {
            0
        } else if let Some(ref store) = self.log_store {
            store.lock().term_for_index(prev_log_index).unwrap_or(term)
        } else {
            // 无 log_store（纯内存模式）：回退到原简化假设
            term
        };

        let leader_commit = self.inner.lock().commit_index;

        let request = AppendEntriesRequest {
            shard_id: self.shard_id.0,
            term,
            leader_id: self.config.read().local_id,
            prev_log_index,
            prev_log_term,
            entries: entries.to_vec(),
            leader_commit,
            leader_hlc_ts: self.hlc.now().encode(),
        };

        // P1-2: 快照回退——若某 peer 的 next_index 已被快照截断，改发 InstallSnapshot。
        // 落后 Follower 的 AppendEntries 会一直失败（prev_log_index 条目已删），
        // 必须用快照补齐才能追上。
        let last_included = self
            .log_store
            .as_ref()
            .map(|s| s.lock().last_included_index())
            .unwrap_or(0);
        let peers_need_snapshot: Vec<NodeId> = if last_included > 0 {
            let inner = self.inner.lock();
            peers
                .iter()
                .copied()
                .filter(|&pid| {
                    let ni = inner.next_index.get(&pid).copied().unwrap_or(1);
                    ni <= last_included
                })
                .collect()
        } else {
            Vec::new()
        };
        // 对需要快照的 peer 发 InstallSnapshot（非并行，快照传输本身较重）
        self.install_snapshot_to_lagging_peers(&peers_need_snapshot, last_included);
        // 只对不需要快照的 peer 发 AppendEntries
        let peers_ae: Vec<NodeId> = peers
            .iter()
            .copied()
            .filter(|pid| !peers_need_snapshot.contains(pid))
            .collect();

        // 并行发送给所有 Follower（带 per-peer 重试：日志不匹配时降 next_index 重发）
        let majority = self.config.read().replication.majority();
        let transport_ref = &self.transport;

        let results: Vec<(NodeId, Result<AppendEntriesResponse, TransportError>)> =
            std::thread::scope(|s| {
                let handles: Vec<_> = peers_ae
                    .iter()
                    .map(|&peer_id| {
                        let req_clone = request.clone();
                        s.spawn(move || {
                            self.replicate_to_single_peer(
                                peer_id,
                                &req_clone,
                                entries,
                                term,
                                start_index,
                                transport_ref,
                            )
                        })
                    })
                    .collect();
                handles.into_iter().filter_map(|h| h.join().ok()).collect()
            });

        let _ = majority; // 暂未在并行模式下使用（已全部发出）

        // 处理结果（顺序不重要，因为已经并行完成）
        let (ack_count, matched) = Self::collect_replication_results(results, majority);

        // 批量更新 match_index（来自 AppendEntriesResponse 精确值）
        if !matched.is_empty() {
            self.update_match_index_from_responses(matched);
        }

        Ok(ack_count)
    }

    /// 对需要快照的 peer 发 InstallSnapshot（非并行，快照传输本身较重）。
    ///
    /// 仅做副作用（创建快照 + 发送 + 日志），无返回值。
    fn install_snapshot_to_lagging_peers(
        &self,
        peers_need_snapshot: &[NodeId],
        last_included: u64,
    ) {
        for &peer_id in peers_need_snapshot {
            tracing::info!(
                peer = ?peer_id,
                last_included,
                "P1-2: peer next_index <= last_included_index，改发 InstallSnapshot"
            );
            // 构造快照请求（先创建快照再发）
            match self.create_snapshot() {
                Ok(snapshot) => {
                    let req = crate::distributed::transport::InstallSnapshotRequest {
                        shard_id: self.shard_id.0,
                        term: self.inner.lock().current_term,
                        leader_id: self.config.read().local_id,
                        last_included_index: snapshot.last_included_index,
                        last_included_term: snapshot.last_included_term,
                        data: snapshot.data,
                        done: true, // 单次发送完整快照
                    };
                    if let Err(e) = self.install_snapshot_to_peer(peer_id, req) {
                        tracing::warn!(peer = ?peer_id, error = %e, "InstallSnapshot 失败");
                    }
                }
                Err(e) => {
                    tracing::warn!(peer = ?peer_id, error = %e, "创建快照失败，无法 InstallSnapshot");
                }
            }
        }
    }

    /// 单个 peer 的 AppendEntries 发送，带 per-peer 重试循环。
    ///
    /// Follower 拒绝（日志不匹配）时降 next_index 退后重发，
    /// 直到 Follower 接受或退到 prev_log_index=0（从头重传）。
    /// 返回 `(peer_id, 最终响应)`。
    fn replicate_to_single_peer(
        &self,
        peer_id: NodeId,
        request: &AppendEntriesRequest,
        entries: &[RaftLogEntry],
        term: u64,
        // CR-2026-09-06-E4：本批首条 index（重试切片的锚点）
        start_index: u64,
        transport: &Arc<dyn ReplicationTransport>,
    ) -> (NodeId, Result<AppendEntriesResponse, TransportError>) {
        let req_owned = request.clone();
        let mut resp = transport.append_entries(peer_id, req_owned.clone());
        let mut retries = 0;
        while retries < entries.len() + 2 {
            match &resp {
                Ok(r) if !r.success => {
                    // Follower 日志不匹配，降 next_index 重试
                    let prev_idx = {
                        let inner = self.inner.lock();
                        let ni = inner.next_index.get(&peer_id).copied().unwrap_or(1);
                        ni.saturating_sub(1)
                    };
                    // 如果已经退到 0 仍失败，放弃重试
                    if prev_idx == 0 && retries > 0 {
                        break;
                    }
                    self.decrement_next_index(peer_id);
                    let ni = {
                        let inner = self.inner.lock();
                        inner.next_index.get(&peer_id).copied().unwrap_or(1)
                    };
                    // CR-2026-09-06-E4b：next_index 回退越过本批首条（Follower 落后
                    // 于批开头）时停止重试——本批无法补齐 [ni, start_index) 的历史
                    // 条目（它们不在 entries 里），任何形式的重发都会在 Follower
                    // 日志留下 [ni, start_index) 空洞。正确路径是返回失败让
                    // heartbeat 常规流程对齐 next_index 后，由后续批次/快照追上。
                    if ni < start_index {
                        tracing::info!(
                            peer = %peer_id,
                            ni,
                            batch_start = start_index,
                            "peer 落后于本批首条，停止重试（等待 heartbeat 对齐后由后续批补齐）"
                        );
                        break;
                    }
                    // 构造退后后的请求：prev_log_index = ni-1
                    let prev_log_index = ni.saturating_sub(1);
                    let prev_log_term = if prev_log_index == 0 {
                        0
                    } else if let Some(ref store) = self.log_store {
                        store.lock().term_for_index(prev_log_index).unwrap_or(term)
                    } else {
                        term // 内存模式回退
                    };
                    let retry_req = AppendEntriesRequest {
                        shard_id: req_owned.shard_id,
                        term: req_owned.term,
                        leader_id: req_owned.leader_id,
                        prev_log_index,
                        prev_log_term,
                        // CR-2026-09-06-E4：按回退后的 next_index 切片重发。
                        // 原实现 entries 原样重发：prev_log_index 已递减，但
                        // Follower 匹配 prev 后从 prev+1 开始追加，条目自带
                        // index 与追加位置错位 → 日志空洞。
                        // 切片语义：ni 是 Follower 下一条预期 index，重发必须
                        // 从 ni 开始（到批尾），使 prev_log_index = ni-1 与
                        // entries[0].index = ni 严格对齐（E4b 已保证 ni >= start_index，
                        // skip 落在批内，slice 恒非空）。
                        entries: {
                            let skip = (ni - start_index) as usize;
                            entries.get(skip..).unwrap_or(&[]).to_vec()
                        },
                        leader_commit: req_owned.leader_commit,
                        leader_hlc_ts: req_owned.leader_hlc_ts,
                    };
                    resp = transport.append_entries(peer_id, retry_req);
                    retries += 1;
                }
                _ => break,
            }
        }
        (peer_id, resp)
    }

    /// 汇总并行复制结果。
    ///
    /// 返回 `(ack_count, matched)`：ack_count 含 Leader 自己的一票；
    /// matched 收集成功 ACK 的 `(peer_id, match_index)`。
    fn collect_replication_results(
        results: Vec<(NodeId, Result<AppendEntriesResponse, TransportError>)>,
        majority: usize,
    ) -> (usize, Vec<(NodeId, u64)>) {
        let mut ack_count = 1; // Leader 自己算一票
        let mut matched: Vec<(NodeId, u64)> = Vec::new();
        for (peer_id, resp) in results {
            match resp {
                Ok(resp) => {
                    if resp.success {
                        ack_count += 1;
                        // 精确收集该 Follower 确认的 match_index（来自 AppendEntriesResponse）
                        matched.push((peer_id, resp.match_index));
                        tracing::trace!(
                            peer = %peer_id,
                            match_index = resp.match_index,
                            ack_count,
                            majority,
                            "Follower ACK 成功"
                        );
                    }
                    // success=false 的 Follower 已在 per-peer 重试循环中尽力追齐，
                    // 仍失败则跳过（heartbeat 会后续补齐）。
                }
                Err(e) => {
                    tracing::warn!(peer = %peer_id, error = %e, "Follower 复制失败");
                }
            }
            // 注：并行模式无提前返回优化（已全部发出），
            // 但若 Majority 级别，达到 majority 后即可释放等待者
        }
        (ack_count, matched)
    }

    /// 更新各 Follower 的 match_index
    ///
    /// CR-2026-09-06-E6：仅推进**本次复制流程存活**的 Follower。
    /// 原实现 `for mi in inner.match_index.values_mut()` 无差别 max(last_index)——
    /// 对复制失败/无响应的 Follower 也推进 match_index，SnapshotManager 据此
    /// 误判"该 Follower 已追上"而永不发 InstallSnapshot → 落后者永久落后。
    /// 语义修正：本方法只在"整批复制成功"路径调用（replicate_batch 的 Ok 分支
    /// 与 become_leader noop），存活集合 = inner.match_index 全量——但这不等于
    /// "本次 ACK 成功"。精确更新走 update_match_index_from_responses（已由
    /// replicate_to_followers 内部调用）。为消除无差别污染，本方法改为
    /// 仅对 next_index 表明仍在线追赶的 Follower 推进，并把无差别 max 改为
    /// next_index 锚定（next_index 由 per-peer 重试维护，反映真实进度）。
    pub(super) fn update_match_index(&self, entries: &[RaftLogEntry]) {
        let last_index = entries.last().map(|e| e.index).unwrap_or(0);
        let mut inner = self.inner.lock();
        // CR-E6：先快照 next_index（迭代中不能同时不可变借用 inner）。
        let next_index_snapshot: Vec<(NodeId, u64)> = inner
            .next_index
            .iter()
            .map(|(k, v)| (*k, *v))
            .collect();
        for (peer, mi) in inner.match_index.iter_mut() {
            let ni = next_index_snapshot
                .iter()
                .find(|(p, _)| p == peer)
                .map(|(_, v)| *v)
                .unwrap_or(1);
            // next_index > last_index 说明该 peer 已确认过 last_index（重试循环
            // 推进 ni 到已 ACK 位置+1）；next_index <= last_index 说明仍在追赶
            // 或未响应——保持原 match_index，由精确路径（from_responses）推进。
            if ni > last_index {
                *mi = (*mi).max(last_index);
            }
        }
    }

    /// 根据 AppendEntriesResponse 精确更新 match_index
    ///
    /// 仅更新本次成功 ACK 的 Follower，未 ACK 的保持原值。
    /// 比 `update_match_index` 更精确，避免对未响应 Follower 的错误推进。
    fn update_match_index_from_responses(&self, matched: Vec<(NodeId, u64)>) {
        let mut inner = self.inner.lock();
        for (peer_id, mi) in matched {
            if let Some(slot) = inner.match_index.get_mut(&peer_id) {
                // match_index 单调递增：取 max
                if mi > *slot {
                    *slot = mi;
                }
            }
            // CR-2026-09-06-#24b：ACK 成功后显式推进 next_index = mi+1（Raft 论文
            // 标准维护动作，与 heartbeat 追赶路径 election.rs:350 语义对齐）。
            // 此前只更新 match_index 不推进 ni——重试路径切片锚点停在旧位置，
            // 会重发 Follower 已确认的条目（幂等但浪费往返）。
            // max 语义防乱序响应回退（旧批的 ACK 晚到时不覆盖新值）。
            // 只升不降：decrement 路径是刻意的无 mi+1 下限设计（见 decrement
            // 处注释），分叉场景下 match_index 可能 stale-high，无下限回退是
            // 对齐探测的唯一活路。
            if let Some(ni) = inner.next_index.get_mut(&peer_id) {
                let advanced = mi + 1;
                if advanced > *ni {
                    *ni = advanced;
                }
            }
        }
    }

    /// 递减某 Follower 的 next_index（日志不匹配时回退）
    /// CR-2026-09-06-#24：降指定节点 next_index（1 次 1 步）。
    /// replicate_batch 与 send_heartbeat 共用（heartbeat 失败响应也需回退）。
    ///
    /// **为什么故意不设 match_index+1 下限（CR-2026-09-06-#24b）**：
    /// 选举时只重置 next_index、不重置 match_index（election.rs become_leader），
    /// 分叉场景（Figure 8）下 match_index 可能 stale-high——Follower 在别的
    /// Leader 手下截断过冲突后缀，本节点 mi 记着已被截掉的位置。若本函数以
    /// mi+1 为下限，prev=mi 永远被拒且降不下去 → 活锁，对齐探测的唯一活路
    /// 被自己堵死。乱序 ACK（stale 成功响应把 mi 顶高）同理由此纠偏。
    /// 宁可重复探测，不可活锁。
    pub fn decrement_next_index(&self, node_id: NodeId) {
        let mut inner = self.inner.lock();
        if let Some(ni) = inner.next_index.get_mut(&node_id) {
            *ni = ni.saturating_sub(1).max(1);
        }
    }

    /// 单节点模式：推进 commitIndex
    fn advance_commit_index_single(&self, last_applied: u64) {
        let mut inner = self.inner.lock();
        if last_applied > inner.commit_index {
            inner.commit_index = last_applied;
        }
    }

    /// 多节点模式：根据 ACK 数推进 commitIndex
    /// P0-2 Figure 8：只推进 current_term 的条目（旧 term 条目不能直接 commit）
    pub(super) fn advance_commit_index_multi(&self, last_index: u64, ack_count: usize) {
        let majority = self.config.read().replication.majority();
        if ack_count >= majority {
            let mut inner = self.inner.lock();
            // Figure 8 安全检查：last_index 对应的条目 term 必须 == current_term
            let last_term = if let Some(ref store) = self.log_store {
                store.lock().term_for_index(last_index)
            } else {
                // 无 log_store：用 current_term 作保守值（当前 batch 全用 current_term 构造）
                Some(inner.current_term)
            };
            if last_term != Some(inner.current_term) {
                tracing::debug!(
                    last_index,
                    last_term = ?last_term,
                    current_term = inner.current_term,
                    "Figure 8: 拒绝推进 commit_index（条目非 current_term，等 noop commit 间接推进）"
                );
                return;
            }
            if last_index > inner.commit_index {
                inner.commit_index = last_index;
                tracing::debug!(
                    commit_index = last_index,
                    ack_count,
                    majority,
                    "commitIndex 推进到多数派确认位置"
                );
            }
        }
    }
}
