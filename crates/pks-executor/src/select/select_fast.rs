use super::*;
impl DsqpExecutor {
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
    pub(crate) fn try_arrow_passthrough(&self, req: &DsqpRequest) -> Option<DsqpResponse> {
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
        let chunks = self.storage.scan_columns(&req.table, &[]).ok()?;
        // None = 组装层降级（Compact 尾块/混型/空 chunk），走原路径
        let b64 = crate::arrow_util::chunks_to_arrow_b64(chunks, &entity).ok()??;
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
    pub(crate) fn post_process_select(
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
                    statement: req.query_description(),
                    tables: vec![req.table.clone()],
                    principal_id: crate::auth::principal_context::current().map(|p| p.id.clone()),
                    column_source_map: self.column_source_map(req),
                };
                registry.run_on_result(&qctx, &mut resp.data);
            }
        resp
    }

    /// K13: 128-bit 哈希去重（两组独立 u64 → 碰撞概率 ≈ 2^-128），消除每行
    /// format! + Vec<String> + join 的 String 分配。哈希内容与旧 "k=v,..." 字符串键
    /// 完全一致（按 key 排序、'=' 与 ',' 分隔），保留完全相同的去重语义；HashSet
    /// 只存 16 字节而非变长 String。
    pub(crate) fn dedup_128bit(data: &mut Vec<HashMap<String, Value>>) {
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
}
