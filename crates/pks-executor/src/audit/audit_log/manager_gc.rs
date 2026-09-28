use super::*;
impl AuditLogManager {
    /// 启动 retention GC 后台线程（仿 cold GC sleeper 模式）。
    ///
    /// 双时钟触发（2026-09-05 soak v9 优化）：快速检查时钟
    /// （`gc_check_interval_secs`，默认 60s）监视热表水位，达到提前触发线
    /// （`max_entries × gc_trigger_ratio`，默认 0.8）立即 purge，不等大周期
    /// （`gc_interval_secs`）到点——高写入速率下把热表峰值从 max_entries
    /// 压到 max_entries × ratio，削掉 (1-ratio) 的峰值内存。
    ///
    /// # Panics
    ///
    /// - 若 `storage.clone()` 失败（StorageBackend clone 实现异常）
    pub fn start_retention_gc(&mut self, cfg: RetentionConfig, storage: Arc<dyn StorageBackend>) {
        // 快速检查间隔：双时钟里的小周期（0/超大 = 不快速检查，仅到点 GC）
        let check_interval = if cfg.gc_check_interval_secs > 0 {
            Duration::from_secs(cfg.gc_check_interval_secs.min(cfg.gc_interval_secs.max(60)))
        } else {
            Duration::from_secs(u64::MAX / 2) // effectively disabled
        };
        let interval = Duration::from_secs(cfg.gc_interval_secs.max(60));
        // 提前触发线：max_entries × ratio（ratio=1.0 或 max_entries=0 → 关闭）
        let trigger_line: u64 = if cfg.max_entries > 0 && cfg.gc_trigger_ratio < 1.0 {
            ((cfg.max_entries as f64) * cfg.gc_trigger_ratio.clamp(0.0, 1.0)) as u64
        } else {
            u64::MAX // effectively disabled
        };
        let gc_shutdown = Arc::new(AtomicBool::new(false));
        let gc_shutdown_for_thread = Arc::clone(&gc_shutdown);
        let head_hash = Arc::clone(&self.head_hash);
        let weak = Arc::downgrade(&storage);
        let cfg_for_thread = cfg;

        let handle = thread::Builder::new()
            .name("pks-audit-retention-gc".to_string())
            .spawn(move || {
                let mut last_purge = std::time::Instant::now();
                loop {
                    if gc_shutdown_for_thread.load(Ordering::Relaxed) {
                        break;
                    }
                    // 双时钟取小者：快速检查时钟唤醒后判定"水位到线 or 大周期到点"
                    let sleep_for = check_interval.min(interval);
                    thread::sleep(sleep_for);
                    if gc_shutdown_for_thread.load(Ordering::Relaxed) {
                        break;
                    }
                    let Some(storage_arc) = weak.upgrade() else {
                        tracing::debug!("AuditLogManager 已释放，retention GC 线程退出");
                        return;
                    };
                    // 判定是否该 purge：大周期到点，或水位达到提前触发线
                    let due_by_time = last_purge.elapsed() >= interval;
                    let due_by_watermark = trigger_line != u64::MAX
                        && storage_arc.scan(SYS_AUDIT_LOG).map(|r| r.len() as u64).unwrap_or(0)
                            >= trigger_line;
                    if !due_by_time && !due_by_watermark {
                        continue;
                    }
                    match Self::purge_expired(&storage_arc, &cfg_for_thread, &head_hash) {
                        Ok(0) => {}
                        Ok(n) => {
                            tracing::info!(
                                purged = n,
                                trigger = if due_by_watermark { "watermark" } else { "interval" },
                                "审计 retention GC：热表瘦身完成（双时钟触发）"
                            );
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, "审计 retention GC 清除失败（fail-open，下轮重试）")
                        }
                    }
                    last_purge = std::time::Instant::now();
                }
            });
        // SAFETY: thread::spawn 失败意味着系统资源耗尽，此时 panic 是唯一合理选择
        #[allow(clippy::expect_used)]
        let handle = handle.expect("审计 retention GC 线程 spawn 失败");

