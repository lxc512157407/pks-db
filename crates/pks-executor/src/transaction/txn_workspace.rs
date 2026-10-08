use super::*;
impl DsqpExecutor {
    /// OCC 工作集刷盘：逐表逐条将 pending 写入存储 + 更新索引。
    ///
    /// 顺序：先处理 Delete（清旧值索引），再 Insert/Update（写新值 + 建索引）。
    /// 索引更新统一在写存储后执行（此时行已落盘，索引指向一致）。
    ///
    /// 断电安全：所有写操作走 `_with_txn(..., Some(txn_id))`，
    /// COMMIT 前对 workspace 全部 pending 写入整批重过闸门（扫描 #3 TOCTOU 修复）。
    ///
    /// 按 (table, op) 分组调 `gate_batch_writes`（每表每操作类型一次 hook 调用，
    /// O(批)），用**真实行主键**（pending 里的 key）过门。拒绝即整个 COMMIT 失败
    /// （事务原子性），workspace 由调用方保证未取走。
    pub(crate) fn gate_workspace_writes(&self, workspace: &crate::write_buffer::TxnWorkspace) -> PksResult<()> {
        use crate::storage::wal::WalOpType;
        use crate::write_buffer::PendingWrite;

        for (table, tw) in &workspace.tables {
            if tw.pending.is_empty() {
                continue;
            }
            // 按操作类型分组（Insert/Update/Delete 各一批），保持与单条 DML 的
            // op 粒度一致——同表混合操作分 3 次过门，仍远小于逐条 N 次。
            let mut insert_keys = Vec::new();
            let mut update_keys = Vec::new();
            let mut delete_keys = Vec::new();
            for (key, pw) in &tw.pending {
                match pw {
                    PendingWrite::Insert { .. } => insert_keys.push(*key),
                    PendingWrite::Update { .. } => update_keys.push(*key),
                    PendingWrite::Delete { .. } => delete_keys.push(*key),
                }
            }
            if !insert_keys.is_empty() {
                self.gate_batch_writes(WalOpType::Insert, table, &insert_keys)?;
            }
            if !update_keys.is_empty() {
                self.gate_batch_writes(WalOpType::Update, table, &update_keys)?;
            }
            if !delete_keys.is_empty() {
                self.gate_batch_writes(WalOpType::Delete, table, &delete_keys)?;
            }
        }
        Ok(())
    }

    /// OCC 读集校验（first-committer-wins）：
    /// 读集∩写集 的 key 若在"读快照之后、本 COMMIT 之前"被并发事务修改
    /// （存储当前值 ≠ 快照值），本事务基于过期快照计算的写值会覆盖对方成果
    /// （丢失更新）。检测到即拒绝提交（客户端可重读重算重试）。
    /// 只校验本事务**要写的表**——纯读表不参与写覆盖，无需校验。
    ///
    /// plan53 §2.1 乐观验证快路径（2026-10-08）：表的读访问 generation
    /// （`note_table_read` 于存储读前采样）与当前值相等 ⇒ 读窗口内零提交
    /// ⇒ 快照值必仍为存储现值，整表逐键点查跳过（无冲突时零校验成本）。
    /// generation 推进（任意并发写——含快车道不同 key 并行提交）⇒ 回落
    /// 既有逐键点查，**key 级仲裁粒度不变**（纯 generation 判冲突会把
    /// 快车道并行写误杀，故 generation 只作快路径免检凭据、不作冲突判据）。
    /// 快路径成立前提 = 一切存储变更必 bump generation（缓存 fencing 同款
    /// 不变量；GC/特权直写路径均须 bump，见 bump_generation 文档）。
    pub(crate) fn validate_occ_read_set(
        &self,
        txn_id: &str,
        workspace: &crate::write_buffer::TxnWorkspace,
    ) -> PksResult<()> {
        for (table, tw) in &workspace.tables {
            // 只校验有 pending 写入的表（写写冲突面）
            if tw.pending.is_empty() {
                continue;
            }
            // 快路径：generation 未推进 ⇒ 零提交 ⇒ 无需逐键校验
            if let Some(read_gen) = tw.read_generation
                && self.read_generation(table) == read_gen
            {
                continue;
            }
            for (key, snap_row) in &tw.snapshot {
                let current = self.storage.get(table, *key)?;
                // 快照 None=读时不存在；现存在=被并发插入 → 冲突
                // 快照 Some=读时存在；现不存在/内容不同=被并发修改/删除 → 冲突
                let conflicting = match (snap_row, current) {
                    (None, None) => false,
                    (None, Some(_)) => true,
                    (Some(_), None) => true,
                    (Some(snap), Some(cur)) => snap.values != cur.values,
                };
                if conflicting {
                    return Err(PksError::TransactionError(format!(
                        "OCC write conflict on table '{table}' key {key}: row changed by a concurrent transaction since read (lost-update prevention, first-committer-wins); txn {txn_id} aborted",
                    )));
                }
            }
        }
        Ok(())
    }

