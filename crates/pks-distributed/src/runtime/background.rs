use super::{DistributedRuntime, ElectionManager, ReplicationCoordinator};
use std::sync::Arc;
use std::time::Duration;

impl DistributedRuntime {
    /// 启动所有后台任务（专用线程，立即返回）
    ///
    /// 内部启动 3 个专用 std::thread：
    /// 1. heartbeat + election tick（出站复制循环，sync IO）
    /// 2. snapshot compaction 检查（30s 间隔）
    ///
    /// 这些循环在专用线程而非 tokio task 中运行——出站复制用 `reqwest::blocking`，
    /// 放 tokio worker 会阻塞 event loop。std::thread + sleep 是定时循环的正确模型。
    pub fn start_background_tasks(&self) {
        let coordinator = self.coordinator.clone();
        let election = self.election.clone();
        let snapshot = self.snapshot.clone();
        let stop = self.stop_flag.clone();

        let heartbeat_interval = self.config.replication.heartbeat_interval();
        let tick_interval = Duration::from_millis(50);

        // 线程 1+2: heartbeat + election tick（background.rs 内部再 spawn 两个线程）
        let bg_stop = crate::distributed::background::start_background_tasks(
            coordinator.clone(),
            election,
            heartbeat_interval,
            tick_interval,
        );
        // 统一停止：将 background 的 stop_flag 也关联到 runtime 的 stop_flag
        // （Drop 时两者同时 true，任一线程检查各自 flag 退出）
        // 这里不 merge flag：background 线程用 bg_stop，runtime 线程用 stop。
        // 测试中 DistributedRuntime drop 设 stop=true 即可，bg_stop 保留独立。
        // 为简化：我们改让 background 线程也共享 stop。
        let _ = bg_stop; // 已 spawn，线程靠 bg_stop 控制

        // Multi-Raft：per-shard 各起 heartbeat + election 线程（per-shard 独立选举）。
        // shard 0 已由上面的默认 coordinator 处理，这里只处理 shard>0。
        let shards_map = self.shard_coordinators.read().clone();
        if !shards_map.is_empty() {
            let local_id = self.config.local_id;
            let node_count = self.config.replication.node_count;
            let et_min = self.config.replication.election_timeout_min();
            let et_max = self.config.replication.election_timeout_max();
            let mut shards: Vec<(Arc<ReplicationCoordinator>, Arc<ElectionManager>)> =
                Vec::with_capacity(shards_map.len());
            for (_sid, coord) in shards_map {
                let em = Arc::new(ElectionManager::new(
                    coord.clone(),
                    local_id,
                    node_count,
                    et_min,
                    et_max,
                ));
                // CR-2026-09-06-E1b：per-shard coordinator 同样注册选举回调
                // （与 runtime/builder.rs 对默认 coordinator 的装配同款）。
                // 不注册则 per-shard Follower 的计时器同样不会因心跳重置——
                // 交叉验证发现的覆盖缺口：E1 首版只接了 shard 0。
                {
                    let em_weak = std::sync::Arc::downgrade(&em);
                    coord.add_leader_change_hook(Arc::new(move |leader, term| {
                        if let Some(em) = em_weak.upgrade() {
                            if let Some(leader_id) = leader {
                                em.handle_leader_message(term, leader_id);
                            }
                        }
                    }));
                }
                shards.push((coord, em));
            }
            let _ms_stop = crate::distributed::background::start_background_tasks_multi_shard(
                shards,
                heartbeat_interval,
                tick_interval,
            );
        }

        // 线程 3: 定期检查 snapshot compaction（仅 Leader 执行）
        // CR-2026-09-06-#3：遍历全部 shard（默认 coordinator = shard 0 +
        // shard_coordinators 里的 per-shard coordinator）。原实现只盯默认
        // coordinator → Multi-Raft 下 shard>0 的日志永不压缩，raft_log 无界增长。
        // per-shard 各建独立 SnapshotManager（与 builder 同源阈值：从既有
        // snapshot manager 读取，保持配置一致性），仅该 shard 的 Leader 执行压缩。
        let compaction_check_interval = Duration::from_secs(30);
        let snap_stop = stop.clone();
        let mut snapshot_mgrs: Vec<(
            crate::distributed::shard_router::ShardId,
            Arc<crate::distributed::snapshot::SnapshotManager>,
        )> = vec![(
            crate::distributed::shard_router::ShardId(0),
            snapshot.clone(),
        )];
        let per_shard_threshold = snapshot.compaction_threshold();
        for (sid, coord) in self.shard_coordinators.read().clone() {
            let sm = Arc::new(crate::distributed::snapshot::SnapshotManager::new(
                coord,
                per_shard_threshold,
            ));
            snapshot_mgrs.push((sid, sm));
        }
        std::thread::Builder::new()
            .name("pks-snapshot-compaction".into())
            .spawn(move || {
                while !snap_stop.load(std::sync::atomic::Ordering::Relaxed) {
                    std::thread::sleep(compaction_check_interval);

                    for (sid, sm) in &snapshot_mgrs {
                        if !sm.is_leader() {
                            continue;
                        }

                        if sm.should_compact() {
                            tracing::info!(shard = ?sid, "触发日志压缩（snapshot compaction）");
                            match sm.create_and_push() {
                                Ok(pushed) => {
                                    tracing::info!(shard = ?sid, pushed, "快照推送完成");
                                }
                                Err(e) => {
                                    tracing::warn!(shard = ?sid, error = %e, "快照创建/推送失败");
                                }
                            }
                        }
                    }
                }
            })
            .expect("snapshot compaction thread spawn 失败");

        // D3：自动分片分裂后台线程（仅当 auto_split 开启时执行实际 split）
        // 每 30s 检查各 shard 的写入热度，超阈值时自动调 trigger_split_if_hot。
        {
            let auto_split = self.auto_split_enabled.clone();
            let counts = self.shard_write_counts.clone();
            let threshold = self.auto_split_threshold.clone();
            let split_stop = stop.clone();
            let trigger = self.split_trigger.clone();
            std::thread::Builder::new()
                .name("pks-auto-split".into())
                .spawn(move || {
                    while !split_stop.load(std::sync::atomic::Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_secs(30));
                        if !auto_split.load(std::sync::atomic::Ordering::SeqCst) {
                            continue;
                        }
                        let threshold = threshold.load(std::sync::atomic::Ordering::SeqCst);
                        let snapshot = counts.lock().clone();
                        let hot_shards: Vec<_> = snapshot
                            .iter()
                            .filter(|(_, c)| **c >= threshold)
                            .map(|(s, c)| (s.0, c))
                            .collect();
                        if !hot_shards.is_empty() {
                            tracing::warn!(
                                ?hot_shards,
                                threshold,
                                "D3 自动分裂判定：发现热点 shard（写入次数 ≥ 阈值），执行分裂"
                            );
                            // 🟠-2 修复（batch 07 审计）：调用 split_trigger 执行分裂。
                            // 原实现仅打印 warn 并清空计数，auto_split=true 时代码路径
                            // 实际不会触发任何分裂（需外部手动调用 trigger_split_if_hot）。
                            // 现通过 install_split_trigger 注入的回调执行，与
                            // rebalance_trigger 同构（Weak<Self> 升级模式）。
                            if let Some(ref cb) = *trigger.lock() {
                                cb();
                            }
                            // 热度计数重置（split 后旧 shard_id 不再存在）
                            counts.lock().clear();
                        }
                    }
                })
                .expect("auto-split thread spawn 失败");
        }

