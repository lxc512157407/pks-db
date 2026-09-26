use super::*;
impl DsqpExecutor {
    /// 清空查询计划缓存。schema/table 变更后调用，避免复用陈旧计划。
    pub fn clear_plan_cache(&self) {
        // B81: 清理实例级 plan_cache
        self.plan_cache.clear();
    }

    /// 执行查询操作 - 智能路由入口（薄路由由：短路检测 → 解析过滤 → 取行 → 后处理）。
    /// 复杂度来自智能路由的多级分发（短路/过滤/JOIN/后处理），属查询主路径。
    #[allow(clippy::cognitive_complexity)]
    pub fn execute_select(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 脏读修复（Phase 3 表级 2PL）：取表读锁，与写操作的写锁互斥，确保 SELECT
        // 期间该表无未提交写对其可见（消除脏读）。语句级释放。自跳过：若本事务已
        // 持该表写锁则不取读锁（防自死锁，write-through 天然 read-your-writes）。
        //
        // 注：复合查询（$or/$and/$not）与 JOIN 涉及多表，加锁有死锁风险且非脏读
        // 主路径，暂不加锁（多表一致性属 Repeatable Read 范畴，后续项）。
        let _select_read_guard = if self.has_compound_filters(&req.filters)
            || !self.detect_join_tables(req).is_empty()
        {
            None
        } else {
            self.acquire_read_lock(&req.table, req.transaction_id())?
        };
        // plan51 P0 存储列式直通：全表裸 select + arrow 出口的零绕路快路径
        //（ColumnarChunk 直组 Arrow，省行旋转 + HashMap 中间态）。任何非裸
        // select 特性（过滤/排序/去重/分页/事务/投影/TTL）或改写型 on_result
        // 钩子在座时守卫不命中，走下方原路径——语义零变化。
        #[cfg(feature = "payload_formats")]
        if let Some(resp) = self.try_arrow_passthrough(req) {
            return Ok(resp);
        }
        // 1. 复合查询检测（$or/$and/$not）
        if self.has_compound_filters(&req.filters) {
            let mut resp = self.execute_compound_query(req)?;
            // 🟠-17.12 列级安全过滤已迁出为 ColumnSecurityHook（on_result）——
            // plan40 RLS 读侧迁出，语义/顺序不变（下方 run_on_result 即其触发点）。
            // plan40 P0 on_result（出口覆盖补全）：复合查询路径过读路径结果钩子。
            // registry 空时 O(1) 跳过。
            if let Some(registry) = self.hook_registry.as_ref()
                && !registry.is_empty() {
                    let qctx = crate::hooks::QueryCtx {
                        statement: req.table.clone(),
                        tables: vec![req.table.clone()],
                        principal_id: crate::auth::principal_context::current().map(|p| p.id.clone()),
                    };
                    registry.run_on_result(&qctx, &mut resp.data);
                }
            return Ok(resp);
        }
        // 2. JOIN 检测（跨表关联）
        let join_tables = self.detect_join_tables(req);
        if !join_tables.is_empty() {
            // plan40 P0 on_query：JOIN 查询在执行前过读路径钩子（审计/限流/防火墙）。
            // registry 空时 O(1) 放行，零回退。
            if let Some(registry) = self.hook_registry.as_ref() {
                let qctx = crate::hooks::QueryCtx {
                    statement: req.table.clone(),
                    tables: std::iter::once(req.table.clone())
                        .chain(join_tables.iter().cloned())
                        .collect(),
                    principal_id: crate::auth::principal_context::current()
                        .map(|p| p.id.clone()),
                };
                if let Some(Err(e)) = registry.run_on_query(&qctx) {
                    // run_on_query 返回 Some(Err) 时传播错误，不 unwrap_err 触发 panic
                    return Err(e);
                }
            }
            let mut resp = self.execute_select_joined(req, &join_tables)?;
            // 🟠-17.12 列级安全过滤已迁出为 ColumnSecurityHook（on_result）——
            // plan40 RLS 读侧迁出（JOIN 路径过滤表 = ctx.tables.first() = 主表，
            // 与原 resp.table 语义一致）。
            // plan40 P0 on_result（出口覆盖补全）：JOIN 路径过读路径结果钩子。
            if let Some(registry) = self.hook_registry.as_ref()
                && !registry.is_empty() {
                    let qctx = crate::hooks::QueryCtx {
                        statement: req.table.clone(),
                        tables: std::iter::once(req.table.clone())
                            .chain(join_tables.iter().cloned())
                            .collect(),
                        principal_id: crate::auth::principal_context::current().map(|p| p.id.clone()),
                    };
                    registry.run_on_result(&qctx, &mut resp.data);
                }
            return Ok(resp);
        }
        // 3. 主键点查短路（P0 优化）
        if let Some(resp) = self.try_pk_short_circuit(req)? {
            return Ok(resp);
        }
        // 4. A39 查询计划（索引选择 / region 裁剪 / JOIN 路径）
        let plan = self.build_query_plan(req);
        // plan40 P0 on_query + before_scan（单表路径；JOIN 路径已在上方接线）。
        // registry 空时 O(1) 放行；before_scan 在计划确定后触发。
        if let Some(registry) = self.hook_registry.as_ref() {
            let qctx = crate::hooks::QueryCtx {
                statement: req.table.clone(),
                tables: vec![req.table.clone()],
                principal_id: crate::auth::principal_context::current().map(|p| p.id.clone()),
            };
            // run_on_query / run_before_scan 返回 Some(Err) 时提取 PksError 传播，不 unwrap_err 触发 panic
            if let Some(Err(e)) = registry.run_on_query(&qctx) {
                return Err(e);
            }
            if let Some(Err(e)) = registry.run_before_scan(&qctx) {
                return Err(e);
            }
        }
        // 5. 解析过滤条件（OPT-7 预编译缓存）
        let filters = self.resolve_filters(req)?;
        if !filters.is_empty() {
            self.ensure_global_secondary_index(&req.table)?;
        }
        // 6. GSI 点查短路 + 扫描调度
        let gsi_hit = self.probe_gsi(req, &filters);
        let (rows, need_projection) = self.fetch_rows(req, &plan, &filters, gsi_hit)?;

        // OCC 工作集合并：显式事务合并 pending 写入（read-your-writes）。
        // 存储读到的行 + 本事务未提交的 Insert/Update/Delete 合并，
        // 让事务内 SELECT 能看到自己的写。自动提交不走工作集，直接读存储。
        let rows = if let Some(txn_id) = req.transaction_id() {
            self.merge_workspace_rows(txn_id, &req.table, rows, &filters)?
        } else {
            rows
        };

        // §2.1 TTL：过期行对查询不可见（与 update/delete 的 scan 过滤同口径——
        // 此前 select 漏了这层过滤，过期数据永久可读）
        let rows: Vec<_> = rows
            .into_iter()
            .filter(|row| {
                !self.ttl_manager.has_ttl(&req.table, row.key)
                    || !self.ttl_manager.is_expired(&req.table, row.key)
            })
            .collect();

        // 安全防护：扫描行数预算检查。
        // max_limit 只限制最终返回行数（分页后），但聚合查询（count/sum）
        // 只返回 1 行却可能扫描全表。此处检查存储层返回的行数（分页前），
        // 超过 max_scan_rows 则拒绝，防止聚合炸弹 / CPU 耗尽 DoS。
        if rows.len() as u64 > self.max_scan_rows {
            return Err(crate::error::PksError::CapacityExceeded(format!(
                "scan budget exceeded: {} rows scanned (max {}). \
                 Add indexed filters to narrow the scan range.",
                rows.len(),
                self.max_scan_rows
            )));
        }

        // 7. 后处理（排序/投影/distinct/分页）
        Ok(self.post_process_select(rows, req, need_projection))
    }

