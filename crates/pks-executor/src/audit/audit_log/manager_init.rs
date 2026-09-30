use super::*;
impl Default for AuditLogManager {
    fn default() -> Self {
        Self::new()
    }
}

impl AuditLogManager {
    /// 创建降级模式的管理器（无 storage，audit 仅打日志）。
    ///
    /// 仅供测试 shim 或 attach_storage 尚未调用时使用。生产路径会随后调
    /// [`attach_storage`](Self::attach_storage) 绑定真实 storage。
    pub fn new() -> Self {
        Self {
            storage: None,
            next_key: AtomicI64::new(1),
            writer_tx: None,
            writer_handle: None,
            shutdown: Arc::new(AtomicBool::new(false)),
            last_hash: Arc::new(parking_lot::Mutex::new([0u8; 32])),
            head_hash: Arc::new(parking_lot::Mutex::new([0u8; 32])),
            gc_handle: None,
            gc_shutdown: Arc::new(AtomicBool::new(false)),
        }
    }

    /// 兼容旧 API：从 AuditConfig 创建。
    ///
    /// v2 起 audit 表持久化由 storage 层统一负责，不再使用独立 JSONL 文件，
    /// 故 `dir` / `fsync_interval_secs` 已废弃（保留字段做配置向后兼容，不再生效）。
    /// `enabled` 语义仍保留：仅当为 true 且后续 `attach_storage` 成功时才真正落表。
    ///
    /// 返回的 manager 处于降级模式，需在 PksDb 构造时调 `attach_storage` 绑定 storage。
    pub fn from_config(_config: &crate::config::AuditConfig) -> PksResult<Self> {
        Ok(Self::new())
    }

    /// 从 AuditConfig 提取 retention 配置（retention_days > 0 时返回 Some）。
    pub fn retention_from_config(config: &crate::config::AuditConfig) -> Option<RetentionConfig> {
        // 两阈值全 0 = 不启用 GC（历史行为）。任一 >0 即启用线程——
        // max_entries 单独 >0 也生效（嵌入式条数上限场景，见
        // docs/reports/soak-dual-baseline-20260901.md §五 P0-③）。
        if config.retention_days == 0 && config.max_entries == 0 {
            // plan45 S1：双 0 = 审计热表无限累积（v6 soak 死因的默认面；访问
            // 记录与审计同池同界，量级更大——每请求一条含读/失败）。保留
            // "全量保留"合规语义不打断行为，但显式 WARN——夜巡 transcript
            // 是事实源，长驻场景缺 GC 必在死前被看见。
            tracing::warn!(
                retention_days = 0,
                max_entries = 0,
                "audit GC not configured: audit hot table (including access log, \
                 same pool) grows unbounded. ~0.11MB per entry (~1.1GB per 10000). \
                 Set either threshold >0 in pks.toml for long-running deployments; \
                 ignore this warning if full retention is required"
            );
            return None;
        }
        Some(RetentionConfig {
            retention_days: config.retention_days,
            max_entries: config.max_entries,
            archive_dir: config.archive_dir.clone(),
            gc_interval_secs: config.gc_interval_secs,
            gc_check_interval_secs: config.gc_check_interval_secs,
            gc_trigger_ratio: config.gc_trigger_ratio,
            gc_low_watermark_ratio: config.gc_low_watermark_ratio,
            channel_capacity: config.channel_capacity,
        })
    }

    /// 绑定 storage 并启动后台 writer：建表 + 启线程。
    ///
    /// 传入 `entity_graph` / `relation_graph` 以注册审计表 schema（使 DSQP Select /
    /// DataFusion 能发现该表）。由 PksDb 在 executor 构造后调用一次。
    ///
    /// 幂等：重复调用会先关闭旧 writer 再重建（仅测试场景会命中）。
    /// fail-open：建表失败仅返回 Err，调用方降级为纯日志模式。
    pub fn attach_storage(
        &mut self,
        storage: Arc<dyn StorageBackend>,
        entity_graph: &dashmap::DashMap<String, crate::entity::EntityDef>,
        relation_graph: &Arc<crate::entity::RelationGraph>,
    ) -> PksResult<()> {
        self.attach_storage_with_retention(storage, entity_graph, relation_graph, None)
    }

