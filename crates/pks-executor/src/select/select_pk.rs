use super::*;
impl DsqpExecutor {
    /// 尝试主键点查短路
    ///
    /// 安全修复：主键点查命中后，必须用全部过滤器做二次校验。
    /// 原先找到 PK 行后直接返回，跳过了非 PK 过滤条件，
    /// 导致 `{"id": 1, "secret": {"$ne": "public"}}` 错误返回
    /// id=1 的行（即使 secret 不满足 $ne 条件）。
    ///
    /// OCC 工作集：显式事务先查 pending 写入（read-your-writes），
    /// 再查 snapshot（repeatable read），最后才查存储。
    pub(crate) fn try_pk_short_circuit(&self, req: &DsqpRequest) -> PksResult<Option<DsqpResponse>> {
        let filters = self.extract_table_filters(&req.filters, &req.table)?;

        // OCC 工作集：显式事务先查 pending → snapshot
        if let Some(txn_id) = req.transaction_id()
            && let Some(key) = self.extract_pk_key(&req.table, &filters)
            && let Some(resp) = self.workspace_pk_resolve(txn_id, &req.table, key, req, &filters)?
        {
            return Ok(Some(resp));
        }

        if let Some(row) = self.try_pk_lookup_projected(&req.table, &filters, req)? {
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
                        statement: req.query_description(),
                        tables: vec![req.table.clone()],
                        principal_id: crate::auth::principal_context::current().map(|p| p.id.clone()),
                        column_source_map: self.column_source_map(req),
                    };
                    registry.run_on_result(&qctx, &mut resp.data)?;
                }
            return Ok(Some(resp));
        }
        Ok(None)
    }

    /// 主键点查：通过 entity 主键定义直接 O(1) 查找
    /// 复用于 select 短路和 upsert 存在性检查
    ///
    /// 🔴 复合条件短路修复（2026-10-09，视图 DML WHERE 合并实锤）：filters
    /// 含 PK 等值即 O(1) 直查，**但其余条件（如 `grp=1 AND id=4` 的 grp=1）
    /// 此前被丢弃**——UPDATE/DELETE/SELECT 的 scan 短路会把行集外的行错误
    /// 命中（视图行集越权改写、复合 WHERE 丢条件）。修：点查命中后用完整
    /// filters 复核（row_matches），不满足视为未命中 → 调用方回退
    /// scan_filtered 全过滤。纯 PK 等值（绝大多数负载）复核恒过，零行为
    /// 变化；复合条件只多付一次行内求值。
    pub(crate) fn try_pk_lookup(
        &self,
        table: &str,
        filters: &HashMap<String, Value>,
    ) -> PksResult<Option<std::sync::Arc<Row>>> {
        if let Some(entity) = self.get_entity(table)
            && let Some(pk) = entity.primary_key()
            && let Some(pk_val) = filters.get(&pk.name)
            && let Some(key) = json_probe_as_i64(pk_val)
        {
            // 复合条件复核：PK 之外的顶层条件不止一条时，命中行还须全过滤通过
            let extra_conditions = filters
                .iter()
                .filter(|(k, _)| k.as_str() != pk.name)
                .count();
            if let Some(row) = self.storage.get(table, key)?
                && extra_conditions > 0
            {
                if Self::row_matches(&row, filters) {
                    return Ok(Some(row));
                }
                return Ok(None); // PK 命中但其余条件不满足 = 无匹配（不回退 scan：
                                 // PK 等值已唯一定位行，scan_filtered 也只会得到同一行再过滤掉）
            }
            return self.storage.get(table, key);
        }
        Ok(None)
    }

    /// 主键点查（投影窄化，plan ②，2026-10-07）：SELECT 主键短路的窄化读版本。
    ///
    /// 当「投影列 ∪ 过滤引用列」是 schema 列的真子集时，走 `storage.get_projected`
    /// 只物化所需列（冷区列存块级只读这些列）；否则退回整行 `get`（与 `try_pk_lookup`
    /// 完全一致，覆盖 SELECT *、复合过滤、投影列覆盖全列等情形）。
    ///
    /// 安全边界：复合过滤（$or/$and/...）引用的列不在顶层 keys 枚举内，无法保证全收集，
    /// 故含复合过滤时直接整行 get，绝不为窄化而漏列。
    pub(crate) fn try_pk_lookup_projected(
        &self,
        table: &str,
        filters: &HashMap<String, Value>,
        req: &DsqpRequest,
    ) -> PksResult<Option<std::sync::Arc<Row>>> {
        if let Some(entity) = self.get_entity(table)
            && let Some(pk) = entity.primary_key()
            && let Some(pk_val) = filters.get(&pk.name)
            && let Some(key) = json_probe_as_i64(pk_val)
        {
            // 显式投影列（SELECT 列表）；无投影（SELECT *）为 None。
            // ★ 只有显式投影才允许窄化：SELECT * 需要全部列，绝不能窄化到
            // PK 列（否则 row_to_json 按 Row 自身 field_names 输出会丢列——
            // 这是 plan ② 初版踩中的致命回归）。
            let projection = req.fields.get(table).filter(|f| !f.is_empty());
            if let Some(proj) = projection {
                let mut needed: Vec<String> = proj.iter().cloned().collect();
                // 过滤引用列（含 RLS/owner 注入列）：二次过滤必须可见，纳入所需集。
                for k in filters.keys() {
                    if !k.starts_with('$') && !needed.iter().any(|n| n == k) {
                        needed.push(k.clone());
                    }
                }
                let has_compound = filters
                    .keys()
                    .any(|k| matches!(k.as_str(), "$or" | "$and" | "$not" | "$nor"));
                let schema_cols: Vec<&String> = entity.fields.iter().map(|f| &f.name).collect();
                let can_narrow = !has_compound
                    && needed
                        .iter()
                        .all(|n| schema_cols.iter().any(|c| c.as_str() == n.as_str()))
                    && needed.len() < schema_cols.len();
                if can_narrow {
                    return self.storage.get_projected(table, key, &needed);
                }
            }
            return self.storage.get(table, key);
        }
        Ok(None)
    }

    /// 从过滤条件中提取主键 i64 值（若存在）。
    pub(crate) fn extract_pk_key(&self, table: &str, filters: &HashMap<String, Value>) -> Option<i64> {
        let entity = self.get_entity(table)?;
        let pk = entity.primary_key()?;
        let pk_val = filters.get(&pk.name)?;
        json_probe_as_i64(pk_val)
    }

    /// 主键点查的工作集解析：pending → snapshot → 存储读取后建快照。
    ///
    /// 返回 `Some(resp)` 表示工作集已解析（命中或确认缺失），`None` 表示需要回退到
    /// 存储点查路径（如该 key 不在工作集中且未全表扫描）。
    pub(crate) fn workspace_pk_resolve(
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
                    crate::write_buffer::PendingWrite::Delete { .. } => ResolveResult::Deleted,
                    crate::write_buffer::PendingWrite::Insert { values, .. } => {
                        let row = self.build_row_from_values(table, key, values.clone());
                        ResolveResult::Rows(filter_rows(vec![row], filters))
                    }
                    // F7'（wire_compare 2026-10-07 v4）：Update 的 pending 只存
                    // delta（SET 的字段），未修改列（含 PK）不在 values 里——
                    // 直接 build_row_from_values 会把缺列填 Null，`WHERE id = N`
                    // 过滤恒 miss（事务内读己写 SELECT 0 行，psycopg2/psql 实证）。
                    // 必须与存储旧行 PATCH 合并（put_mode 语义在 flush 侧处理，
                    // 读侧一律按 patch 合并展示——读面语义）。
                    crate::write_buffer::PendingWrite::Update { values, .. } => {
                        let base = self
                            .storage
                            .get(table, key)
                            .ok()
                            .flatten()
                            .map(|r| (*r).clone());
                        let row = match base {
                            Some(mut old) => {
                                Self::merge_values_into_row(&mut old, values);
                                old
                            }
                            None => self.build_row_from_values(table, key, values.clone()),
                        };
                        ResolveResult::Rows(filter_rows(vec![row], filters))
                    }
                }
            } else if let Some(snap) = tw.snapshot.get(&key) {
                // 2. snapshot（repeatable read）
                match snap {
                    Some(row) => ResolveResult::Rows(filter_rows(vec![(**row).clone()], filters)),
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
    pub(crate) fn workspace_pk_from_storage(
        &self,
        txn_id: &str,
        table: &str,
        key: i64,
        req: &DsqpRequest,
        filters: &HashMap<String, Value>,
    ) -> PksResult<Option<DsqpResponse>> {
        // plan53 §2.1：采样先于存储读（时序硬约束，见 note_table_read 文档）
        self.note_table_read(txn_id, table);
        let row_opt = self.storage.get(table, key)?;
        // 建快照（首次读固定行内容；plan53 §2.1 Arc 零拷贝——同一行句柄
        // 直接入快照，不再深拷贝整行）
        let mut ws_guard = self.txn_workspace.lock();
        let ws = ws_guard.entry(txn_id.to_string()).or_default();
        let tw = ws.table_mut(table);
        tw.snapshot.insert(key, row_opt.clone());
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
    pub(crate) fn merge_workspace_rows(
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
                    .or_insert_with(|| Some(std::sync::Arc::new(row.clone())));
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
                crate::write_buffer::PendingWrite::Delete { .. } => {
                    storage_rows.retain(|r| r.key != *key);
                }
                crate::write_buffer::PendingWrite::Update { values, .. } => {
                    // P2x 修复（read-your-writes 失真）：原实现原位替换后不重查
                    // 过滤条件——行更新后已不匹配 WHERE（如 status 从 A 改 B）仍
                    // 留在结果里，而下方"补入"分支有 row_matches 检查（同函数不
                    // 对称）。替换后重查：不再匹配则从结果移除，语义与补入分支
                    // 对齐；替换/移除后 key 不在结果里时走下方补入分支亦安全
                    // （其 row_matches 会再次把关）。
                    //
                    // F7'（wire_compare 2026-10-07 v4）：Update pending 只存 delta，
                    // build_row_from_values 会把未修改列（含 WHERE 引用列）填 Null
                    // → row_matches 恒 miss（事务内读己写 SELECT 丢行）。与补入
                    // 分支同款：存储行 / snapshot 行为 base 做 PATCH 合并。
                    if let Some(pos) = storage_rows.iter().position(|r| r.key == *key) {
                        let mut new_row = storage_rows[pos].clone();
                        Self::merge_values_into_row(&mut new_row, values);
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
                        let mut merged = (**snap_row).clone();
                        Self::merge_values_into_row(&mut merged, values);
                        if Self::row_matches(&merged, filters) {
                            storage_rows.push(merged);
                        }
                    }
                }
                crate::write_buffer::PendingWrite::Insert { values, .. } => {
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
    ///
    /// AI 原生：抽取 `$vector` 等系统列进 `system_values`（随行耐久通道），且从
    /// schema `field_names` 中剔除系统列，避免其污染位置数组 / SELECT。
    pub(crate) fn build_row_from_values(&self, table: &str, key: i64, values: HashMap<String, Value>) -> Row {
        let system_values = pks_common::value::extract_system_columns(&values);
        let field_names: Vec<String> = self
            .get_entity(table)
            .map(|e| e.fields.iter().map(|f| f.name.clone()).collect())
            .unwrap_or_else(|| {
                values
                    .keys()
                    .filter(|k| !pks_common::value::is_vector_system_column(k))
                    .cloned()
                    .collect()
            });
        let compact_values =
            crate::storage::pks_backend::utils::values_to_compact(&values, &field_names);
        Row{
            key,
            field_names: std::sync::Arc::new(field_names),
            values: smallvec::SmallVec::from_vec(compact_values),
            system_values,
}
    }

    /// 将 pending Update 值合并到已有 Row（PATCH 语义：只覆盖提供的字段）。
    ///
    /// AI 原生：系统列（`$vector` 等）合并进 `system_values` 通道（不进位置数组）；
    /// 若更新值为 JSON null 则移除该系统列（允许 UPDATE 删除向量）。
    pub(crate) fn merge_values_into_row(row: &mut Row, values: &HashMap<String, Value>) {
        // 系统列先抽出合并，避免落入位置数组 PATCH 循环
        let incoming_sys = pks_common::value::extract_system_columns(values);
        for (k, v) in incoming_sys {
            row.system_values.insert(k, v);
        }
        for (name, val) in values {
            if pks_common::value::is_vector_system_column(name) {
                // 显式置 null → 删除该系统列（撤销向量）
                if *val == Value::Null {
                    row.system_values.remove(name);
                }
                continue;
            }
            // position 命中后 get_mut 防御性访问，pos 越界（field_names/values 长度不一致）时跳过
            if let Some(pos) = row.field_names.iter().position(|n| n == name)
                && let Some(slot) = row.values.get_mut(pos)
            {
                *slot = CompactValue::from_json_value(val.clone());
            }
        }
    }

    /// 行是否匹配过滤条件（用于 pending 行补入前的校验）。
    pub(crate) fn row_matches(row: &Row, filters: &HashMap<String, Value>) -> bool {
        if filters.is_empty() {
            return true;
        }
        let filtered = filter_rows(vec![row.clone()], filters);
        !filtered.is_empty()
    }
}

/// JSON 探针 → i64（F14，wire_compare 2026-10-07）：数值直取；**数字字符串
/// 解析后取用**——pgwire 文本参数代换产物是 `'4321'`（带引号 SQL 字面量 →
/// JSON String "4321"），PK 短路的 `as_i64()` 对其返回 None → 回退
/// scan_filtered 全表逐行，实测点查 10.9ms vs 裸值 0.26ms（40x 慢路径）。
/// 与 eq_json 的数值列 vs 字符串探针分支（pks-common value.rs）同源语义。
fn json_probe_as_i64(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.parse::<i64>().ok(),
        _ => None,
    }
}