    /// A39: 构造查询计划器并生成执行计划
    pub(crate) fn build_query_plan(&self, req: &DsqpRequest) -> crate::storage::planner::QueryPlan {
        let planner = QueryPlanner::new(
            std::sync::Arc::clone(&self.plan_cache),
            std::sync::Arc::clone(&self.entity_graph),
            std::sync::Arc::clone(&self.relation_graph),
        );
        let plan = planner.plan(req, None);
        tracing::debug!(
            fast_path = plan.fast_path,
            indexed_fields = ?plan.indexed_filter_fields,
            candidate_regions = ?plan.candidate_regions,
            "query plan generated (A39)"
        );
        plan
    }

    /// OPT-7: 优先从预编译缓存获取过滤条件，命中则跳过解析；否则解析并编译缓存。
    pub(crate) fn resolve_filters(&self, req: &DsqpRequest) -> PksResult<HashMap<String, Value>> {
        if let Some(ref fid) = req.filter_id {
            if let Some(fp) = self.cache_manager.get_filter_plan(fid) {
                tracing::debug!(filter_id = %fid, "OPT-7: filter plan cache hit");
                return Ok(fp.to_filters_map());
            }
            // 缓存未命中，回退到正常解析并编译缓存
            let f = self.extract_table_filters(&req.filters, &req.table)?;
            if !f.is_empty() {
                let new_fid = self.cache_manager.prepare_filter(&f);
                tracing::debug!(filter_id = %new_fid, "OPT-7: cache miss, compiled");
            }
            return Ok(f);
        }
        // 无 filter_id，正常解析并预编译缓存供后续复用
        let f = self.extract_table_filters(&req.filters, &req.table)?;
        if !f.is_empty() {
            let fid = self.cache_manager.prepare_filter(&f);
            tracing::debug!(filter_id = %fid, "OPT-7: filter conditions compiled and cached");
        }
        Ok(f)
    }