        // 关闭旧 GC 线程（幂等重入场景）
        self.shutdown_gc();
        self.gc_shutdown = gc_shutdown;
        self.gc_handle = Some(handle);
    }

    /// 立即执行一次 retention 清除（测试用入口；生产走 GC 线程自动触发）。
    ///
    /// 扫描审计表 → 识别超期记录 → 归档到 WORM → 删除热表记录 → 更新 head_hash。
    /// 返回被清除的记录数。
    pub fn purge_expired_now(&self, cfg: &RetentionConfig) -> PksResult<usize> {
        let storage = self
            .storage
            .as_ref()
            .and_then(|w| w.upgrade())
            .ok_or_else(|| crate::error::PksError::Internal("audit storage not attached".into()))?;
        Self::purge_expired(&storage, cfg, &self.head_hash)
    }

    /// 核心清除逻辑（可被 GC 线程和手动入口复用）。
    ///
    /// 两类清除条件（可同时生效，取并集）：
    /// - 按天：timestamp < cutoff（ISO 8601 字典序 = 时间序）
    /// - 按量：热表条数 > max_entries（FIFO——按 key 升序驱逐最老的，
    ///   仅驱到上限为止，不误删后进记录）
    ///
    /// 复杂度来自扫描+排序+过期/驱逐判定的串行清理步骤，语义上是一段流程。
    #[allow(clippy::cognitive_complexity)]
    pub(crate) fn purge_expired(
        storage: &Arc<dyn StorageBackend>,
        cfg: &RetentionConfig,
        head_hash: &Arc<parking_lot::Mutex<[u8; 32]>>,
    ) -> PksResult<usize> {
        // 1. 扫描全表，收集待清除记录（超期 ∪ FIFO 超量）
        let cutoff_ts = make_cutoff_timestamp(cfg.retention_days);
        let rows = storage.scan(SYS_AUDIT_LOG)?;
        let mut sorted = rows;
        sorted.sort_unstable_by_key(|a| a.key);

        // 识别超期记录：timestamp < cutoff_ts（ISO 8601 字典序 = 时间序）
        let expired: Vec<Row> = sorted
            .iter()
            .filter(|r| {
                row_field_str(r, fields::TIMESTAMP)
                    .map(|ts| ts < cutoff_ts.as_str())
                    .unwrap_or(false)
            })
            .cloned()
            .collect();

        // FIFO 驱逐目标（高低水位滞回，2026-09-05 soak v9 优化）：
        // 旧逻辑删到恰好 max_entries，导致"提前触发"在 trigger_line 处白跑
        // （此时表 < max_entries，overflow=0）。改为删到 max_entries ×
        // gc_low_watermark_ratio（默认 0.5），触发线与低水位之间留出接收窗口，
        // 水位不在触发线附近抖动、GC 不空转。低水位 clamp 到 ≤ trigger_ratio
        //（配置反序时取小者，保证删完一定低于触发线）。
        let target_entries: u64 = if cfg.max_entries > 0 {
            let low_ratio = cfg
                .gc_low_watermark_ratio
                .clamp(0.0, cfg.gc_trigger_ratio.clamp(0.0, 1.0));
            (cfg.max_entries as f64 * low_ratio) as u64
        } else {
            0
        };
        let overflow: Vec<Row> = if cfg.max_entries > 0 && sorted.len() as u64 > target_entries
        {
            let overflow_n = (sorted.len() as u64 - target_entries) as usize;
            sorted[..overflow_n.min(sorted.len())].to_vec()
        } else {
            Vec::new()
        };

        // 并集去重（两集合都按 key 升序，线性合并）
        let mut to_purge = Vec::with_capacity(expired.len() + overflow.len());
        let (mut i, mut j) = (0usize, 0usize);
        while i < expired.len() || j < overflow.len() {
            let take_expired = j >= overflow.len()
                || (i < expired.len() && expired[i].key <= overflow[j].key);
            let row = if take_expired {
                let r = expired[i].clone();
                i += 1;
                r
            } else {
                let r = overflow[j].clone();
                j += 1;
                r
            };
            if to_purge.last().map(|l: &Row| l.key != row.key).unwrap_or(true) {
                to_purge.push(row);
            }
        }

        if to_purge.is_empty() {
            return Ok(0);
        }

        // 2. 归档到 WORM 文件（保留原始 prev_hash，完整链副本）
        let archive_path = build_archive_path(&cfg.archive_dir);
        if let Some(parent) = archive_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut worm_data = Vec::new();
        for row in &to_purge {
            if let Some(entry) = row_to_entry(row.clone())
                && let Ok(line) = serde_json::to_string(&entry)
            {
                worm_data.extend_from_slice(line.as_bytes());
                worm_data.push(b'\n');
            }
        }
        crate::storage::io_util::pks_sync_append(&archive_path, &worm_data)
            .map_err(|e| crate::error::PksError::Internal(format!("WORM archive write failed: {e}")))?;
        tracing::info!(
            archive = %archive_path.display(),
            count = to_purge.len(),
            "审计 retention：待清除记录已归档到 WORM（超期 ∪ FIFO 超量）"
        );

        // 3. 计算 new_head_hash（最后一条被删记录的 prev_hash）
        //    删除头部 R1..Rk 后，尾部从 R(k+1) 开始，其 prev_hash 恰好 = Hk。
        //    verify 应从 Hk 开始，故 head_hash 更新为 Hk。
        let new_head = to_purge
            .last()
            .and_then(|row| row_to_entry(row.clone()))
            .and_then(|entry| entry.prev_hash)
            .and_then(|hex| hex_to_bytes32(&hex).ok())
            .unwrap_or([0u8; 32]);

        // 4. 从热表删除（特权路径：storage 层直接 delete_binary）
        for row in &to_purge {
            if let Err(e) = storage.delete_binary(SYS_AUDIT_LOG, row.key) {
                tracing::warn!(
                    key = row.key,
                    error = %e,
                    "审计 retention：删除待清除记录失败（fail-open，跳过）"
                );
            }
        }

        // 5. 持久化 head_hash 到 .chain_head（重启恢复用）+ 更新内存
        persist_head_hash(&cfg.archive_dir, &new_head)?;
        *head_hash.lock() = new_head;

        tracing::info!(
            purged = to_purge.len(),
            "审计 retention：热表清除完成，head_hash 已更新"
        );
        Ok(to_purge.len())
    }

    /// 关闭 retention GC 线程（唤醒 + join）。
    pub(crate) fn shutdown_gc(&mut self) {
        if self.gc_handle.is_none() {
            return;
        }
        self.gc_shutdown.store(true, Ordering::SeqCst);
        if let Some(handle) = self.gc_handle.take() {
            let _ = handle.join();
        }
    }

    /// 关闭后台 writer（唤醒 + join），用于 drop 或重入 attach。
    pub(crate) fn shutdown_writer(&mut self) {
        if self.writer_handle.is_none() {
            return;
        }
        self.shutdown.store(true, Ordering::SeqCst);
        // drop sender 关闭 channel，使 writer_loop 的 recv 返回 Disconnected 后 flush 残余退出
        if let Some(tx) = self.writer_tx.take() {
            drop(tx);
        }
        if let Some(handle) = self.writer_handle.take() {
            let _ = handle.join();
        }
    }

    /// 显式关闭：关闭 writer + retention GC 线程并 join（幂等）。
    ///
    /// 历史修正：原同名 `drop` 普通方法从未被调用，`Arc<AuditLogManager>`
    /// 引用归零时走默认 `Drop` → `JoinHandle` 被 drop = 后台 writer 线程
    /// **detach**，且其持有的 `Arc<dyn StorageBackend>` 强引用把整套存储后端
    /// （2.6MB key_locks / mmap / GC worker）保活到 channel 断开——每个引擎
    /// 实例的**确定性资源泄漏**。单进程并发存活大量实例（如 `cargo test
    /// --lib` 全量）时累积，触发分配器 fail-fast / segfault。现统一由
    /// `impl Drop` 触发，确保实例销毁时线程同步 join、storage 立即释放。
    pub(crate) fn shutdown(&mut self) {
        self.shutdown_writer();
        self.shutdown_gc();
    }
}

impl Drop for AuditLogManager {
    fn drop(&mut self) {
        self.shutdown();
    }
}
