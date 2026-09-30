use super::*;
impl AuditLogManager {
    /// 启动 retention GC 后台线程（仿 cold GC sleeper 模式）。
    ///
    /// 双时钟触发（2026-09-05 soak v9 优化）：快速检查时钟
    /// （`gc_check_interval_secs`，默认 60s）监视热表水位，达到提前触发线
    /// （`max_entries × gc_trigger_ratio`，默认 0.8）立即 purge，不等大周期
    /// （`gc_interval_secs`）到点——高写入速率下把热表峰值从 max_entries
    /// 压到 max_entries × ratio，削掉 (1-ratio) 的峰值内存。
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
                        tracing::debug!("AuditLogManager dropped, retention GC thread exiting");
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
                                "audit retention GC: hot table purge complete"
                            );
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, "audit retention GC purge failed, fail-open, will retry")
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
        // 1. 扫描全表，按 key 序识别 purge 集合。
        //
        // P1 修复（codeview 2026-09-29）：purge 集合必须是**链首连续前缀**。
        // 链上每行的 prev_hash 引用前一行（SM3 链），删除中段行会让其后所有行
        // 从 head_hash 起校验断裂——verify_audit_chain 恒 Err = 真篡改被噪声
        // 淹没（告警疲劳即掩盖攻击）。时钟回拨/异常时间戳可让中段行"超期"，
        // 此类行只能等链首推进到它时再删。FIFO 超量驱逐同理：驱逐目标数按
        // 前缀位置判定（原实现 sorted[..n] 本就是前缀，与超期并集后才可能
        // 出现中段洞——现统一按前缀裁定，两类条件一次遍历取交集边界）。
        let cutoff_ts = make_cutoff_timestamp(cfg.retention_days);
        let rows = storage.scan(SYS_AUDIT_LOG)?;
        let mut sorted = rows;
        sorted.sort_unstable_by_key(|a| a.key);

        // FIFO 驱逐目标数（高低水位滞回，2026-09-05 soak v9 优化）：删到
        // max_entries × low_ratio，触发线与低水位之间留出接收窗口。
        let overflow_n: usize = if cfg.max_entries > 0 {
            let low_ratio = cfg
                .gc_low_watermark_ratio
                .clamp(0.0, cfg.gc_trigger_ratio.clamp(0.0, 1.0));
            let target_entries = (cfg.max_entries as f64 * low_ratio) as u64;
            sorted.len().saturating_sub(target_entries as usize)
        } else {
            0
        };

        // 链首连续前缀：从表头逐行判定（超期 ∪ FIFO 超量），遇到第一条
        // 不 eligible 的行即停。
        let mut to_purge: Vec<Row> = Vec::with_capacity(overflow_n.min(sorted.len()));
        for (idx, r) in sorted.iter().enumerate() {
            let is_expired = row_field_str(r, fields::TIMESTAMP)
                .map(|ts| ts < cutoff_ts.as_str())
                .unwrap_or(false);
            if !(is_expired || idx < overflow_n) {
                break;
            }
            to_purge.push(r.clone());
        }

        if to_purge.is_empty() {
            return Ok(0);
        }

        // 2. 归档到 WORM 文件（保留原始 prev_hash，完整链副本）。
        //    P1 修复（归档完整率 100%）：任何一行转换/序列化失败 → **整轮中止**
        //    （原实现静默跳过该行但仍删除 = 该行合规证据永久丢失，仅剩一条
        //    tracing 留痕）。
        let archive_path = build_archive_path(&cfg.archive_dir);
        if let Some(parent) = archive_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut worm_data = Vec::new();
        for row in &to_purge {
            let entry = row_to_entry(row.clone()).ok_or_else(|| {
                crate::error::PksError::Internal(pks_common::i18n::msg(
                    "audit retention: row_to_entry failed (key={0}); purge aborted this round (fail-closed, no data deleted)",
                    &[&row.key.to_string()],
                ))
            })?;
            let line = serde_json::to_string(&entry).map_err(|e| {
                crate::error::PksError::Internal(pks_common::i18n::msg(
                    "audit retention: WORM serialize failed (key={0}); purge aborted this round (fail-closed, no data deleted): {1}",
                    &[&row.key.to_string(), &e.to_string()],
                ))
            })?;
            worm_data.extend_from_slice(line.as_bytes());
            worm_data.push(b'\n');
        }
        crate::storage::io_util::pks_sync_append(&archive_path, &worm_data)
            .map_err(|e| crate::error::PksError::Internal(format!("WORM archive write failed: {e}")))?;
        tracing::info!(
            archive = %archive_path.display(),
            count = to_purge.len(),
            "audit retention: purged records archived to WORM"
        );

        // 3+4. 从热表删除（特权路径：storage 层直接 delete_binary），随后把
        //      head_hash 推进到**实际删除**的最后一行。
        //
        //      P1 修复（fail-closed 对齐实际删除位）：原实现删除失败仅 warn
        //      跳过但 head_hash 照推到预定末行 → 校验从新锚点起永久断裂。
        //      正确不变量：head_hash == 最后一行已删行的链哈希 ⇔ 热表恰为
        //      该位置之后的连续后缀。故删除必须按序、失败即停（后续行删除
        //      会制造空洞），head 只推进到实际删除位置——部分失败时热表仍是
        //      连续后缀，verify 从对齐后的锚点起校验恒绿。
        let mut deleted = 0usize;
        let mut new_head = *head_hash.lock();
        for row in &to_purge {
            match storage.delete_binary(SYS_AUDIT_LOG, row.key) {
                Ok(()) => {
                    deleted += 1;
                    // 该行的 prev_hash 字段即校验锚点（含自身链哈希语义，
                    // 见 verify_audit_chain 的 expected/actual 对拍）
                    if let Some(entry) = row_to_entry(row.clone())
                        && let Some(hex) = entry.prev_hash
                        && let Ok(b) = hex_to_bytes32(&hex)
                    {
                        new_head = b;
                    }
                }
                Err(e) => {
                    tracing::warn!(
                        key = row.key,
                        deleted,
                        error = %e,
                        "audit retention: delete failed, aborting this round"
                    );
                    break;
                }
            }
        }

        if deleted == 0 {
            return Err(crate::error::PksError::Internal(
                "audit retention: first-row delete failed; head_hash unchanged, hot table intact".into(),
            ));
        }

        // 5. 持久化 head_hash 到 .chain_head（重启恢复用）+ 更新内存
        persist_head_hash(&cfg.archive_dir, &new_head)?;
        *head_hash.lock() = new_head;

        if deleted < to_purge.len() {
            return Err(crate::error::PksError::Internal(format!(
                "audit retention: partial delete ({deleted}/{}); head_hash aligned to actual deletion point, remainder retried next cycle",
                to_purge.len()
            )));
        }

        tracing::info!(
            purged = deleted,
            "audit retention: hot table purge complete, head_hash updated"
        );
        Ok(deleted)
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