    /// A59: GSI 点查短路。命中时直接返回目标行集合，未命中返回 None。
    pub(crate) fn probe_gsi(&self, req: &DsqpRequest, filters: &HashMap<String, Value>) -> Option<Vec<Row>> {
        if filters.is_empty() {
            return None;
        }
        let gsi = self.gsi.read();
        let mut hit_rows = Vec::new();
        for (field, value) in filters {
            let Some(val_str) = value.as_str() else {
                continue;
            };
            // 10-🟠-4：GSI 键带表前缀（gsi_field_key），跨表同 key 行不再
            // 混入同一桶——lookup 只返回本表 ptr，行不再翻倍。
            let keys = gsi.equality.lookup(&gsi_field_key(&req.table, field), val_str);
            if keys.is_empty() {
                continue;
            }
            tracing::debug!(hits = keys.len(), field = %field, "A59: GSI hit, point lookup");
            for &key in keys {
                if let Ok(Some(arc_row)) = self.storage.get(&req.table, key as i64) {
                    hit_rows.push((*arc_row).clone());
                }
            }
        }
        if hit_rows.is_empty() {
            return None;
        }
        // 安全修复：GSI 命中后必须用 filter_rows 做完整后过滤（含运算符对象）。
        // 原先用 ad-hoc 等值匹配且遇到对象值直接 return true，
        // 导致 {"id": 1, "secret": {"$ne": "public"}} 被短路绕过——
        // GSI 用 id=1 命中后跳过 $ne 校验，错误返回不满足条件的行。
        // 改用 filter_rows 统一处理所有 FilterOp（$ne/$gt/$regex/$in 等）。
        let filtered: Vec<Row> = filter_rows(hit_rows, filters);
        if filtered.is_empty() {
            None
        } else {
            Some(filtered)
        }
    }

