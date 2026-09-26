use super::*;
impl DsqpExecutor {
    pub(crate) fn empty_select_resp(req: &DsqpRequest) -> DsqpResponse {
        DsqpResponse {
            status: "success".into(),
            data: vec![],
            total: Some(0),
            operation: "select".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        }
    }

    pub(crate) fn row_to_resp(&self, _table: &str, rows: Vec<Row>, req: &DsqpRequest) -> DsqpResponse {
        let security = FieldSecurity::from_table(&req.table, &req.sensitive, &self.entity_graph);
        let data: Vec<HashMap<String, Value>> = rows
            .into_iter()
            .map(|r| self.row_to_json(&r, req, &security))
            .collect();
        let total = data.len() as u64;
        DsqpResponse {
            status: "success".into(),
            data,
            total: Some(total),
            operation: "select".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        }
    }

    /// 执行过滤扫描，返回匹配的行列表
    ///
    /// # 架构说明：块级过滤在哪里生效
    ///
    /// 块级过滤（三级瀑布：Aeris → ZoneMap → Bloom）由存储后端在 `scan_filtered` 内部完成，
    /// 不在 executor 层面调度。各后端实现如下：
    ///
    /// - **BitcaskBackend** (`bitcask_backend::scan::filtered_scan`)：
    ///   - L1: FieldIndex 倒排索引（B68）→ 直接定位候选 key
    ///   - L2: ZoneMap 块裁剪（A65）→ 跳过 min/max 不匹配的块
    ///   - L3: 学习索引范围查找 → 按排序索引定位候选指针
    ///   - L4: 逐行二进制字段匹配（行级过滤）
    ///
    /// - **PaxBackend** (`pax_backend::pax_table_scan::scan_filtered`)：
    ///   - L1: Aeris 候选块筛选 → 范围条件裁剪块
    ///   - L2: Bloom 块排除 → 等值条件裁剪块
    ///   - L3: SIMD/标量行级过滤
    ///   - L4: 缓冲区扫描
    ///
    /// # 历史：FilterOptimizer 为何被移除
    ///
    /// FilterOptimizer (`filter_optimizer::optimizer`) 设计为 executor 层的统一过滤调度器，
    /// 通过 `TableFilterContext` 接收块级元数据（ZoneMap/Bloom/Aeris）后执行四级瀑布过滤。
    /// 但 executor 层从未接入存储后端的真实元数据——`TableFilterContext::new(1)` 创建的是
    /// 空上下文（1 个块、无元数据），导致 `select_strategy()` 恒返回 `FullScan`，
    /// L1/L2/L3 三级全部跳过，候选列表恒为 `[0]`，"零候选提前终止"永远不可能触发。
    ///
    /// 因此移除了 executor 层的无效 FilterOptimizer 调用，块级过滤完全由存储后端内部负责。
    pub(crate) fn execute_filtered_scan(&self, req: &DsqpRequest) -> PksResult<Vec<Row>> {
        let filters = self.extract_table_filters(&req.filters, &req.table)?;
        let rows = self.storage.scan_filtered(&req.table, &filters)?;
        tracing::debug!(
            table = %req.table,
            scanned = rows.len(),
            "H6: scan_filtered single-pass filtering (block-level + row-level both done inside the storage layer)"
        );
        Ok(rows)
    }

    /// 🟠-23：使用 filter_optimizer 做区域级裁剪的过滤扫描。
    ///
    /// 流程:
    /// 1. 从存储后端获取已封印 Region 元数据 (`sealed_region_metas`)
    /// 2. 转换为 filter_optimizer 的 `TableFilterContext`
    /// 3. 将 DSQP 过滤条件转为 `FilterCondition`，执行 `FilterOptimizer::filter`
    /// 4. 得到候选 Region ID，调用 `scan_filtered_in_regions` 只扫描候选 Region
    ///
    /// 降级条件（自动回退到全表 scan_filtered）:
    /// - 无已封印 Region（数据全在 Active region）
    /// - 过滤条件无法转为 FilterCondition（非数值/非等值）
    /// - 候选 Region 数 = 总 Region 数（裁剪无收益）
    /// - FilterOptimizer 返回空候选集（提前终止，返回空结果）
    pub(crate) fn scan_filtered_optimized(
        &self,
        req: &DsqpRequest,
        filters: &HashMap<String, Value>,
    ) -> PksResult<Vec<Row>> {
        // 1. 获取已封印 Region 元数据
        let sealed = self.storage.sealed_region_metas(&req.table)?;
        if sealed.is_empty() {
            tracing::debug!(table = %req.table, "🟠-23: no sealed regions, degrading to full-table scan");
            return self.storage.scan_filtered(&req.table, filters);
        }

        // 2. 转换为 TableFilterContext（复用 region_bridge 的转换逻辑）
        let ctx = build_region_filter_context(&sealed);

        // 3. 将 DSQP filters 转为 FilterCondition
        let group = match dsqp_filters_to_filter_group(filters) {
            Some(g) if !g.conditions.is_empty() => g,
            _ => {
                tracing::debug!(
                    table = %req.table,
                    "🟠-23: filter conditions not prunable, degrading to full-table scan"
                );
                return self.storage.scan_filtered(&req.table, filters);
            }
        };

        // 4. 执行 FilterOptimizer 裁剪
        let mut optimizer = crate::storage::filter_optimizer::FilterOptimizer::new();
        let (candidates, stats) = optimizer.filter(&group, &ctx);

        tracing::debug!(
            table = %req.table,
            total_regions = stats.total_blocks,
            after_prune = stats.final_candidates,
            after_zone_map = stats.after_zone_map,
            "🟠-23: filter_optimizer region pruning complete"
        );

        // 空候选 → 提前终止，无需扫描
        if candidates.is_empty() {
            tracing::debug!(table = %req.table, "🟠-23: candidate regions empty, early termination");
            return Ok(Vec::new());
        }

        // 裁剪无收益（候选 = 全部）→ 退化为全表扫描避免额外开销
        if candidates.len() == sealed.len() {
            tracing::debug!(table = %req.table, "🟠-23: pruning has no benefit, degrading to full-table scan");
            return self.storage.scan_filtered(&req.table, filters);
        }

        // 5. 映射候选 block 索引 → Region ID
        let candidate_ids: Vec<u32> = candidates
            .iter()
            .map(|&idx| sealed.get(idx).map(|m| m.region_id).unwrap_or(0))
            .collect();

        // 6. 只扫描候选 Region
        self.storage
            .scan_filtered_in_regions(&req.table, filters, &candidate_ids)
    }
}