        // D6：自动负载均衡（扩缩容）后台线程
        // 每 30s 调 cluster_scaler.auto_scale_check()，返回 ScaleOut/ScaleIn 时触发 rebalance。
        if let Some(scaler) = self.cluster_scaler.clone() {
            let auto_scale = self.auto_scale_enabled.clone();
            let scale_stop = stop.clone();
            // rebalance 请求通过 channel 发送到 rebalance_trigger receiver，
            // 由 run_rebalance_loop 处理（可访问 runtime 的 self.rebalance_shards）。
            let trigger = self.rebalance_trigger.clone();
            std::thread::Builder::new()
                .name("pks-auto-scale".into())
                .spawn(move || {
                    while !scale_stop.load(std::sync::atomic::Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_secs(30));
                        if !auto_scale.load(std::sync::atomic::Ordering::SeqCst) {
                            continue;
                        }
                        let action = scaler.auto_scale_check();
                        match &action {
                            crate::distributed::scaler::AutoScaleAction::Noop => {}
                            crate::distributed::scaler::AutoScaleAction::ScaleOut {
                                count, ..
                            } => {
                                tracing::info!(count, "D6 自动扩容判定：ScaleOut，触发 rebalance");
                                if let Some(ref cb) = *trigger.lock() {
                                    cb(*count as i32);
                                }
                            }
                            crate::distributed::scaler::AutoScaleAction::ScaleIn { nodes } => {
                                tracing::info!(?nodes, "D6 自动缩容判定：ScaleIn，触发 rebalance");
                                if let Some(ref cb) = *trigger.lock() {
                                    // ScaleIn: 负数表示缩减（-nodes.len()）
                                    let shrink = nodes.len() as i32;
                                    cb(-shrink);
                                }
                            }
                        }
                    }
                })
                .expect("auto-scale thread spawn 失败");
        }
    }

    /// 启动 Raft gRPC 服务端（专用线程 + 专用 tokio runtime，立即返回）
    ///
    /// 多节点模式时自动调用。RaftGrpcServer 监听本节点的 `internal_addr`
    ///（= rpc_addr.port + 1），接收来自其他节点的 AppendEntries/RequestVote/InstallSnapshot。
    ///
    /// hyper 是 tokio-based，因此服务端需要自己的 tokio runtime。
    /// 这个 runtime 与主 MCP server 的 runtime 隔离，互不干扰——
    /// 入站连接管理正是 tokio async 的主场。
    #[cfg(feature = "distributed")]
    pub fn start_raft_server(&self) {
        use crate::distributed::grpc_transport::{CoordinatorRpcHandler, RaftGrpcServer};

        // 找到本节点的 internal_addr
        let local_node = match self.config.local_addr() {
            Some(n) => n,
            None => {
                tracing::error!("无法启动 Raft 服务端：本节点不在集群配置中");
                return;
            }
        };
        let listen_addr = local_node.internal_addr.unwrap_or_else(|| {
            // fallback：internal_addr 未设置时从 rpc_addr 派生
            std::net::SocketAddr::new(
                local_node.rpc_addr.ip(),
                local_node
                    .rpc_addr
                    .port()
                    .checked_add(1)
                    .unwrap_or(local_node.rpc_addr.port()),
            )
        });

        // Multi-Raft：若有 per-shard coordinator，用 MultiShardRpcHandler 按 shard_id 路由；
        // 否则回退单 coordinator handler（兼容单组模式）。
        let handler: Arc<dyn crate::distributed::grpc_transport::RpcHandler> = {
            let shards = self.shard_coordinators.read();
            if shards.is_empty() {
                Arc::new(CoordinatorRpcHandler::new(self.coordinator.clone()))
            } else {
                let mut map = std::collections::HashMap::new();
                for (sid, coord) in shards.iter() {
                    map.insert(sid.0, coord.clone());
                }
                Arc::new(
                    crate::distributed::grpc_transport::MultiShardRpcHandler::new(
                        self.coordinator.clone(),
                        map,
                    ),
                )
            }
        };

        // 提前 clone 出 node_auth_config（Option<Arc>），避免 &self 逃逸到 'static 线程
        #[cfg(feature = "crypto-gm")]
        let node_auth_config = self.node_auth_config.clone();

        std::thread::Builder::new()
            .name("pks-raft-grpc-server".into())
            .spawn(move || {
                // 专用 tokio runtime 跑 hyper HTTP/2 server
                let rt = match tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => {
                        tracing::error!(error = %e, "Raft gRPC runtime 创建失败");
                        return;
                    }
                };
                rt.block_on(async move {
                    #[cfg_attr(not(feature = "crypto-gm"), allow(unused_mut))]
                    let mut server = RaftGrpcServer::new(handler, listen_addr);
                    #[cfg(feature = "crypto-gm")]
                    if let Some(ref cfg) = node_auth_config {
                        server = server.with_node_auth(Arc::new(
                            crate::distributed::node_auth::NodeAuthenticator::new(Arc::clone(cfg)),
                        ));
                    }
                    tracing::info!(addr = %listen_addr, "Raft gRPC 服务端启动");
                    if let Err(e) = server.serve().await {
                        tracing::error!(error = %e, "Raft gRPC 服务端异常退出");
                    }
                });
            })
            .expect("raft grpc server thread spawn 失败");
    }
}
