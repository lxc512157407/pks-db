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
        // plan64 切片3（读己写路由配套采样）：显式事务 SELECT 在存储读**之前**
        // 采样 generation（plan53 §2.1 时序硬约束；note_read_generation 取历次
        // 最小值——最早样本即有效样本，重复采样幂等）。此前只有 PK 点查/
        // UPDATE/DELETE 路径采样；router 现把事务内 SELECT 强制路由 DSQP
        // （读己写），全表/过滤扫描形态必须补采样，否则 OCC 提交校验快路径
        // 漏检读窗口内的并发提交。
        if let Some(txn_id) = req.transaction_id() {
            self.note_table_read(txn_id, &req.table);
        }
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
                && !registry.is_empty()
            {
                let qctx = crate::hooks::QueryCtx {
                    statement: req.query_description(),
                    tables: vec![req.table.clone()],
                    principal_id: crate::auth::principal_context::current().map(|p| p.id.clone()),
                    column_source_map: self.column_source_map(req),
                };
                registry.run_on_result(&qctx, &mut resp.data)?;
            }
            return Ok(resp);
        }
        // 2. JOIN 检测（跨表关联）
        //
        // P1-H1：on_query/before_scan 已收敛到 dispatch 咽喉点（所有读路径
        // 统一过闸），此处不再重复触发（此前只有 JOIN/单表两条分支接线，
        // 其余路径 fail-open）。on_result 是出口改写语义，保留在此。
        let join_tables = self.detect_join_tables(req);
        if !join_tables.is_empty() {
            let mut resp = self.execute_select_joined(req, &join_tables)?;
            // 🟠-17.12 列级安全过滤已迁出为 ColumnSecurityHook（on_result）——
            // plan40 RLS 读侧迁出（JOIN 路径过滤表 = ctx.tables.first() = 主表，
            // 与原 resp.table 语义一致）。
            // plan40 P0 on_result（出口覆盖补全）：JOIN 路径过读路径结果钩子。
            if let Some(registry) = self.hook_registry.as_ref()
                && !registry.is_empty()
            {
                let qctx = crate::hooks::QueryCtx {
                    statement: req.query_description(),
                    tables: std::iter::once(req.table.clone())
                        .chain(join_tables.iter().cloned())
                        .collect(),
                    principal_id: crate::auth::principal_context::current().map(|p| p.id.clone()),
                    column_source_map: self.column_source_map(req),
                };
                registry.run_on_result(&qctx, &mut resp.data)?;
            }
            return Ok(resp);
        }
        // 3. 主键点查短路（P0 优化）
        if let Some(resp) = self.try_pk_short_circuit(req)? {
            return Ok(resp);
        }
        // 4. A39 查询计划（索引选择 / region 裁剪 / JOIN 路径）
        //
        // P1-H1：on_query/before_scan 已收敛到 dispatch 咽喉点（见该文件注释）。
        let plan = self.build_query_plan(req);
        // 5. 解析过滤条件（OPT-7 预编译缓存）
        let filters = self.resolve_filters(req)?;
        if !filters.is_empty() {
            self.ensure_global_secondary_index(&req.table)?;
        }
        // 6. GSI 点查短路 + 扫描调度（GSI 命中后用其点查结果；否则尝试 SQL 二级索引命中）
        let gsi_hit = self
            .probe_gsi(req, &filters)
            .or_else(|| self.probe_sql_index(req, &filters));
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
        self.post_process_select(rows, req, need_projection)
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
    pub(crate) fn probe_gsi(
        &self,
        req: &DsqpRequest,
        filters: &HashMap<String, Value>,
    ) -> Option<Vec<Row>> {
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
            let keys = gsi
                .equality
                .lookup(&gsi_field_key(&req.table, field), val_str);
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
        let entity_field_names: Option<Vec<String>> = self
            .get_entity(&req.table)
            .map(|ent| ent.fields.iter().map(|f| f.name.clone()).collect());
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
        // SQL 语义：投影列必须存在于表 schema（大小写不敏感），不存在即报错——
        // 否则 DROP COLUMN 后 SELECT 已删列会被 scan_projected 静默补空
        // （field_index miss 被 filter_map 丢弃），假成功比报错更危险。
        // 嵌套路径（a.b）校验根字段；$ 系统列（$vector 等）不在此校验。
        if let Some(names) = &entity_field_names
            && let Some(fl) = field_list
        {
            for f in fl {
                let root = f.split('.').next().unwrap_or(f);
                if root.starts_with('$') {
                    continue;
                }
                if !names
                    .iter()
                    .any(|n| n == root || n.eq_ignore_ascii_case(root))
                {
                    return Err(crate::error::PksError::FieldNotFound(format!(
                        "column '{}' does not exist in table '{}' ({} columns)",
                        f,
                        req.table,
                        names.len()
                    )));
                }
            }
        }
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
        match (
            filters.is_empty(),
            pushdown_fields.as_ref().filter(|f| !f.is_empty()),
        ) {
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

    /// #3 索引 MVP：探测 SQL 二级索引命中。
    ///
    /// 仅当实体存在 `CREATE INDEX` 索引且过滤条件命中索引列时，委托
    /// [`crate::sql_index::SqlIndexStore::probe`] 做惰性内存哈希点查；否则返回 `None`
    /// 让上层回退到 GSI / 全表扫描。任何异常一律降级为 `None`（正确性优先）。
    pub(crate) fn probe_sql_index(
        &self,
        req: &crate::protocol::DsqpRequest,
        filters: &std::collections::HashMap<String, serde_json::Value>,
    ) -> Option<Vec<crate::storage::pks_backend::Row>> {
        let entity = self.get_entity(&req.table)?;
        // 计算 index-only 所需覆盖列集合 = 投影列 ∪ ORDER BY 列；SELECT *（无显式
        // fields）视为全部列 → 必然不覆盖 → 回退取全行（保留既有语义）。
        let mut required: std::collections::HashSet<String> = match req
            .fields
            .get(&req.table)
            .filter(|f| !f.is_empty())
        {
            Some(cols) => cols.iter().cloned().collect(),
            None => entity.fields.iter().map(|f| f.name.clone()).collect(),
        };
        for ob in &req.order_by {
            required.insert(ob.field.clone());
        }
        let proj: Option<&std::collections::HashSet<String>> =
            if required.is_empty() { None } else { Some(&required) };
        self.sql_indexes
            .probe_projected(&req.table, filters, &self.storage, &entity, proj)
            .ok()
            .flatten()
    }

    /// #3 索引 MVP：使指定表的 SQL 二级索引内存缓存失效。
    ///
    /// 由 PksDb（CREATE/DROP INDEX 后）或本执行器（表写操作后置）调用；下次查询
    /// 重新惰性构建（回退全扫语义），保证索引不返回陈旧行。
    pub fn invalidate_sql_index(&self, table: &str) {
        self.sql_indexes.mark_dirty(table);
    }

    /// #3 索引 MVP：移除指定表的 SQL 二级索引内存缓存（DROP INDEX 后调用）。
    pub fn drop_sql_index_cache(&self, table: &str) {
        self.sql_indexes.drop_table(table);
    }

    /// #3 索引增强：建 UNIQUE 索引前的既有重复键预检（委托 [`crate::sql_index::SqlIndexStore`]）。
    ///
    /// 返回 `Some(dup_key)` 表示已存在重复键（应拒绝建唯一索引），`None` 表示可安全建立。
    pub fn index_unique_violation_on_create(
        &self,
        table: &str,
        meta: &crate::entity::IndexMeta,
    ) -> PksResult<Option<Vec<serde_json::Value>>> {
        let entity = match self.get_entity(table) {
            Some(e) => e,
            None => return Ok(None),
        };
        self.sql_indexes
            .unique_violation_existing(table, meta, &self.storage, &entity)
    }

    /// #48 完整二级索引下推：探测 SQL 二级索引命中的存储行 key 列表。
    ///
    /// 供 router 在「本应走 DataFusion」的查询前调用——若等值过滤可命中存在的内存索引，
    /// 返回命中行 key，router 据此把该查询改走 DSQP 直译路径（其 `probe_sql_index`
    /// 已完成点查），等价于将二级索引「下推」到该查询，避免大表全扫。
    /// 无命中 / 无索引 / 不可靠时返回 `None`，调用方维持原 DataFusion 路径，语义不变。
    pub fn sql_index_probe_keys(
        &self,
        table: &str,
        filters: &std::collections::HashMap<String, serde_json::Value>,
    ) -> Option<Vec<i64>> {
        let entity = self.get_entity(table)?;
        let rows = self
            .sql_indexes
            .probe(table, filters, &self.storage, &entity)
            .ok()
            .flatten()?;
        if rows.is_empty() {
            return None;
        }
        Some(rows.iter().map(|r| r.key).collect())
    }

    /// #3 索引增强：写路径 UNIQUE 强制（委托 [`crate::sql_index::SqlIndexStore::enforce_unique`]）。
    ///
    /// 返回 `true` 表示存在重复键（应拒绝写入）。`exclude_row_key` 用于 UPDATE：排除正在被
    /// 更新的旧行自身（其旧值必然与本行新值「重复」，须豁免，否则 UPDATE 自身会被误判违例）。
    pub fn enforce_unique_index(
        &self,
        table: &str,
        meta: &crate::entity::IndexMeta,
        new_values: &std::collections::HashMap<String, serde_json::Value>,
        exclude_row_key: Option<i64>,
    ) -> PksResult<bool> {
        let entity = match self.get_entity(table) {
            Some(e) => e,
            // 表未注册（不应发生）：保守回退全表扫语义——传仅含本索引的空 EntityDef
            // 会让缓存化短路失效，直接构造只含该索引的临时定义走原语义。
            None => {
                return self.sql_indexes.enforce_unique_fallback(
                    table,
                    meta,
                    &self.storage,
                    new_values,
                    exclude_row_key,
                );
            }
        };
        self.sql_indexes.enforce_unique(
            table,
            meta,
            &self.storage,
            &entity,
            new_values,
            exclude_row_key,
        )
    }

    /// #45 延伸：写路径 CHECK 约束强制（列级/表级统一经 `entity.checks`）。
    ///
    /// 对单行值集合逐一求值 CHECK 表达式（复用索引表达式求值器）；结果为 FALSE 或
    /// 不可求值（NULL/不支持表达式）一律拒绝（fail-closed，杜绝"假成功"）。
    /// 列名解析大小写不敏感——CHECK 标识符可能与存储列名大小写不同。
    pub fn enforce_row_constraints(
        &self,
        table: &str,
        values: &std::collections::HashMap<String, serde_json::Value>,
    ) -> PksResult<()> {
        let entity = match self.get_entity(table) {
            Some(e) => e,
            None => return Ok(()),
        };
        // G-12 评估收编：ENUM 值域校验（MySQL 语义：非 NULL 值必须 ∈ 枚举集合）。
        // 与 CHECK 同入口（fail-closed），覆盖 INSERT/UPSERT/UPDATE 三条写路径。
        let has_enum_fields = entity
            .fields
            .iter()
            .any(|f| matches!(&f.field_type, crate::entity::FieldType::Enum { .. }));
        if entity.checks.is_empty() && !has_enum_fields {
            return Ok(());
        }
        // 大小写不敏感的列解析闭包：CHECK 表达式标识符可能与存储列名大小写不同。
        let resolver: &crate::sql_index_expr::ColumnResolver<'_> =
            &|c: &str| -> Option<serde_json::Value> {
                let target = c.to_ascii_lowercase();
                values
                    .iter()
                    .find(|(k, _)| k.to_ascii_lowercase() == target)
                    .map(|(_, v)| v.clone())
            };
        for chk in entity.checks.values() {
            // CHECK 通过条件：谓词为 TRUE。FALSE / 不可求值（NULL/不支持表达式）→ 拒绝。
            if !crate::sql_index_expr::eval_predicate(&chk.expr, resolver) {
                return Err(crate::error::PksError::ValidationError(format!(
                    "CHECK constraint '{}' failed on table '{}'",
                    chk.name, table
                )));
            }
        }
        // ENUM 值域：列声明为 ENUM('a','b',...) 时，非 NULL 行值必须 ∈ 集合
        // （NULL 豁免——标准 SQL 语义，NOT NULL 由独立机制强制；严格区分大小写）。
        // MySQL SET（BATCH-68，FieldType::Enum{is_set:true}）：合法值为成员的
        // 逗号连接子集（'a,d'）——按 ',' 拆分逐段校验，空段拒绝。
        for f in &entity.fields {
            let crate::entity::FieldType::Enum {
                values: allowed,
                is_set,
            } = &f.field_type
            else {
                continue;
            };
            let Some(v) = values
                .iter()
                .find(|(k, _)| k.to_ascii_lowercase() == f.name.to_ascii_lowercase())
                .map(|(_, v)| v)
            else {
                continue; // 列未出现在本行写集中 → 不归本函数管（NOT NULL/默认值另行处理）
            };
            if v.is_null() {
                continue;
            }
            let Some(s) = v.as_str() else {
                return Err(crate::error::PksError::ValidationError(format!(
                    "ENUM value domain violation on table '{}': column '{}' received non-string value {} (allowed: {})",
                    table,
                    f.name,
                    v,
                    allowed
                        .iter()
                        .map(|a| format!("'{a}'"))
                        .collect::<Vec<_>>()
                        .join(", ")
                )));
            };
            if *is_set {
                // SET：每段 ∈ 成员集合（MySQL 拒绝含未知成员/空段的多值）；
                // 空串 = 空集合合法（MySQL：SET 列 NOT NULL 之外可存 ''）
                let ok = s.is_empty()
                    || s.split(',')
                        .all(|seg| !seg.is_empty() && allowed.iter().any(|a| a == seg));
                if !ok {
                    return Err(crate::error::PksError::ValidationError(format!(
                        "SET value domain violation on table '{}': column '{}' received '{}' (allowed members: {})",
                        table,
                        f.name,
                        s,
                        allowed
                            .iter()
                            .map(|a| format!("'{a}'"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )));
                }
                continue;
            }
            if !allowed.iter().any(|a| a == s) {
                return Err(crate::error::PksError::ValidationError(format!(
                    "ENUM value domain violation on table '{}': column '{}' received '{}' (allowed: {})",
                    table,
                    f.name,
                    s,
                    allowed
                        .iter()
                        .map(|a| format!("'{a}'"))
                        .collect::<Vec<_>>()
                        .join(", ")
                )));
            }
        }
        Ok(())
    }

    /// 批量 INSERT 闸门（insert_main 同口径，仅验证不写入）：UNIQUE（逐行对
    /// 存储 + 批内去重）→ CHECK/ENUM 逐行 → FK 批量。供 MERGE INSERT 等
    /// router 侧直写存储的旁路调用，保证与主路径同一闸门强度。
    pub fn enforce_insert_constraints(
        &self,
        table: &str,
        rows: &[(i64, std::collections::HashMap<String, serde_json::Value>)],
    ) -> PksResult<()> {
        let unique_indexes: Vec<crate::entity::IndexMeta> = self
            .get_entity(table)
            .map(|e| e.indexes.values().filter(|idx| idx.unique).cloned().collect())
            .unwrap_or_default();
        let mut batch_seen: std::collections::HashMap<String, std::collections::HashSet<String>> =
            std::collections::HashMap::new();
        for (_, values) in rows {
            for idx in &unique_indexes {
                let Some(ck) = self.sql_indexes.compute_index_key_string(idx, values) else {
                    continue; // 新行键为 NULL / 不可求值，UNIQUE 不计重复
                };
                let seen = batch_seen.entry(idx.name.clone()).or_default();
                if seen.contains(&ck) {
                    return Err(crate::error::PksError::DuplicateKey(format!(
                        "UNIQUE constraint failed on index '{}' for table '{}' (duplicate within batch)",
                        idx.name, table
                    )));
                }
                if self.enforce_unique_index(table, idx, values, None)? {
                    return Err(crate::error::PksError::DuplicateKey(format!(
                        "UNIQUE constraint failed on index '{}' for table '{}'",
                        idx.name, table
                    )));
                }
                seen.insert(ck);
            }
            self.enforce_row_constraints(table, values)?;
        }
        let all_values: Vec<std::collections::HashMap<String, serde_json::Value>> =
            rows.iter().map(|(_, v)| v.clone()).collect();
        self.enforce_foreign_keys(table, &all_values)?;
        Ok(())
    }

    /// #45 延伸：写路径外键（FOREIGN KEY）强制（经 `entity.foreign_keys`）。
    ///
    /// 批量校验：每个 FK 扫描一次父表、构建引用键集合，再校验本批所有行——
    /// 避免逐行扫描父表。本表 FK 列任一为 NULL/缺失 → 视为 NULL，豁免（标准 SQL 语义）。
    /// 父表不存在 → 直接报错（写入时父表必须存在）。
    pub fn enforce_foreign_keys(
        &self,
        table: &str,
        rows: &[std::collections::HashMap<String, serde_json::Value>],
    ) -> PksResult<()> {
        let entity = match self.get_entity(table) {
            Some(e) => e,
            None => return Ok(()),
        };
        if entity.foreign_keys.is_empty() {
            return Ok(());
        }
        for fk in entity.foreign_keys.values() {
            // 父表存在性预检（建表时未校验父表存在性，因父表可能后建）。
            let parent_entity = match self.get_entity(&fk.ref_table) {
                Some(e) => e,
                None => {
                    return Err(crate::error::PksError::ValidationError(format!(
                        "FOREIGN KEY '{}' references table '{}' which does not exist",
                        fk.name, fk.ref_table
                    )));
                }
            };
            // PG 语义：`REFERENCES parent` 未写列清单 → 引用父表主键列。
            // 建表时已尽量回填；父表后建/旧 schema 实体在此懒解析兜底。
            let ref_cols: Vec<String> = if fk.ref_columns.is_empty() {
                parent_entity
                    .fields
                    .iter()
                    .filter(|f| f.primary_key)
                    .map(|f| f.name.clone())
                    .collect()
            } else {
                fk.ref_columns.clone()
            };
            // G-14：MATCH PARTIAL 建表时已诚实拒绝（业界无实现，PG 同）；schema API
            // 直接设置的残留值在此防御降级 Simple——不静默假装实现了部分匹配。
            if matches!(fk.match_kind, crate::entity::FkMatchKind::Partial) {
                tracing::warn!(constraint = %fk.name,
                    "FK MATCH PARTIAL not supported, degrading to SIMPLE semantics");
            }
            let parent_rows = self.storage.scan(&fk.ref_table)?;
            // 构建父表引用键集合（复合键以 U+001F 拼接；任一引用列 NULL → 该父行不计入）。
            let mut parent_keys: std::collections::HashSet<String> = std::collections::HashSet::new();
            for prow in &parent_rows {
                let mut parts: Vec<String> = Vec::with_capacity(ref_cols.len());
                let mut ok = true;
                for rc in &ref_cols {
                    match row_value(prow, rc) {
                        Some(v) if !v.is_null() => parts.push(v.to_string()),
                        _ => {
                            ok = false;
                            break;
                        }
                    }
                }
                if ok {
                    parent_keys.insert(parts.join("\u{1f}"));
                }
            }
            // 校验本表每一行（G-14 MATCH 语义决定 NULL 豁免规则）：
            // - Simple（默认/省略 MATCH）：任一 FK 列 NULL/缺失 → 整行豁免；
            // - Full：全 NULL → 豁免；**部分 NULL** → 违反（复合键不允许"半引用"）；
            // - Partial：防御降级 Simple（见上方 warn）。
            for values in rows {
                let mut local_parts: Vec<String> = Vec::with_capacity(fk.columns.len());
                let mut null_count = 0usize;
                for lc in &fk.columns {
                    match values.get(lc) {
                        Some(v) if !v.is_null() => local_parts.push(v.to_string()),
                        _ => null_count += 1,
                    }
                }
                let all_present = null_count == 0;
                let all_null = null_count == fk.columns.len();
                match fk.match_kind {
                    crate::entity::FkMatchKind::Full if !all_present && !all_null => {
                        return Err(crate::error::PksError::ValidationError(format!(
                            "FOREIGN KEY '{}' MATCH FULL violation: reference columns ({}) must be all NULL or all non-NULL, partial null is not allowed",
                            fk.name,
                            fk.columns.join(", ")
                        )));
                    }
                    _ if !all_present => continue, // Simple / 全 NULL（Full）/ Partial 降级 → 豁免
                    _ => {}
                }
                let key = local_parts.join("\u{1f}");
                if !parent_keys.contains(&key) {
                    return Err(crate::error::PksError::ValidationError(format!(
                        "FOREIGN KEY constraint '{}' failed: value ({}) not found in parent table '{}' ({})",
                        fk.name,
                        key,
                        fk.ref_table,
                        ref_cols.join(",")
                    )));
                }
            }
        }
        Ok(())
    }
}

/// 行取列值 → JSON（供外键父表扫描）。列名精确匹配。
fn row_value(row: &crate::storage::pks_backend::Row, col: &str) -> Option<serde_json::Value> {
    let names = row.field_names.as_ref();
    let pos = names.iter().position(|n| n == col)?;
    row.values.get(pos).map(|cv| cv.to_json_value())
}