    /// 存储后端（BitcaskBackend）在写时同步记 txn_journal undo 快照。
    /// 若刷盘中途崩溃，recover_pending_txns 会回滚已写入的部分。
    ///
    /// plan41.1 批次D：F4 批量事务 COMMIT 前同样需要刷工作集（写路径对
    /// 显式事务一律工作集缓冲），pub(crate) 供 state.rs 复用同一管线。
    pub(crate) fn flush_workspace_to_storage(
        &self,
        txn_id: &str,
        workspace: crate::write_buffer::TxnWorkspace,
    ) -> PksResult<()> {
        let pending = workspace.into_pending();

        for (table, writes) in &pending {
            // 检测表是否有辅助索引、或本批 pending 携带索引字段（$vector/$text）。
            // 后者是 H1 修复：table_needs_aux_index 只查运行时注册表 + embed 字段，
            // 与自动提交路径的 G6 同一鸡生蛋——vector store 只能由 rebuild 内的
            // index_vector_if_present 创建，冷表显式事务 insert 带 $vector 时
            // 注册表必空 → 索引收尾被跳过 → 向量静默丢（VectorSearch 永远空）。
            let batch_has_index_fields = writes.iter().any(|(_, pw)| match pw {
                crate::write_buffer::PendingWrite::Insert { values, .. }
                | crate::write_buffer::PendingWrite::Update { values, .. } => {
                    values
                        .keys()
                        .any(|k| k.starts_with("$vector") || k == "$text")
                }
                crate::write_buffer::PendingWrite::Delete { .. } => false,
            });
            let needs_index = self.table_needs_aux_index(table) || batch_has_index_fields;

            // 阶段1：写存储（逐条带 txn_id，走 txn_journal）
            self.persist_writes(table, writes, txn_id)?;

            // H5 修复：显式事务 insert 的 ttl 随 pending 携带，落盘后补注册
            // （TTL 计时从 COMMIT 开始——行对外可见的时刻，而非语句缓冲时刻）。
            for (_, pw) in writes.iter() {
                if let crate::write_buffer::PendingWrite::Insert {
                    key, ttl_secs: Some(t), ..
                } = pw
                {
                    self.ttl_manager.register(table, *key, *t);
                }
            }

            // 阶段2：更新索引（行已落盘，索引指向一致）
            if needs_index {
                self.rebuild_table_indexes(table, writes)?;
            }

            // 推进表版本号（缓存 fencing）+ 清除该表的 SELECT 结果缓存。
            // 关键：OCC 显式事务的 INSERT 在缓冲期（COMMIT 前）不会触发
            // handle_write_side_effects 的 invalidate_table（数据还在内存工作集），
            // 此时并发 SELECT 会读到存储空结果并缓存 `[]`。若 COMMIT 仅
            // bump_generation 而不清缓存，后续 SELECT 仍会命中这条过期 `[]`。
            // 因此 COMMIT 刷盘后必须同时 invalidate_table 清掉这条过期缓存，
            // 让后续 SELECT 回源读到刚提交的行。
            self.cache_manager
                .invalidate_table(&self.cache_table_key(table));
            self.bump_generation(table);
        }

        Ok(())
    }

    /// 检测表是否有辅助索引（向量/全文/嵌入），决定是否需要 index_rebuild_lock。
    /// CR-2026-09-06-A4：RwLock 中毒 unwrap 改恢复（与 insert.rs 同修复）。
    pub(crate) fn table_needs_aux_index(&self, table: &str) -> bool {
        #[cfg(feature = "vector-search")]
        let has_vec = self
            .vector_stores()
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(table);
        #[cfg(not(feature = "vector-search"))]
        let has_vec = false;
        #[cfg(feature = "fulltext")]
        let has_text = self
            .text_indexes()
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(table);
        #[cfg(not(feature = "fulltext"))]
        let has_text = false;
        let has_embed = self
            .get_entity(table)
            .map(|e| !e.embed_fields().is_empty())
            .unwrap_or(false);
        has_vec || has_text || has_embed
    }
}