    /// 仅建表绑定 storage，**不启动 writer/GC**（audit.enabled=false 档）。
    ///
    /// P0-②（soak 双基线报告 §五）：表仍建（schema 对 DSQP/DataFusion 可见，
    /// 查询不报"表不存在"），但 writer_tx=None——record_* 走既有纯日志降级
    /// 路径，审计条目不进内存表。storage 弱引用仍绑定（purge 等管理面可用）。
    pub fn attach_storage_schema_only(
        &mut self,
        storage: Arc<dyn StorageBackend>,
        entity_graph: &dashmap::DashMap<String, crate::entity::EntityDef>,
        relation_graph: &Arc<crate::entity::RelationGraph>,
    ) -> PksResult<()> {
        audit_table::ensure_audit_log_table(&storage, entity_graph, relation_graph)?;
        // 关闭可能存在的旧 writer（幂等重入场景——schema_only 语义是关闭写入）
        self.shutdown_writer();
        self.storage = Some(Arc::downgrade(&storage));
        Ok(())
    }

    /// 绑定 storage + 可选 retention GC 线程。
    ///
    /// `retention` 为 Some 时：恢复 head_hash + 启动 retention GC 后台线程。
    pub fn attach_storage_with_retention(
        &mut self,
        storage: Arc<dyn StorageBackend>,
        entity_graph: &dashmap::DashMap<String, crate::entity::EntityDef>,
        relation_graph: &Arc<crate::entity::RelationGraph>,
        retention: Option<RetentionConfig>,
    ) -> PksResult<()> {        // 1. 建表（幂等）——绕开 PksDb::create_table 避免审计循环
        audit_table::ensure_audit_log_table(&storage, entity_graph, relation_graph)?;

        // 2. 恢复自增 key + SM3 链 last_hash：扫描表内已有记录
        // 🔴-4 修复（batch 12 审计）：全表 scan 改为 range scan(start=0, end=i64::MAX)。
        // 原 scan() 返回全量行到内存，仅为了取 max_key + 最后一条的 prev_hash，
        // 审计表增长时内存/CPU 开销无界。range scan 让后端只扫描 key 维度，
        // 不携带 values，显著降低恢复阶段开销。
        let max_key = match storage.scan_range(SYS_AUDIT_LOG, 0, i64::MAX) {
            Ok(rows) => rows.iter().map(|r| r.key).max().unwrap_or(0),
            Err(e) => {
                tracing::warn!(error = %e, "audit table range scan failed, next_key restarting from zero");
                0
            }
        };
        self.next_key
            .store(max_key.saturating_add(1), Ordering::SeqCst);
        // 恢复 last_hash：取 key 最大那条的 prev_hash（若存在）。
        // 仅需最后一条，不再排序全量行。
        if max_key > 0
            && let Ok(Some(last)) = storage.get(SYS_AUDIT_LOG, max_key)
        {
            // storage.get 返回 Arc<Row>，row_to_entry 消费 Row，需解引用克隆。
            if let Some(h) = row_to_entry((*last).clone())
                && let Some(hex) = &h.prev_hash
                && let Ok(bytes) = hex_to_bytes32(hex)
            {
                *self.last_hash.lock() = bytes;
            }
        }

        // 2b. 恢复 head_hash（retention GC 的链首锚点）
        if let Some(ref rcfg) = retention {
            *self.head_hash.lock() = load_head_hash(&rcfg.archive_dir);
        }

        // 3. 启动后台 writer 线程（channel 容量可由 retention 配置携带，
        //    0 = 内置默认；新旧调用方（attach_storage 无 retention）不受影响）
        let capacity = retention
            .as_ref()
            .map(|r| r.channel_capacity as usize)
            .filter(|c| *c > 0)
            .unwrap_or(AUDIT_CHANNEL_CAPACITY);
        let (tx, rx) = crossbeam_channel::bounded::<AuditEntryWithKey>(capacity);
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_for_thread = Arc::clone(&shutdown);
        let storage_for_thread: Arc<dyn StorageBackend> = Arc::clone(&storage);
        let last_hash_for_thread = Arc::clone(&self.last_hash);
        let handle = thread::Builder::new()
            .name("pks-audit-writer".to_string())
            .spawn(move || {
                Self::writer_loop(
                    rx,
                    storage_for_thread,
                    shutdown_for_thread,
                    last_hash_for_thread,
                );
            })
            .map_err(|e| {
                crate::error::PksError::Internal(format!("failed to start audit writer thread: {e}"))
            })?;

        // 关闭旧 writer（幂等重入场景）
        self.shutdown_writer();

        self.storage = Some(Arc::downgrade(&storage));
        self.writer_tx = Some(tx);
        self.writer_handle = Some(handle);
        self.shutdown = shutdown;

        // 4. 启动 retention GC 线程（如配置了 retention_days > 0）
        if let Some(rcfg) = retention {
            self.start_retention_gc(rcfg, storage);
        }
        Ok(())
    }
}
