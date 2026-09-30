use super::*;
impl RaftLogStore {
    /// 后台 fsync 线程主循环（持有文件句柄，避免每次 open 系统调用）
    ///
    /// 攒批策略：
    /// 1. 收到第一个请求后阻塞等待，超时由 `max_batch_wait` 控制
    /// 2. 在窗口内继续 try_recv 攒批
    /// 3. 攒完后单次 `sync_all()`，通知所有等待者
    pub(crate) fn fsync_loop(
        sync_file: File,
        rx: crossbeam_channel::Receiver<FsyncRequest>,
        shutdown: Arc<AtomicBool>,
        synced_index: Arc<AtomicU64>,
        max_batch_wait: Duration,
    ) {
        let mut pending: Vec<FsyncRequest> = Vec::new();

        while !shutdown.load(Ordering::Relaxed) {
            // 阻塞等待第一个请求（超时 100ms 以便定期检查 shutdown）
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(req) => {
                    pending.push(req);
                    // 攒批窗口：max_batch_wait 内尽量多收
                    let deadline = std::time::Instant::now() + max_batch_wait;
                    collect_batch_in_window(&rx, deadline, &mut pending);
                }
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            }

            if pending.is_empty() {
                continue;
            }

            // 执行 fsync（直接持有文件句柄，避免 open）
            let max_index = pending.iter().map(|r| r.last_index).max().unwrap_or(0);
            let result = sync_file.sync_all();

            match &result {
                Ok(()) => {
                    synced_index.store(max_index, Ordering::SeqCst);
                    tracing::trace!(max_index, pending = pending.len(), "raft_log fsync 完成");
                }
                Err(e) => {
                    tracing::warn!(error = %e, "raft_log fsync failed");
                }
            }

            // 通知所有等待者（io::Result 不实现 Clone，按 result 重新构造）
            notify_pending_waiters(pending.drain(..), &result);
        }

        // 关闭时做最后一次 fsync
        let _ = sync_file.sync_all();
        tracing::info!("raft_log fsync thread exiting");
    }

    /// 追加一批完整的 RaftLogEntry
    ///
    /// 1. 序列化每条 entry → 写入 BufWriter（快速，无 fsync）
    /// 2. flush BufWriter 到 OS page cache
    /// 3. 根据 `wait_fsync` 决定是否同步等待 fsync 完成
    pub fn append_entries(&mut self, entries: &[RaftLogEntry], wait_fsync: bool) -> io::Result<()> {
        if entries.is_empty() {
            return Ok(());
        }

        // 故障注入（failpoints feature）：写 WAL 失败必须干净上抛，
        // 不得 panic 或静默吞（组提交调用方据此决定重试/报错）。
        #[cfg(feature = "failpoints")]
        fail::fail_point!("raft_log_append", |_| {
            Err(io::Error::new(
                io::ErrorKind::Other,
                "injected raft_log_append failure",
            ))
        });

        // 1. 序列化并写入 BufWriter
        let mut buf = Vec::new();
        for entry in entries {
            Self::encode_entry(&mut buf, entry)?;
        }
        self.file.write_all(&buf)?;

        // 2. flush 到 page cache
        self.file.flush()?;

        // 3. 更新 next_index
        if let Some(last) = entries.last() {
            self.next_index = last.index + 1;
        }

        // 🟠-3: 更新 index→term 映射（持久化条目的 term 记录）
        {
            let mut map = self.term_for_index.lock();
            for entry in entries {
                map.insert(entry.index, entry.term);
            }
        }

        // 4. fsync 策略
        if wait_fsync {
            let last_index = entries.last().map(|e| e.index).unwrap_or(0);
            let (done_tx, done_rx) = std::sync::mpsc::channel();
            let req = FsyncRequest {
                last_index,
                done_tx: Some(done_tx),
            };

            self.fsync_tx
                .send(req)
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "fsync channel closed"))?;

            match done_rx.recv_timeout(RAFT_LOG_SYNC_TIMEOUT) {
                Ok(Ok(())) => {}
                Ok(Err(e)) => return Err(e),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        pks_common::i18n::msg("raft_log fsync timed out after 30s", &[]),
                    ));
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "fsync done channel closed",
                    ));
                }
            }
        } else {
            // 异步 fsync：发送请求但不等待
            let last_index = entries.last().map(|e| e.index).unwrap_or(0);
            let _ = self.fsync_tx.send(FsyncRequest {
                last_index,
                done_tx: None,
            });
        }

        Ok(())
    }

    /// 同步 fsync（阻塞等待完成）
    pub fn sync(&mut self) -> io::Result<()> {
        #[cfg(feature = "failpoints")]
        fail::fail_point!("raft_log_sync", |_| {
            Err(io::Error::new(
                io::ErrorKind::Other,
                "injected raft_log_sync failure",
            ))
        });
        self.file.flush()?;
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let last_index = self.next_index.saturating_sub(1);

        self.fsync_tx
            .send(FsyncRequest {
                last_index,
                done_tx: Some(done_tx),
            })
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "fsync channel closed"))?;

        match done_rx.recv_timeout(RAFT_LOG_SYNC_TIMEOUT) {
            Ok(result) => result,
            Err(_) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                pks_common::i18n::msg("raft_log sync timed out", &[]),
            )),
        }
    }
}
