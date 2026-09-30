use super::*;
impl RaftLogStore {
    /// 打开或创建日志文件，并启动后台 fsync 线程（使用默认配置）
    pub fn open(dir: &Path) -> io::Result<Self> {
        Self::open_with_config(dir, RaftLogConfig::default())
    }

    /// 打开指定 shard 的日志文件（Multi-Raft：每个 shard 独立日志）。
    ///
    /// shard_id=0 用 `raft_log.dat`（兼容单 group 模式）；
    /// shard_id>0 用 `raft_log_{shard_id}.dat`。
    pub fn open_for_shard(
        dir: &Path,
        shard_id: crate::distributed::shard_router::ShardId,
    ) -> io::Result<Self> {
        Self::open_for_shard_with_config(dir, shard_id, RaftLogConfig::default())
    }

    pub fn open_for_shard_with_config(
        dir: &Path,
        shard_id: crate::distributed::shard_router::ShardId,
        config: RaftLogConfig,
    ) -> io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let fname = if shard_id.0 == 0 {
            "raft_log.dat".to_string()
        } else {
            format!("raft_log_{}.dat", shard_id.0)
        };
        let path = dir.join(&fname);
        Self::finish_open(dir, path, config)
    }

    /// 打开或创建日志文件，使用自定义配置
    ///
    /// 配置参数可通过 `update_config()` 在运行时热更新。
    pub fn open_with_config(dir: &Path, config: RaftLogConfig) -> io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join("raft_log.dat");
        Self::finish_open(dir, path, config)
    }

    /// 共用的打开逻辑（open_with_config / open_for_shard_with_config 共享）
    pub(crate) fn finish_open(dir: &Path, path: PathBuf, config: RaftLogConfig) -> io::Result<Self> {
        // 读取已有日志，找到最大 index + 重建 index→term 映射（🟠-3）
        let (next_index, existing) = Self::read_existing(&path)?;

        // 🟠-17.7: 读取持久化的快照边界（raft_snapshot_meta.dat）。
        // 重启后 last_included_index/term 不能丢失，否则 term_for_index 对
        // 已截断的范围返回 None → prevLogTerm 校验失败 → Follower 永远追不上 Leader。
        let (init_last_inc, init_last_term) = Self::read_snapshot_meta(dir).unwrap_or((0, 0));

        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .read(true)
            .open(&path)?;

        // 启动后台 fsync 线程，传一个独立的文件句柄用于 sync_all
        // （同一文件多句柄是合法的，sync_all 会刷所有句柄的 page cache）
        let sync_file = OpenOptions::new().write(true).read(true).open(&path)?;

        let (fsync_tx, fsync_rx) = bounded::<FsyncRequest>(FSYNC_CHANNEL_CAPACITY);
        let shutdown = Arc::new(AtomicBool::new(false));
        let synced_index = Arc::new(AtomicU64::new(0));

        let max_batch_wait = config.max_batch_wait;
        let shutdown_clone = shutdown.clone();
        let synced_clone = synced_index.clone();

        let handle = thread::Builder::new()
            .name("pks-raft-fsync".to_string())
            .spawn(move || {
                Self::fsync_loop(
                    sync_file,
                    fsync_rx,
                    shutdown_clone,
                    synced_clone,
                    max_batch_wait,
                );
            })?;

        Ok(Self {
            file: BufWriter::with_capacity(config.buffer_capacity, file),
            path,
            dir: dir.to_path_buf(),
            next_index,
            max_batch_size: config.max_batch_size,
            max_batch_wait: config.max_batch_wait,
            flush_bytes_threshold: config.flush_bytes_threshold,
            fsync_tx,
            handle: Some(handle),
            shutdown,
            synced_index,
            // 🟠-3: 用 read_existing 返回的映射初始化
            term_for_index: parking_lot::Mutex::new(existing),
            // P1-2: 快照边界——🟠-17.7 修复：从 raft_snapshot_meta.dat 读回持久化值
            last_included_index: AtomicU64::new(init_last_inc),
            last_included_term: AtomicU64::new(init_last_term),
        })
    }

    /// 热更新配置（不影响已启动的后台线程，影响后续 append_entries 触发策略）
    pub fn update_config(&mut self, config: RaftLogConfig) {
        self.max_batch_size = config.max_batch_size;
        self.max_batch_wait = config.max_batch_wait;
        self.flush_bytes_threshold = config.flush_bytes_threshold;
        tracing::info!(
            max_batch_size = self.max_batch_size,
            max_batch_wait_ms = self.max_batch_wait.as_millis(),
            flush_bytes = self.flush_bytes_threshold,
            "raft_log config hot-updated"
        );
    }

    /// 获取当前配置（snapshot）
    pub fn config(&self) -> RaftLogConfig {
        RaftLogConfig {
            max_batch_size: self.max_batch_size,
            max_batch_wait: self.max_batch_wait,
            flush_bytes_threshold: self.flush_bytes_threshold,
            buffer_capacity: 64 * 1024, // 仅供信息，BufWriter 已固定容量
        }
    }
}

impl Drop for RaftLogStore {
    fn drop(&mut self) {
        // 通知后台线程退出
        self.shutdown.store(true, Ordering::Relaxed);
        // 发送一个空请求唤醒线程
        let _ = self.fsync_tx.send(FsyncRequest {
            last_index: 0,
            done_tx: None,
        });
        // 等待线程退出
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

// ────────────────── 覆盖测试 ──────────────────

