use super::DsqpExecutor;
/// 查询模块 - 负责处理 Select 操作
///
/// 职责：
/// 1. 解析查询条件（过滤、排序、分页）
/// 2. 执行数据扫描（全表扫描或索引点查）
/// 3. 投影（只返回需要的字段）
///
/// 设计模式：
/// - 职责链模式：按顺序执行多个处理步骤
/// - 短路优化：遇到主键点查直接返回
use super::field_security::FieldSecurity;
// F6: get_filter_plan / prepare_filter 迁移到实例级 self.cache_manager（见 resolve_filters）
use crate::error::PksResult;
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::pks_backend::Row;
use crate::storage::pks_backend::types::CompactValue;
use crate::storage::pks_backend::utils::filter::filter_rows;
use crate::storage::planner::QueryPlanner;
use serde_json::Value;
use std::collections::HashMap;

// A39: 实例级查询计划缓存已迁移至 DsqpExecutor.plan_cache（B81 实例化）
// A59: 实例级全局二级索引已迁移至 DsqpExecutor.gsi（B81 实例化）
// GSI 辅助函数（gsi_record_ptr / build_gsi_records）已统一至 select_gsi.rs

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
    fn build_query_plan(&self, req: &DsqpRequest) -> crate::storage::planner::QueryPlan {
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
    fn resolve_filters(&self, req: &DsqpRequest) -> PksResult<HashMap<String, Value>> {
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
    fn probe_gsi(&self, req: &DsqpRequest, filters: &HashMap<String, Value>) -> Option<Vec<Row>> {
        if filters.is_empty() {
            return None;
        }
        let gsi = self.gsi.read();
        let mut hit_rows = Vec::new();
        for (field, value) in filters {
            let Some(val_str) = value.as_str() else {
                continue;
            };
            let keys = gsi.equality.lookup(field, val_str);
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
    fn fetch_rows(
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

    /// plan51 P0：Arrow 出口列式直通守卫（仅裸全表 select）。
    ///
    /// 守卫全过才走直通（任一不满足返回 None 走原路径）：
    /// 1. `response_format=arrow` 且 Select 操作（出口侧才有收益）
    /// 2. 裸查询：无 filters / order_by / distinct / pagination / 投影 fields /
    ///    显式事务（直通不过 OCC 工作集合并与 TTL 逐行过滤，语义不保）
    /// 3. 表无 TTL 注册（TTL 过滤是行级语义，直通不承载）
    /// 4. 无改写型 on_result 钩子（钩子消费 HashMap 行；未声明 `mutates_result`
    ///    的新钩子按改写型处理——fail-closed）
    /// 5. entity 所有字段类型在 Arrow 直通白名单内（I64/F64/Bool/String；
    ///    其余类型老路径经 JSON 物化为字符串，直通原生类型即漂移）
    ///
    /// 命中后 `scan_columns` → `chunks_to_arrow_b64` 直接产出 `data_arrow`，
    /// `data` 置空（协议 v1.6 语义）。行数上限沿用 `max_limit`（与原路径
    /// 分页缺省一致——超限按原路径分页截断语义降级，不静默截断）。
    #[cfg(feature = "payload_formats")]
    fn try_arrow_passthrough(&self, req: &DsqpRequest) -> Option<DsqpResponse> {
        use crate::protocol::operation::DsqpOperation;
        if req.operation != DsqpOperation::Select
            || req.response_format.as_deref() != Some("arrow")
            || !req.filters.is_empty()
            || !req.order_by.is_empty()
            || req.distinct
            || req.pagination.is_some()
            || !req.fields.is_empty()
            || req.transaction_id().is_some()
            || self.ttl_manager.has_table_ttl(&req.table)
        {
            return None;
        }
        // 改写型 on_result 钩子在座（含未声明 mutates_result 的钩子——默认
        // true fail-closed）→ 不直通。只读观测型（如 QueryAuditHook，挂
        // on_query 且声明 mutates_result=false）不拦直通（plan51 P0-b）
        if let Some(registry) = self.hook_registry.as_ref()
            && registry.any_result_mutator()
        {
            return None;
        }
        // entity 字段类型白名单（含主键列——scan_columns 输出含主键）
        let entity = self.get_entity(&req.table)?;
        if !entity
            .fields
            .iter()
            .all(|f| crate::arrow_util::arrow_passthrough_type(&f.field_type))
        {
            return None;
        }
        // 行数预算：全表行数超 max_limit 时原路径走分页截断（offset=0,
        // limit=max_limit），直通不截断即语义漂移 → 降级原路径
        let total = self.storage.count(&req.table).ok()?;
        if total > self.max_limit {
            return None;
        }
        let __t_pt = std::time::Instant::now();
        let chunks = self.storage.scan_columns(&req.table, &[]).ok()?;
        let __t_scan = __t_pt.elapsed();
        // None = 组装层降级（Compact 尾块/混型/空 chunk），走原路径
        let b64 = crate::arrow_util::chunks_to_arrow_b64(chunks, &entity).ok()??;
        eprintln!("[pt] scan={:?} after_assemble_total={:?}", __t_scan, __t_pt.elapsed());
        // plan51 A' 出口字节门（与 dispatch_post 编码点同阈值对称）：直通产物
        // 超限同样回退原路径（老路径编码后也会被 A' 门拦下转 JSON——两路口径一致）
        if b64.len() > crate::arrow_util::MAX_DATA_ARROW_B64_LEN {
            return None;
        }
        let total = total as u64;
        Some(DsqpResponse {
            status: "success".into(),
            total: Some(total),
            data: vec![], // 协议 v1.6：arrow 时 data 空，行在 data_arrow
            operation: "select".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            data_arrow: Some(b64),
            response_format: Some("arrow".into()),
            ..Default::default()
        })
    }

    /// 后处理：排序 → 投影/安全过滤 → distinct 去重 → 分页 → 构建响应。
    ///
    /// `pub(super)` 以便 dispatch.rs 的 PITR 分支（execute_pitr_select）复用同一套后处理，
    /// 保证 PITR 查询与普通 Select 的输出格式/列级安全/分页行为完全一致。
    pub(super) fn post_process_select(
        &self,
        rows: Vec<Row>,
        req: &DsqpRequest,
        need_projection: bool,
    ) -> DsqpResponse {
        // 1. 排序
        let sorted_rows = match self.apply_sorting(rows, req) {
            Ok(r) => r,
            Err(_) => {
                return DsqpResponse::from_error(
                    "select",
                    &req.table,
                    &crate::error::PksError::Internal("sort failed".into()),
                );
            }
        };
        // 2. 投影（A69: 提前到分页前，以便 distinct 在分页前去重）
        let security = FieldSecurity::from_table(&req.table, &req.sensitive, &self.entity_graph);
        let mut data = if need_projection {
            self.apply_projection(sorted_rows, req, &security)
        } else {
            self.apply_security_filter(sorted_rows, &security)
        };
        // 3. distinct 去重（分页前执行，避免截断后行数不足）
        if req.distinct {
            Self::dedup_128bit(&mut data);
        }
        // 4. 记录总匹配行数（distinct 后、分页前）
        let total = data.len() as u64;
        // 5. 分页
        let (offset, limit) = match &req.pagination {
            Some(p) => (p.offset as usize, p.limit as usize),
            None => (0, self.max_limit as usize),
        };
        let data: Vec<HashMap<String, Value>> = data.into_iter().skip(offset).take(limit).collect();
        let mut resp = DsqpResponse {
            status: "success".into(),
            total: Some(total),
            data,
            operation: "select".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        };
        // DSQP v1.6 分页回显（spec §四：响应含 page/page_size/has_more；ADR-010）。
        // 此前 ok_with_pagination 零调用方 → has_more 三条件永假、分页契约字段缺省，
        // AI 无法判断是否还有下一页。仅显式分页的 select 路径回填，写路径不受影响
        // （insert 响应无 page 字段的既有断言不动）。
        if let Some(p) = &req.pagination {
            resp.page_size = Some(p.limit);
            let page = p.offset / p.limit.max(1) + 1;
            resp.page = Some(page);
        }
        // 列级安全已迁出为 ColumnSecurityHook（on_result）——plan40 RLS 读侧
        // 迁出；空策略时 executor 不注册该钩子，零成本等价原"零开销 retain"。
        // plan40 P0 on_result：结果集组装完、返回前（脱敏/水印/结果集审计）。
        // registry 空时 O(1) 跳过——逐字节不变（零回退验收锚点）。
        if let Some(registry) = self.hook_registry.as_ref()
            && !registry.is_empty() {
                let qctx = crate::hooks::QueryCtx {
                    statement: req.table.clone(),
                    tables: vec![req.table.clone()],
                    principal_id: crate::auth::principal_context::current().map(|p| p.id.clone()),
                };
                registry.run_on_result(&qctx, &mut resp.data);
            }
        resp
    }

    /// K13: 128-bit 哈希去重（两组独立 u64 → 碰撞概率 ≈ 2^-128），消除每行
    /// format! + Vec<String> + join 的 String 分配。哈希内容与旧 "k=v,..." 字符串键
    /// 完全一致（按 key 排序、'=' 与 ',' 分隔），保留完全相同的去重语义；HashSet
    /// 只存 16 字节而非变长 String。
    fn dedup_128bit(data: &mut Vec<HashMap<String, Value>>) {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};
        let mut seen: std::collections::HashSet<(u64, u64)> = std::collections::HashSet::new();
        data.retain(|row| {
            let mut pairs: Vec<_> = row.iter().collect();
            pairs.sort_by_key(|(k, _)| k.as_str());
            // 两组独立哈希流（前缀 0u8 / 1u8 区分）→ 128-bit 去重键
            let mut h1 = DefaultHasher::new();
            let mut h2 = DefaultHasher::new();
            0u8.hash(&mut h1);
            1u8.hash(&mut h2);
            pairs.len().hash(&mut h1);
            pairs.len().hash(&mut h2);
            for (i, (k, v)) in pairs.iter().enumerate() {
                if i > 0 {
                    ",".hash(&mut h1);
                    ",".hash(&mut h2);
                }
                k.as_str().hash(&mut h1);
                k.as_str().hash(&mut h2);
                "=".hash(&mut h1);
                "=".hash(&mut h2);
                let vs = v.to_string();
                vs.hash(&mut h1);
                vs.hash(&mut h2);
            }
            seen.insert((h1.finish(), h2.finish()))
        });
    }

    /// 尝试主键点查短路
    ///
    /// 安全修复：主键点查命中后，必须用全部过滤器做二次校验。
    /// 原先找到 PK 行后直接返回，跳过了非 PK 过滤条件，
    /// 导致 `{"id": 1, "secret": {"$ne": "public"}}` 错误返回
    /// id=1 的行（即使 secret 不满足 $ne 条件）。
    ///
    /// OCC 工作集：显式事务先查 pending 写入（read-your-writes），
    /// 再查 snapshot（repeatable read），最后才查存储。
    fn try_pk_short_circuit(&self, req: &DsqpRequest) -> PksResult<Option<DsqpResponse>> {
        let filters = self.extract_table_filters(&req.filters, &req.table)?;

        // OCC 工作集：显式事务先查 pending → snapshot
        if let Some(txn_id) = req.transaction_id()
            && let Some(key) = self.extract_pk_key(&req.table, &filters)
            && let Some(resp) = self.workspace_pk_resolve(txn_id, &req.table, key, req, &filters)?
        {
            return Ok(Some(resp));
        }

        if let Some(row) = self.try_pk_lookup(&req.table, &filters)? {
            // §2.1 TTL：PK 点查同样过滤过期行（与主扫描路径同口径——
            // 此前短路路径绕过 TTL，过期数据经 PK 点查永久可读）
            if self.ttl_manager.has_ttl(&req.table, row.key)
                && self.ttl_manager.is_expired(&req.table, row.key)
            {
                return Ok(Some(DsqpResponse {
                    status: "success".into(),
                    data: vec![],
                    total: Some(0),
                    operation: "select".into(),
                    table: req.table.clone(),
                    error: None,
                    error_code: None,
                    ..Default::default()
                }));
            }
            // 安全修复：PK 命中后，用 filter_rows 二次校验所有过滤条件
            // （含 $ne/$gt/$regex/$in 等运算符对象）。
            // 若只传了 PK 等值条件（无其他 filter），filter_rows 会原样通过。
            let filtered = filter_rows(vec![(*row).clone()], &filters);
            if filtered.is_empty() {
                // PK 行不满足其他过滤条件 → 返回空结果（而非错误返回不匹配的行）
                return Ok(Some(DsqpResponse {
                    status: "success".into(),
                    data: vec![],
                    total: Some(0),
                    operation: "select".into(),
                    table: req.table.clone(),
                    error: None,
                    error_code: None,
                    ..Default::default()
                }));
            }
            let security =
                FieldSecurity::from_table(&req.table, &req.sensitive, &self.entity_graph);
            let data: Vec<HashMap<String, Value>> = filtered
                .into_iter()
                .map(|r| self.row_to_json(&std::sync::Arc::new(r), req, &security))
                .collect();
            let total = data.len() as u64;
            let mut resp = DsqpResponse {
                status: "success".into(),
                data,
                total: Some(total),
                operation: "select".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
                ..Default::default()
            };
            // 列级安全已迁出为 ColumnSecurityHook（on_result）——plan40 RLS
            // 读侧迁出，PK 短路路径同享（run_on_result 即触发点）。
            // plan40 P0 on_result（出口覆盖补全）：PK 短路路径过读路径结果钩子。
            if let Some(registry) = self.hook_registry.as_ref()
                && !registry.is_empty() {
                    let qctx = crate::hooks::QueryCtx {
                        statement: req.table.clone(),
                        tables: vec![req.table.clone()],
                        principal_id: crate::auth::principal_context::current().map(|p| p.id.clone()),
                    };
                    registry.run_on_result(&qctx, &mut resp.data);
                }
            return Ok(Some(resp));
        }
        Ok(None)
    }

    /// 主键点查：通过 entity 主键定义直接 O(1) 查找
    /// 复用于 select 短路和 upsert 存在性检查
    pub(crate) fn try_pk_lookup(
        &self,
        table: &str,
        filters: &HashMap<String, Value>,
    ) -> PksResult<Option<std::sync::Arc<Row>>> {
        if let Some(entity) = self.get_entity(table)
            && let Some(pk) = entity.primary_key()
            && let Some(pk_val) = filters.get(&pk.name)
            && let Some(key) = pk_val.as_i64()
        {
            return self.storage.get(table, key);
        }
        Ok(None)
    }

    // ── OCC 工作集合并辅助方法（显式事务 read-your-writes）──

    /// 从过滤条件中提取主键 i64 值（若存在）。
    fn extract_pk_key(&self, table: &str, filters: &HashMap<String, Value>) -> Option<i64> {
        let entity = self.get_entity(table)?;
        let pk = entity.primary_key()?;
        let pk_val = filters.get(&pk.name)?;
        pk_val.as_i64()
    }

    /// 主键点查的工作集解析：pending → snapshot → 存储读取后建快照。
    ///
    /// 返回 `Some(resp)` 表示工作集已解析（命中或确认缺失），`None` 表示需要回退到
    /// 存储点查路径（如该 key 不在工作集中且未全表扫描）。
    fn workspace_pk_resolve(
        &self,
        txn_id: &str,
        table: &str,
        key: i64,
        req: &DsqpRequest,
        filters: &HashMap<String, Value>,
    ) -> PksResult<Option<DsqpResponse>> {
        // 提取 pending/snapshot 中的数据后立即释放锁，避免 &self 调用与锁冲突。
        enum ResolveResult {
            NotFound,       // 工作集无此 key，回退存储
            Deleted,        // pending Delete
            Rows(Vec<Row>), // pending Insert/Update 或 snapshot 命中
        }

        let result = {
            let mut ws_guard = self.txn_workspace.lock();
            let Some(ws) = ws_guard.get_mut(txn_id) else {
                drop(ws_guard);
                // 无工作集：回退到存储点查（首次读会建快照）
                return self.workspace_pk_from_storage(txn_id, table, key, req, filters);
            };
            let tw = ws.table_mut(table);

            // 1. pending 优先（read-your-writes）
            if let Some(pw) = tw.pending.get(&key) {
                match pw {
                    super::write_buffer::PendingWrite::Delete { .. } => ResolveResult::Deleted,
                    super::write_buffer::PendingWrite::Insert { values, .. }
                    | super::write_buffer::PendingWrite::Update { values, .. } => {
                        let row = self.build_row_from_values(table, key, values.clone());
                        ResolveResult::Rows(filter_rows(vec![row], filters))
                    }
                }
            } else if let Some(snap) = tw.snapshot.get(&key) {
                // 2. snapshot（repeatable read）
                match snap {
                    Some(row) => ResolveResult::Rows(filter_rows(vec![row.clone()], filters)),
                    None => ResolveResult::Deleted, // 读时不存在 = 不返回行
                }
            } else {
                // 3. 不在工作集 → 回退存储读
                ResolveResult::NotFound
            }
        }; // ws_guard 在此释放

        match result {
            ResolveResult::NotFound => {
                self.workspace_pk_from_storage(txn_id, table, key, req, filters)
            }
            ResolveResult::Deleted => Ok(Some(Self::empty_select_resp(req))),
            ResolveResult::Rows(rows) => Ok(Some(self.row_to_resp(table, rows, req))),
        }
    }

    /// 从存储读取行并存入工作集快照（首次读），后续读从快照取（防不可重复读）。
    fn workspace_pk_from_storage(
        &self,
        txn_id: &str,
        table: &str,
        key: i64,
        req: &DsqpRequest,
        filters: &HashMap<String, Value>,
    ) -> PksResult<Option<DsqpResponse>> {
        let row_opt = self.storage.get(table, key)?;
        // 建快照（首次读固定行内容）
        let mut ws_guard = self.txn_workspace.lock();
        let ws = ws_guard.entry(txn_id.to_string()).or_default();
        let tw = ws.table_mut(table);
        tw.snapshot
            .insert(key, row_opt.as_ref().map(|r| (**r).clone()));
        drop(ws_guard);

        match row_opt {
            None => Ok(Some(Self::empty_select_resp(req))),
            Some(row) => {
                let filtered = filter_rows(vec![(*row).clone()], filters);
                if filtered.is_empty() {
                    return Ok(Some(Self::empty_select_resp(req)));
                }
                Ok(Some(self.row_to_resp(table, filtered, req)))
            }
        }
    }

    /// 合并扫描结果与工作集 pending：删除已被本事务 Delete 的行，更新已 Update 的行，
    /// 添加已 Insert 的新行（pending 中不在存储结果里的 Insert/Update 行）。
    /// 首次扫描还会把全部存储行存入快照（防不可重复读 / 幻读）。
    /// `pub(super)`：update.rs 的 scan_matching_rows 同样需要 read-your-writes 合并
    /// （显式事务内 UPDATE 匹配同事务 INSERT 的行）。
    pub(super) fn merge_workspace_rows(
        &self,
        txn_id: &str,
        table: &str,
        mut storage_rows: Vec<Row>,
        filters: &HashMap<String, Value>,
    ) -> PksResult<Vec<Row>> {
        let mut ws_guard = self.txn_workspace.lock();
        // 无工作集 → 无 pending 合并，直接返回存储结果
        let Some(ws) = ws_guard.get_mut(txn_id) else {
            return Ok(storage_rows);
        };
        let tw = ws.table_mut(table);

        // 首次扫描：把存储行存入快照（防不可重复读 / 幻读）。
        // 后续扫描从快照固定行集。
        // 2026-09-15 修复：or_insert 不覆盖——此前 insert 覆盖式，PK 点查
        // （workspace_pk_from_storage）建立的首读快照会被后续首次全表扫描
        // 用存储当前值覆盖（lost_update 场景：T2 点查快照 100，T1 提交 101，
        // T2 UPDATE 走 merge 首扫覆盖成 101 → OCC 校验 snap==cur 失明）。
        // 快照语义 = 固定首读值，任何来源的首读都不许被后续读刷新。
        if !tw.scanned {
            for row in &storage_rows {
                tw.snapshot
                    .entry(row.key)
                    .or_insert_with(|| Some(row.clone()));
            }
            tw.scanned = true;
        }

        // 1. 应用 pending 到已有行（Update 覆盖值，Delete 移除）
        let pending_keys: Vec<i64> = tw.pending.keys().copied().collect();
        for key in &pending_keys {
            // get 防御性访问，key 来自 pending.keys() 但以防万一
            let pw = match tw.pending.get(key) {
                Some(p) => p,
                None => continue,
            };
            match pw {
                super::write_buffer::PendingWrite::Delete { .. } => {
                    storage_rows.retain(|r| r.key != *key);
                }
                super::write_buffer::PendingWrite::Update { values, .. } => {
                    // P2x 修复（read-your-writes 失真）：原实现原位替换后不重查
                    // 过滤条件——行更新后已不匹配 WHERE（如 status 从 A 改 B）仍
                    // 留在结果里，而下方"补入"分支有 row_matches 检查（同函数不
                    // 对称）。替换后重查：不再匹配则从结果移除，语义与补入分支
                    // 对齐；替换/移除后 key 不在结果里时走下方补入分支亦安全
                    // （其 row_matches 会再次把关）。
                    if let Some(pos) = storage_rows.iter().position(|r| r.key == *key) {
                        let new_row = self.build_row_from_values(table, *key, values.clone());
                        if Self::row_matches(&new_row, filters) {
                            if let Some(row) = storage_rows.get_mut(pos) {
                                *row = new_row;
                            }
                        } else {
                            storage_rows.remove(pos);
                        }
                    }
                    // 不在存储结果里：可能是匹配条件从"不匹配"变为"匹配"
                    // 的 Update。用快照 / 存储值 + 更新值构造后补入。
                    if !storage_rows.iter().any(|r| r.key == *key)
                        && let Some(Some(snap_row)) = tw.snapshot.get(key)
                    {
                        let mut merged = snap_row.clone();
                        Self::merge_values_into_row(&mut merged, values);
                        if Self::row_matches(&merged, filters) {
                            storage_rows.push(merged);
                        }
                    }
                }
                super::write_buffer::PendingWrite::Insert { values, .. } => {
                    // Insert 的新行不在存储结果里 → 补入
                    if !storage_rows.iter().any(|r| r.key == *key) {
                        let row = self.build_row_from_values(table, *key, values.clone());
                        if Self::row_matches(&row, filters) {
                            storage_rows.push(row);
                        }
                    }
                }
            }
        }

        Ok(storage_rows)
    }

    /// 从 HashMap<String, Value> 构造 Row（用 entity 字段序，缺失字段填 Null）。
    fn build_row_from_values(&self, table: &str, key: i64, values: HashMap<String, Value>) -> Row {
        let field_names: Vec<String> = self
            .get_entity(table)
            .map(|e| e.fields.iter().map(|f| f.name.clone()).collect())
            .unwrap_or_else(|| values.keys().cloned().collect());
        let compact_values =
            crate::storage::pks_backend::utils::values_to_compact(&values, &field_names);
        Row {
            key,
            field_names: std::sync::Arc::new(field_names),
            values: smallvec::SmallVec::from_vec(compact_values),
        }
    }

    /// 将 pending Update 值合并到已有 Row（PATCH 语义：只覆盖提供的字段）。
    fn merge_values_into_row(row: &mut Row, values: &HashMap<String, Value>) {
        for (name, val) in values {
            // position 命中后 get_mut 防御性访问，pos 越界（field_names/values 长度不一致）时跳过
            if let Some(pos) = row.field_names.iter().position(|n| n == name)
                && let Some(slot) = row.values.get_mut(pos)
            {
                *slot = CompactValue::from_json_value(val.clone());
            }
        }
    }

    /// 行是否匹配过滤条件（用于 pending 行补入前的校验）。
    fn row_matches(row: &Row, filters: &HashMap<String, Value>) -> bool {
        if filters.is_empty() {
            return true;
        }
        let filtered = filter_rows(vec![row.clone()], filters);
        !filtered.is_empty()
    }

    fn empty_select_resp(req: &DsqpRequest) -> DsqpResponse {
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

    fn row_to_resp(&self, _table: &str, rows: Vec<Row>, req: &DsqpRequest) -> DsqpResponse {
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
    fn execute_filtered_scan(&self, req: &DsqpRequest) -> PksResult<Vec<Row>> {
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
    fn scan_filtered_optimized(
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

/// 将后端无关的 SealedRegionMeta 列表转为 filter_optimizer 的 TableFilterContext。
///
/// 每个 SealedRegionMeta 对应一个 block，其 field_ranges 转为列级 ZoneMap。
fn build_region_filter_context(
    sealed: &[crate::storage::pks_backend::SealedRegionMeta],
) -> crate::storage::filter_optimizer::TableFilterContext {
    use crate::storage::columnar_store::ColumnValue;
    use crate::storage::filter_optimizer::TableFilterContext;
    use crate::storage::zone_map::ZoneMap;

    let num_blocks = sealed.len();
    let mut ctx = TableFilterContext::new(num_blocks);
    for (block_idx, meta) in sealed.iter().enumerate() {
        for (field, (min, max)) in &meta.field_ranges {
            let zm = ZoneMap {
                min: min.map(ColumnValue::F64).unwrap_or(ColumnValue::Null),
                max: max.map(ColumnValue::F64).unwrap_or(ColumnValue::Null),
                null_count: 0,
                distinct_count: 0,
            };
            ctx.set_block_zone_map(block_idx, field.clone(), zm);
        }
    }
    ctx
}

/// 将 DSQP 的 HashMap<String, Value> 过滤条件转为 filter_optimizer 的 FilterGroup。
///
/// 仅提取可裁剪的条件（数值比较/等值），跳过不支持的条件。
/// 返回 None 表示无任何条件可裁剪。
/// 注：仅支持 $gt/$gte/$lt/$lte + 裸标量等值——$between 不在此提取
/// （Between 谓词走行级过滤兜底，区域裁剪不生效，语义正确仅损失裁剪收益）。
fn dsqp_filters_to_filter_group(
    filters: &HashMap<String, Value>,
) -> Option<crate::storage::filter_optimizer::FilterGroup> {
    use crate::storage::filter_optimizer::{FilterCondition, FilterGroup};

    let mut conditions = Vec::new();
    for (field, value) in filters {
        // 支持 $gt/$gte/$lt/$lte 运算符对象（$between 不提取，见函数注释）
        if let Value::Object(obj) = value {
            if let Some(v) = obj.get("$gt").and_then(value_to_column_value) {
                conditions.push(FilterCondition::Gt {
                    field: field.clone(),
                    value: v,
                });
            }
            if let Some(v) = obj.get("$gte").and_then(value_to_column_value) {
                conditions.push(FilterCondition::Gte {
                    field: field.clone(),
                    value: v,
                });
            }
            if let Some(v) = obj.get("$lt").and_then(value_to_column_value) {
                conditions.push(FilterCondition::Lt {
                    field: field.clone(),
                    value: v,
                });
            }
            if let Some(v) = obj.get("$lte").and_then(value_to_column_value) {
                conditions.push(FilterCondition::Lte {
                    field: field.clone(),
                    value: v,
                });
            }
            continue;
        }
        // 裸标量值 → 等值条件
        if let Some(cv) = value_to_column_value(value) {
            conditions.push(FilterCondition::Eq {
                field: field.clone(),
                value: cv,
            });
        }
    }

    if conditions.is_empty() {
        return None;
    }
    Some(FilterGroup { conditions })
}

/// 将 serde_json::Value 转为 ColumnValue（仅数值/字符串类型）。
fn value_to_column_value(v: &Value) -> Option<crate::storage::columnar_store::ColumnValue> {
    use crate::storage::columnar_store::ColumnValue;
    match v {
        Value::Number(n) => n.as_f64().map(ColumnValue::F64),
        Value::String(s) => Some(ColumnValue::Str(s.clone())),
        Value::Bool(b) => Some(ColumnValue::Bool(*b)),
        _ => None,
    }
}

#[cfg(test)]
mod filter_optimizer_wiring_tests {
    use super::*;
    use crate::storage::pks_backend::SealedRegionMeta;

    #[test]
    fn dsqp_filters_to_filter_group_extracts_range() {
        let mut filters = HashMap::new();
        filters.insert("age".to_string(), serde_json::json!({"$gt": 25}));
        let group = dsqp_filters_to_filter_group(&filters).expect("应提取出条件");
        assert_eq!(group.conditions.len(), 1);
        assert!(group.conditions[0].is_range());
    }

    #[test]
    fn dsqp_filters_to_filter_group_extracts_equality() {
        let mut filters = HashMap::new();
        filters.insert("name".to_string(), serde_json::json!("Alice"));
        let group = dsqp_filters_to_filter_group(&filters).expect("应提取出条件");
        assert_eq!(group.conditions.len(), 1);
        assert!(group.conditions[0].is_equality());
    }

    #[test]
    fn dsqp_filters_to_filter_group_returns_none_for_unsupported() {
        let mut filters = HashMap::new();
        filters.insert("data".to_string(), serde_json::json!([1, 2, 3]));
        assert!(dsqp_filters_to_filter_group(&filters).is_none());
    }

    #[test]
    fn build_region_filter_context_maps_field_ranges() {
        let mut field_ranges = HashMap::new();
        field_ranges.insert("age".to_string(), (Some(10.0), Some(50.0)));
        let sealed = vec![SealedRegionMeta {
            region_id: 0,
            field_ranges,
        }];
        let ctx = build_region_filter_context(&sealed);
        assert_eq!(ctx.num_blocks, 1);
        let zm = ctx.block_metas[0]
            .zone_maps
            .get("age")
            .expect("age zone map 应存在");
        assert!((zm.min.as_f64().unwrap_or(f64::NAN) - 10.0).abs() < f64::EPSILON);
        assert!((zm.max.as_f64().unwrap_or(f64::NAN) - 50.0).abs() < f64::EPSILON);
    }

    /// 端到端：sealed regions + DSQP 过滤 → FilterOptimizer 裁剪
    #[test]
    fn end_to_end_dsqp_filter_prunes_regions() {
        // 两个 region: age ∈ [10,30] 和 age ∈ [40,60]
        let mut r0 = HashMap::new();
        r0.insert("age".to_string(), (Some(10.0), Some(30.0)));
        let mut r1 = HashMap::new();
        r1.insert("age".to_string(), (Some(40.0), Some(60.0)));
        let sealed = vec![
            SealedRegionMeta {
                region_id: 0,
                field_ranges: r0,
            },
            SealedRegionMeta {
                region_id: 5,
                field_ranges: r1,
            },
        ];

        let ctx = build_region_filter_context(&sealed);
        let mut filters = HashMap::new();
        filters.insert("age".to_string(), serde_json::json!({"$gt": 35}));
        let group = dsqp_filters_to_filter_group(&filters).expect("应提取出范围条件");

        let mut optimizer = crate::storage::filter_optimizer::FilterOptimizer::new();
        let (candidates, stats) = optimizer.filter(&group, &ctx);
        assert_eq!(stats.total_blocks, 2);
        // age>35 应裁剪掉 region 0 (age<=30)，只保留 region 5
        assert_eq!(candidates.len(), 1);
        // 候选索引 1 对应 sealed[1].region_id = 5
        assert_eq!(sealed[candidates[0]].region_id, 5);
    }
}

#[cfg(test)]
mod select_route_tests {
    use crate::protocol::operation::DsqpOperation;
    use crate::protocol::{DsqpRequest, OrderBy, Pagination, SortDirection};
    use crate::DsqpExecutor;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use serde_json::{json, Value};
    use std::collections::HashMap;
    use std::sync::Arc;

    fn executor() -> DsqpExecutor {
        let storage = Arc::new(
            pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
        );
        let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
            crate::auth::rbac::RbacAuthorizer::new(Arc::new(
                crate::auth::rbac::RoleRegistry::default(),
            )),
        ));
        let entity = EntityDef {
            table_name: "sel".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
            ],
            ..Default::default()
        };
        e.entity_graph.insert("sel".into(), entity.clone());
        let _ = e.storage.create_table(&entity);
        for i in 1..=5i64 {
            let _ = e.storage.replace_binary(
                "sel",
                i,
                &[
                    pks_common::value::CompactValue::I64(i),
                    pks_common::value::CompactValue::I64(i * 10),
                ],
            );
        }
        e
    }

    fn sel_req(filters: HashMap<String, Value>, pagination: Option<Pagination>, order_by: Vec<OrderBy>) -> DsqpRequest {
        DsqpRequest {
            operation: DsqpOperation::Select,
            table: "sel".into(),
            via: HashMap::new(),
            data: json!({}),
            filters,
            pagination,
            order_by,
            ..Default::default()
        }
    }

    fn as_admin<F, T>(e: &DsqpExecutor, f: F) -> T
    where
        F: FnOnce(&DsqpExecutor) -> T,
    {
        crate::auth::principal_context::scope_with_auth_sync(
            Some(crate::auth::Principal::super_admin("root")),
            None,
            || f(e),
        )
    }

    fn ids(resp: &crate::protocol::DsqpResponse) -> Vec<i64> {
        resp.data
            .iter()
            .filter_map(|r| r.get("id").and_then(|v| v.as_i64()))
            .collect()
    }

    #[test]
    fn full_scan_returns_all() {
        let e = executor();
        as_admin(&e, |e| {
            let resp = e.execute(&sel_req(HashMap::new(), None, vec![])).expect("全表");
            assert_eq!(resp.total, Some(5));
        })
    }

    #[test]
    fn pk_point_lookup_short_circuit() {
        // P0 主键点查短路
        let e = executor();
        as_admin(&e, |e| {
            let resp = e
                .execute(&sel_req(HashMap::from([("id".to_string(), json!(3))]), None, vec![]))
                .expect("点查");
            assert_eq!(resp.total, Some(1));
            assert_eq!(ids(&resp), vec![3]);
        })
    }

    #[test]
    fn range_filter_with_operators() {
        let e = executor();
        as_admin(&e, |e| {
            let resp = e
                .execute(&sel_req(
                    HashMap::from([("v".to_string(), json!({"$gte": 30, "$lt": 50}))]),
                    None,
                    vec![],
                ))
                .expect("范围查");
            assert_eq!(ids(&resp), vec![3, 4], "v∈[30,50)");
        })
    }

    #[test]
    fn pagination_limit_offset() {
        let e = executor();
        as_admin(&e, |e| {
            let resp = e
                .execute(&sel_req(
                    HashMap::new(),
                    Some(Pagination { limit: 2, offset: 2 }),
                    vec![OrderBy { field: "id".into(), direction: SortDirection::Asc, nulls_first: None }],
                ))
                .expect("分页");
            // id 升序 offset=2 limit=2 → 3,4（total 仍是全量 5）
            assert_eq!(resp.data.len(), 2);
            let mut got = ids(&resp);
            got.sort_unstable();
            assert_eq!(got, vec![3, 4]);
        })
    }

    #[test]
    fn order_by_desc_full() {
        let e = executor();
        as_admin(&e, |e| {
            let resp = e
                .execute(&sel_req(
                    HashMap::new(),
                    None,
                    vec![OrderBy { field: "id".into(), direction: SortDirection::Desc, nulls_first: None }],
                ))
                .expect("降序");
            assert_eq!(ids(&resp), vec![5, 4, 3, 2, 1]);
        })
    }

    #[test]
    fn projection_fields_subset() {
        let e = executor();
        as_admin(&e, |e| {
            let mut r = sel_req(HashMap::new(), None, vec![]);
            r.fields = HashMap::from([("sel".to_string(), vec!["id".to_string()])]);
            let resp = e.execute(&r).expect("投影");
            assert!(!resp.data.is_empty());
            // 只投影 id：行不含 v
            assert!(resp.data.iter().all(|row| !row.contains_key("v")), "v 被裁剪");
        })
    }

    #[test]
    fn ne_operator_excludes() {
        let e = executor();
        as_admin(&e, |e| {
            let resp = e
                .execute(&sel_req(
                    HashMap::from([("id".to_string(), json!({"$ne": 3}))]),
                    None,
                    vec![],
                ))
                .expect("$ne");
            assert_eq!(ids(&resp).len(), 4, "排除 id=3");
        })
    }
}

// ═══════════════════════════════════════════════════════════════════════
// 深面补测批（plan41 五大洼地收敛轮，2026-09-17）：distinct/多字段排序/
// 分页回显契约/$in/PK 短路二次校验。断言按产品现行行为锁定。
// ═══════════════════════════════════════════════════════════════════════
#[cfg(test)]
mod select_deep_tests {
    use crate::protocol::{DsqpOperation, DsqpRequest, OrderBy, Pagination, SortDirection};
    use crate::DsqpExecutor;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use serde_json::{json, Value};
    use std::collections::HashMap;
    use std::sync::Arc;

    /// 两表 harness：dup（重复值面，distinct 用）+ sel（标准 5 行面）
    fn executor_with_dup() -> DsqpExecutor {
        let storage = Arc::new(
            pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
        );
        let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
            crate::auth::rbac::RbacAuthorizer::new(Arc::new(
                crate::auth::rbac::RoleRegistry::default(),
            )),
        ));
        let entity = EntityDef {
            table_name: "dup".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "grp".into(), field_type: FieldType::String, ..Default::default() },
            ],
            ..Default::default()
        };
        e.entity_graph.insert("dup".into(), entity.clone());
        let _ = e.storage.create_table(&entity);
        // grp 值 a,b,a,c,b → distinct grp = 3 行
        for (i, g) in [(1i64, "a"), (2, "b"), (3, "a"), (4, "c"), (5, "b")] {
            let _ = e.storage.replace_binary(
                "dup",
                i,
                &[
                    pks_common::value::CompactValue::I64(i),
                    pks_common::value::CompactValue::SmallStr(
                        pks_common::value::SmallStr::new(g).unwrap(),
                    ),
                ],
            );
        }
        e
    }

    fn dup_req() -> DsqpRequest {
        DsqpRequest {
            operation: DsqpOperation::Select,
            table: "dup".into(),
            via: HashMap::new(),
            data: json!({}),
            ..Default::default()
        }
    }

    fn as_admin<F, T>(e: &DsqpExecutor, f: F) -> T
    where
        F: FnOnce(&DsqpExecutor) -> T,
    {
        crate::auth::principal_context::scope_with_auth_sync(
            Some(crate::auth::Principal::super_admin("root")),
            None,
            || f(e),
        )
    }

    #[test]
    fn distinct_dedups_before_pagination() {
        let e = executor_with_dup();
        as_admin(&e, |e| {
            let mut r = dup_req();
            r.distinct = true;
            r.fields = HashMap::from([("dup".to_string(), vec!["grp".to_string()])]);
            let resp = e.execute(&r).expect("distinct");
            // grp 投影后 a,b,a,c,b → 3 行；total 也是去重后计数（distinct 后
            // 分页前记录——A69 契约）
            assert_eq!(resp.data.len(), 3);
            assert_eq!(resp.total, Some(3), "total = 去重后行数");
            let mut grps: Vec<String> = resp
                .data
                .iter()
                .filter_map(|row| row.get("grp").and_then(|v| v.as_str().map(String::from)))
                .collect();
            grps.sort();
            assert_eq!(grps, vec!["a", "b", "c"]);
        })
    }

    #[test]
    fn distinct_off_keeps_duplicates() {
        let e = executor_with_dup();
        as_admin(&e, |e| {
            let mut r = dup_req();
            r.fields = HashMap::from([("dup".to_string(), vec!["grp".to_string()])]);
            let resp = e.execute(&r).expect("no distinct");
            assert_eq!(resp.data.len(), 5, "不去重全保留");
        })
    }

    #[test]
    fn pagination_echoes_page_and_page_size() {
        // ADR-010 分页回显契约：显式分页时 page/page_size 必回填
        let e = executor_with_dup();
        as_admin(&e, |e| {
            let mut r = dup_req();
            r.pagination = Some(Pagination { limit: 2, offset: 2 });
            r.order_by = vec![OrderBy { field: "id".into(), direction: SortDirection::Asc, nulls_first: None }];
            let resp = e.execute(&r).expect("分页回显");
            assert_eq!(resp.data.len(), 2);
            assert_eq!(resp.page_size, Some(2), "page_size 回显");
            assert_eq!(resp.page, Some(2), "offset=2/limit=2 → page 2");
            assert_eq!(resp.total, Some(5), "total 仍是全量");
        })
    }

    #[test]
    fn no_pagination_no_echo_fields() {
        // 无显式分页：page/page_size 不回填（默认 None——不撒谎）
        let e = executor_with_dup();
        as_admin(&e, |e| {
            let resp = e.execute(&dup_req()).expect("无分页");
            assert_eq!(resp.page, None);
            assert_eq!(resp.page_size, None);
        })
    }

    #[test]
    fn multi_key_sort_secondary_field() {
        // grp asc + id desc：a 组内 id 降序（3,1），b 组（5,2），c 组（4）
        let e = executor_with_dup();
        as_admin(&e, |e| {
            let mut r = dup_req();
            r.order_by = vec![
                OrderBy { field: "grp".into(), direction: SortDirection::Asc, nulls_first: None },
                OrderBy { field: "id".into(), direction: SortDirection::Desc, nulls_first: None },
            ];
            let resp = e.execute(&r).expect("多键排序");
            let ids: Vec<i64> = resp
                .data
                .iter()
                .filter_map(|row| row.get("id").and_then(|v| v.as_i64()))
                .collect();
            assert_eq!(ids, vec![3, 1, 5, 2, 4], "grp asc 主序 + id desc 次序");
        })
    }

    #[test]
    fn in_operator_membership() {
        let e = executor_with_dup();
        as_admin(&e, |e| {
            let mut r = dup_req();
            r.filters = HashMap::from([(
                "grp".to_string(),
                json!({"$in": ["a", "c"]}),
            )]);
            let resp = e.execute(&r).expect("$in");
            let mut ids: Vec<i64> = resp
                .data
                .iter()
                .filter_map(|row| row.get("id").and_then(|v| v.as_i64()))
                .collect();
            ids.sort_unstable();
            assert_eq!(ids, vec![1, 3, 4], "$in a,c 命中三行");
        })
    }

    #[test]
    fn pk_short_circuit_rechecks_non_pk_filters() {
        // 安全修复回归锚：PK 点查命中后非 PK 过滤条件必须二次校验——
        // {"id":3, "grp":{"$ne":"a"}} 中 id=3 的行 grp="a"，$ne 不满足 → 空集
        let e = executor_with_dup();
        as_admin(&e, |e| {
            let mut r = dup_req();
            r.filters = HashMap::from([
                ("id".to_string(), json!(3)),
                ("grp".to_string(), json!({"$ne": "a"})),
            ]);
            let resp = e.execute(&r).expect("短路+复核");
            assert_eq!(resp.data.len(), 0, "PK 命中但 grp=$ne a 不满足 → 拒绝该行");
            assert_eq!(resp.total, Some(0));
        })
    }

    #[test]
    fn pk_short_circuit_allows_matching_non_pk_filters() {
        // 对照面：id=3 + grp=$ne "b"（grp 实为 a，满足）→ 命中
        let e = executor_with_dup();
        as_admin(&e, |e| {
            let mut r = dup_req();
            r.filters = HashMap::from([
                ("id".to_string(), json!(3)),
                ("grp".to_string(), json!({"$ne": "b"})),
            ]);
            let resp = e.execute(&r).expect("短路通过");
            assert_eq!(resp.data.len(), 1);
            assert_eq!(
                resp.data[0].get("id").and_then(|v| v.as_i64()),
                Some(3)
            );
        })
    }
}

// plan41.1 P0 批次L：事务内读融合 read-your-writes + 读钩子三挂载点 + insert 协议臂
#[cfg(test)]
#[path = "select_insert_cov_tests.rs"]
mod select_insert_cov_tests;

// plan41.1 P0 批次O：复合/JOIN 路径 on_result + 重复主键
#[cfg(test)]
#[path = "select_hooks_cov_tests.rs"]
mod select_hooks_cov_tests;

// plan51 P0：Arrow 列式直通测试（裸全表 select + arrow 出口）
#[cfg(all(test, feature = "payload_formats"))]
#[path = "select_arrow_passthrough_tests.rs"]
mod select_arrow_passthrough_tests;

#[cfg(all(test, feature = "payload_formats"))]
#[path = "p0_passthrough_bench_tests.rs"]
mod p0_passthrough_bench_tests;
