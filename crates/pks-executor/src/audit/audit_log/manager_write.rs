use super::*;
impl AuditLogManager {
    /// 后台 writer 主循环：recv_timeout 攒批 → insert_many_binary 落表（fail-open）。
    pub(crate) fn writer_loop(
        rx: crossbeam_channel::Receiver<AuditEntryWithKey>,
        storage: Arc<dyn StorageBackend>,
        shutdown: Arc<AtomicBool>,
        last_hash: Arc<parking_lot::Mutex<[u8; 32]>>,
    ) {
        let mut batch: Vec<AuditEntryWithKey> = Vec::with_capacity(AUDIT_FLUSH_BATCH);
        loop {
            if shutdown.load(Ordering::Relaxed) {
                break;
            }
            // recv_timeout 攒批：要么超时 flush 当前少量，要么攒满批量 flush
            match rx.recv_timeout(AUDIT_FLUSH_TIMEOUT) {
                Ok(item) => {
                    batch.push(item);
                    if batch.len() >= AUDIT_FLUSH_BATCH {
                        Self::flush_batch(&storage, &mut batch, &last_hash);
                    }
                }
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                    if !batch.is_empty() {
                        Self::flush_batch(&storage, &mut batch, &last_hash);
                    }
                }
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                    // channel 关闭（drop）：flush 残余后退出
                    if !batch.is_empty() {
                        Self::flush_batch(&storage, &mut batch, &last_hash);
                    }
                    break;
                }
            }
        }
        // 收尾 flush（优雅关闭时残余的条目）
        if !batch.is_empty() {
            Self::flush_batch(&storage, &mut batch, &last_hash);
        }
    }

    /// 把一批 AuditEntryWithKey 落入 `__audit_log` 表。fail-open：失败仅 warn。
    ///
    /// **SM3 哈希链**：按 key 升序逐条计算 `SM3(prev || canonical(entry))`，
    /// 写回 entry.prev_hash 并推进 last_hash 游标。保证链式不可篡改。
    pub(crate) fn flush_batch(
        storage: &Arc<dyn StorageBackend>,
        batch: &mut Vec<AuditEntryWithKey>,
        last_hash: &Arc<parking_lot::Mutex<[u8; 32]>>,
    ) {
        if batch.is_empty() {
            return;
        }
        // 按 key 升序，保证哈希链顺序 = 写入时序
        batch.sort_unstable_by_key(|a| a.key);
        // 逐条链式计算 SM3
        {
            let mut prev = last_hash.lock();
            for item in batch.iter_mut() {
                let this_hash = compute_entry_hash(&prev, &item.entry);
                item.entry.prev_hash = Some(bytes32_to_hex(&this_hash));
                *prev = this_hash;
            }
        }
        // 转 (key, Vec<CompactValue>)，字段顺序与 audit_log_entity_def 一致。
        let rows: Vec<(i64, Vec<CompactValue>)> =
            batch.drain(..).map(entry_to_row_values).collect();
        let row_refs: Vec<(i64, &[CompactValue])> =
            rows.iter().map(|(k, v)| (*k, v.as_slice())).collect();
        if let Err(e) = storage.insert_many_binary(SYS_AUDIT_LOG, &row_refs) {
            tracing::warn!(
                error = %e,
                count = row_refs.len(),
                "audit log batch insert failed (fail-open: entries lost)"
            );
        }
    }

    /// 记录审计日志（fail-open）。
    ///
    /// 构造 AuditEntry → 分配 i64 key → channel send（O(1)，满则背压阻塞但极少发生）。
    /// 任何失败（未 attach storage / channel 满 / 关闭）仅 `tracing::warn`，不返回 Err，
    /// 不阻断已提交的业务操作。
    ///
    /// 注意：key 在此分配而非 writer 线程，保证 key 单调且与 timestamp 时序一致，
    /// 查询时按 key 倒序即可拿到最新记录。
    ///
    /// # 记录类型
    ///
    /// 默认 `record_type = "audit"`（数据实际变更时记录）。
    /// 访问记录（认证前所有到达请求）用 `record_access()`。
    pub fn audit(&self, agent_id: &str, input: AuditInput) -> PksResult<()> {
        let entry = AuditEntry {
            timestamp: make_timestamp(),
            agent_id: agent_id.to_string(),
            operation: input.operation.to_string(),
            table: input.table.to_string(),
            filters: serde_json::to_value(input.filters).unwrap_or(Value::Null),
            result: input.result.to_string(),
            rows_affected: input.rows_affected,
            trace_id: input.trace_id.map(|s| s.to_string()),
            ip: input.ip.map(|s| s.to_string()),
            extend: input.extend.cloned(),
            record_type: "audit".into(),
            old_value: input.old_value.cloned(),
            new_value: input.new_value.cloned(),
            prev_hash: None, // 由 flush_batch 链式计算后填充
        };

        match &self.writer_tx {
            Some(tx) => {
                // 分配单调 key（与 timestamp 时序一致），随 entry 一起入队
                let key = self.next_key.fetch_add(1, Ordering::SeqCst);
                if tx.send(AuditEntryWithKey { key, entry }).is_err() {
                    tracing::warn!("audit channel closed, audit entry dropped (fail-open)");
                }
            }
            None => {
                // 降级模式：无 storage，仅打 debug 日志（测试 shim 场景）
                tracing::debug!(
                    agent = %entry.agent_id,
                    op = %entry.operation,
                    table = %entry.table,
                    "audit manager storage not attached, audit entry logged only (degraded mode)"
                );
            }
        }
        Ok(())
    }

    /// 记录访问日志（fail-open）。
    ///
    /// 在认证**之前**调用，记录所有到达的请求（含认证失败、权限拒绝）。
    /// 等保要求：所有访问尝试必须可追溯。
    ///
    /// 与 `audit()` 的区别：
    /// - `audit()` 记"数据变更"（写操作后置，有 Old/New Value）
    /// - `record_access()` 记"访问尝试"（认证前，只有请求元数据）
    ///
    /// # 参数
    ///
    /// - `method/http_method`: 请求方法（GET/POST 等）
    /// - `path`: 请求路径（/dsqp / /sql / /mcp 等）
    /// - `agent_id`: 尝试访问的主体 ID（匿名/API Key 标识/SM9 identity）
    /// - `result`: "attempt"（尝试）/ "success"（成功）/ "auth_failed"（认证失败）/ "denied"（权限拒绝）
    pub fn record_access(
        &self,
        method: &str,
        path: &str,
        agent_id: &str,
        result: &str,
        trace_id: Option<&str>,
        ip: Option<&str>,
    ) -> PksResult<()> {
        let entry = AuditEntry {
            timestamp: make_timestamp(),
            agent_id: agent_id.to_string(),
            // 访问记录用 "access" 作为伪操作类型，实际方法/路径记在 filters
            operation: "access".into(),
            table: path.to_string(),
            filters: serde_json::json!({
                "method": method,
                "path": path,
            }),
            result: result.into(),
            rows_affected: 0,
            trace_id: trace_id.map(|s| s.to_string()),
            ip: ip.map(|s| s.to_string()),
            extend: None,
            record_type: "access".into(),
            old_value: None,
            new_value: None,
            prev_hash: None, // 由 flush_batch 链式计算后填充
        };

        match &self.writer_tx {
            Some(tx) => {
                let key = self.next_key.fetch_add(1, Ordering::SeqCst);
                if tx.send(AuditEntryWithKey { key, entry }).is_err() {
                    tracing::warn!("audit channel closed, access log dropped (fail-open)");
                }
            }
            None => {
                tracing::debug!(
                    agent = %entry.agent_id,
                    path = %entry.table,
                    "audit manager storage not attached, access log logged only (degraded mode)"
                );
            }
        }
        Ok(())
    }

    /// 记录配置变更（fail-open，plan26 1.3）。
    ///
    /// 消费方：admin API `PUT /api/config` / `POST /api/config/reload`（handler 层
    /// 记录——admin 路径不在 PksHook 挂载点覆盖范围，与 F3 访问记录补齐同一
    /// 归属逻辑）。`changes` 为字段级变更数组 `[{field, old_value, new_value}]`，
    /// 由 engine 层 diff 生成后序列化传入；整批一条入表而非逐字段一条。
    /// 协议层只认 JSON，不依赖 engine 配置类型（避免 protocol → engine 反向依赖）。
    pub fn record_config_change(
        &self,
        agent_id: &str,
        changes: serde_json::Value,
        result: &str,
        ip: Option<&str>,
    ) -> PksResult<()> {
        let rows = changes.as_array().map(|a| a.len()).unwrap_or(0);
        let entry = AuditEntry {
            timestamp: make_timestamp(),
            agent_id: agent_id.to_string(),
            operation: "config_update".into(),
            table: "pks_config".into(),
            filters: serde_json::json!({ "changes": changes }),
            result: result.into(),
            rows_affected: rows as u64,
            trace_id: None,
            ip: ip.map(|s| s.to_string()),
            extend: None,
            record_type: "config_change".into(),
            old_value: None,
            new_value: None,
            prev_hash: None, // 由 flush_batch 链式计算后填充
        };
        match &self.writer_tx {
            Some(tx) => {
                let key = self.next_key.fetch_add(1, Ordering::SeqCst);
                if tx.send(AuditEntryWithKey { key, entry }).is_err() {
                    tracing::warn!("audit channel closed, config change record dropped (fail-open)");
                }
            }
            None => {
                tracing::debug!(
                    agent = %entry.agent_id,
                    "audit manager storage not attached, config change logged only (degraded mode)"
                );
            }
        }
        Ok(())
    }
}