    /// 扫描调度：GSI 命中 → 直接用；否则按 (无过滤+投影下推 / fast_path / 默认) 选路径。
    pub(crate) fn fetch_rows(
        &self,
        req: &DsqpRequest,
        plan: &crate::storage::planner::QueryPlan,
        filters: &HashMap<String, Value>,
        gsi_hit: Option<Vec<Row>>,
    ) -> PksResult<(Vec<Row>, bool)> {
        if let Some(gsi_rows) = gsi_hit {
            // A59: GSI hit, use point query results directly
            return Ok((gsi_rows, true));
        }
        let field_list = req.fields.get(&req.table).filter(|f| !f.is_empty());
        // 未引号标识符大小写不敏感（SQL 语义）：translator 产出的列名（非引号
        // 标识符小写化）与表定义实际列名（CTAS 从外部 schema 保名，可为大写）
        // 不一致 → scan field_index 精确匹配 miss → 投影列全 NULL（normalize_
        // names 语料实锤：表列 `A`，SELECT a/SELECT A 双双全 NULL）。对齐到
        // EntityDef 实际列名（精确优先，miss 时 ignore-case 回退）。
        let entity_field_names: Option<Vec<String>> =
            self.get_entity(&req.table).map(|ent| {
                ent.fields.iter().map(|f| f.name.clone()).collect()
            });
        let align_field = |f: &str| -> String {
            match &entity_field_names {
                Some(names) if !names.iter().any(|n| n == f) => names
                    .iter()
                    .find(|n| n.eq_ignore_ascii_case(f))
                    .cloned()
                    .unwrap_or_else(|| f.to_string()),
                _ => f.to_string(),
            }
        };
        // D6：点号项（嵌套路径，如 address.city）不下推存储层——下推按顶层
        // 列名合成会产出 null 列；只下推根字段，嵌套求值在 row_to_map。
        let pushdown_fields: Option<Vec<String>> = field_list.map(|fl| {
            let mut roots: Vec<String> = fl
                .iter()
                .filter(|f| !f.contains('.'))
                .map(|f| align_field(f))
                .collect();
            for f in fl.iter().filter(|f| f.contains('.')) {
                if let Some(root) = f.split('.').next() {
                    let root = align_field(root);
                    if !roots.iter().any(|r| r == &root) {
                        roots.push(root);
                    }
                }
            }
            roots
        });
        match (filters.is_empty(), pushdown_fields.as_ref().filter(|f| !f.is_empty())) {
            (true, Some(fields)) => {
                // P1 optimization: projection pushdown
                let rows = self.storage.scan_projected(&req.table, fields)?;
                // 含嵌套路径时仍需 executor 投影（row_to_map 求值点号项）
                let need_proj = field_list.is_some_and(|fl| fl.iter().any(|f| f.contains('.')));
                Ok((rows, need_proj))
            }
            (false, Some(fields)) => {
                // 投影+过滤组合：WHERE 过滤后只组装投影列（避免读全部列）
                let rows = self
                    .storage
                    .scan_filtered_projected(&req.table, filters, fields)?;
                let need_proj = field_list.is_some_and(|fl| fl.iter().any(|f| f.contains('.')));
                Ok((rows, need_proj))
            }
            (false, None) if plan.fast_path => {
                // A39: fast path - skip FilterOptimizer/FFX overhead
                tracing::debug!("A39: fast_path active, skipping FilterOptimizer/FFX init");
                Ok((self.storage.scan_filtered(&req.table, filters)?, true))
            }
            (false, None) => {
                // 🟠-23: filter_optimizer 区域级裁剪路径。
                // 从存储后端获取已封印 Region 的 ZoneMap，用 FilterOptimizer 做区域裁剪，
                // 再只扫描候选 Region。裁剪失败或无收益时退化为 scan_filtered。
                match self.scan_filtered_optimized(req, filters) {
                    Ok(rows) => Ok((rows, true)),
                    Err(e) => {
                        tracing::warn!(
                            error = %e,
                            "🟠-23: filter_optimizer pruning failed, degrading to full-table scan_filtered"
                        );
                        Ok((self.storage.scan_filtered(&req.table, filters)?, true))
                    }
                }
            }
            _ => Ok((self.execute_filtered_scan(req)?, true)),
        }
    }
}
