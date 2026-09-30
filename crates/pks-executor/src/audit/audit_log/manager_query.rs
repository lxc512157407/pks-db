use super::*;
impl AuditLogManager {
    /// 查询审计日志（倒序，最新在前）。
    ///
    /// 从 `__audit_log` 表 scan 全部行，按 key 倒序（key 单调递增 = 写入时序）后
    /// 应用 table_filter 过滤、截断到 limit。
    pub fn query_audit_log(&self, limit: usize, table_filter: Option<&str>) -> Vec<AuditEntry> {
        let storage = match self.storage.as_ref().and_then(|w| w.upgrade()) {
            Some(s) => s,
            None => return vec![],
        };
        let mut rows = match storage.scan(SYS_AUDIT_LOG) {
            Ok(r) => r,
            Err(_) => return vec![],
        };
        // 按 key 倒序（最新在前）
        rows.sort_unstable_by_key(|r| std::cmp::Reverse(r.key));
        rows.into_iter()
            .filter(|r| match table_filter {
                Some(t) => row_field_str(r, fields::TABLE)
                    .map(|v| v == t)
                    .unwrap_or(false),
                None => true,
            })
            .take(limit)
            .filter_map(row_to_entry)
            .collect()
    }

    /// 审计日志总条数（= `__audit_log` 表行数）。
    pub fn audit_log_count(&self) -> usize {
        let storage = match self.storage.as_ref().and_then(|w| w.upgrade()) {
            Some(s) => s,
            None => return 0,
        };
        storage.scan(SYS_AUDIT_LOG).map(|r| r.len()).unwrap_or(0)
    }

    /// 校验 SM3 哈希链完整性：扫表按 key 升序，逐条重算 hash 比对存储的 prev_hash。
    ///
    /// 返回 `Ok(())` 表示链完整无篡改；`Err(String)` 描述第一个断裂点（key + 期望/实际 hash）。
    /// 迁移期旧数据（prev_hash = None）：跳过校验该条，但以其后的数据续链。
    pub fn verify_audit_chain(&self) -> Result<(), String> {
        let storage = match self.storage.as_ref().and_then(|w| w.upgrade()) {
            Some(s) => s,
            None => {
                return Err(pks_common::i18n::msg(
                    "audit storage not attached; chain verification impossible",
                    &[],
                ))
            }
        };
        // 🟡-17.23 修复：原实现 scan() 全表加载到内存后排序，审计表增长时 OOM。
        // 改为按 key 范围分批 scan_range（后端已按 key 有序返回），跨批维持 prev 游标，
        // 内存占用从 O(N) 降为 O(BATCH)。链校验逻辑本身已是流式的（逐行推进 prev）。
        const BATCH: i64 = 10_000;
        // 校验起点：head_hash（retention GC 删除头部记录后的锚点）。
        // 无 retention 时为全零（从表首条记录开始校验）。
        let mut prev: [u8; 32] = *self.head_hash.lock();
        // plan41.1 R16 修复：游标原从 i64::MIN 起步、固定 +BATCH 推进——审计 key
        // 全为正数，负区间 scan_range 永远返回空（实测探针：负区间 0 行/正区间
        // 2 行），整个校验空转恒 Ok（SM3 防篡改链形同虚设）。key 由 next_key
        // 计数器分配（0 起），从 0 起扫即可全覆盖；GC 删除的头部由 head_hash
        // 锚点承担（prev 起点），无需负游标。
        let mut cursor: i64 = 0;
        loop {
            let batch_end = cursor.saturating_add(BATCH);
            let rows = storage
                .scan_range(SYS_AUDIT_LOG, cursor, batch_end)
                .map_err(|e| format!("audit log range scan failed (cursor={}): {e}", cursor))?;
            if rows.is_empty() {
                break;
            }
            let last_key = rows.last().map(|r| r.key).unwrap_or(batch_end);
            for row in &rows {
                let entry = match row_to_entry(row.clone()) {
                    Some(e) => e,
                    None => continue, // 解析失败的行跳过（不阻断校验）
                };
                let expected = compute_entry_hash(&prev, &entry);
                match &entry.prev_hash {
                    None => {
                        // 迁移期旧数据：无 hash，用它之后的链续（prev 推进为期望值）
                        prev = expected;
                    }
                    Some(hex) => {
                        let actual = hex_to_bytes32(hex).map_err(|_| {
                            format!("prev_hash of key={} is not valid hex: {}", row.key, hex)
                        })?;
                        if actual != expected {
                            return Err(pks_common::i18n::msg(
                                "SM3 hash chain broken: key={0} expected={1} actual={2}",
                                &[
                                    &row.key.to_string(),
                                    &bytes32_to_hex(&expected),
                                    &bytes32_to_hex(&actual),
                                ],
                            ));
                        }
                        prev = actual;
                    }
                }
            }
            // 本批不足 BATCH 条 → 已到表尾
            if (rows.len() as i64) < BATCH {
                break;
            }
            cursor = last_key.saturating_add(1);
            if cursor == i64::MAX {
                break;
            }
        }
        Ok(())
    }
}
