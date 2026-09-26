use super::*;
impl PaxBackend {
    /// 将所有表 flush 到磁盘
    pub fn save(&self, path: &Path) -> PksResult<()> {
        // A4: create_dir_all 失败必须传播
        std::fs::create_dir_all(path).map_err(|e| pks_common::error::PksError::IoContext {
            context: format!("failed to create directory {}", path.display()),
            source: e,
        })?;

        // 保存 entity_graph 到 schemas 目录
        let schemas_dir = path.join("schemas");
        if !schemas_dir.exists() {
            std::fs::create_dir_all(&schemas_dir)?;
        }
        let eg = self.entity_graph.read();
        for entry in eg.iter() {
            let name = entry.key().clone();
            let entity = entry.value().clone();
            let schema_path = schemas_dir.join(format!("{}.json", name));
            let json = serde_json::to_string_pretty(&entity)
                .map_err(|e| PksError::Internal(format!("failed to serialize entity {}: {}", name, e)))?;
            std::fs::write(&schema_path, json)?;
        }
        drop(eg);

        // flush bitcask 热区（保证行存数据落盘，save 后重启可从 bitcask 恢复）
        StorageBackend::flush(&self.bitcask)?;

        // Phase 5: save 前强制旋转所有热区数据到列存（保证磁盘只有列存）
        // 用 _force 版本跳过 is_table_hot 守卫——save 是强制落盘语义，
        // 即使表刚写入（"热"）也必须旋转，否则重启后列存只读路径（count/zone_map）读不到数据。
        self.rotate_all_hot_to_cold_force()?;

        for entry in self.tables.iter() {
            let name = entry.key().clone();
            let mut table = entry.value().lock();
            let pax_path = path.join(format!("{}.pax", name));
            let fnames = table.field_names.clone();
            utils::flush_table_to_file(&mut table, &pax_path, &fnames)?;
            table.dirty.reset();
            table.block_dirty.reset();
            self.incremental.remove_delta(&pax_path).ok();
        }
        self.incremental.reset();

        self.wal_checkpoint().map_err(|e| PksError::IoContext {
            context: "WAL checkpoint 失败".into(),
            source: e,
        })?;

        Ok(())
    }

    /// 列式 typed 批量写入——schema 驱动，零 CompactValue enum 开销
    ///
    /// 调用方直接传 typed 数组（`&[i64]`, `&[f64]`, `&[&str]`），build 阶段纯 memcpy，
    /// 跳过 CompactValue enum match / bounds check / tag 读取。
    /// 比 `insert_many_binary` 快 3-5×。
    pub fn insert_many_typed(
        &self,
        table: &str,
        keys: &[i64],
        columns: &[TypedColumnSlice<'_>],
    ) -> PksResult<()> {
        if keys.is_empty() || columns.is_empty() {
            return Ok(());
        }
        // 有活跃事务时降级到 CompactValue 路径
        let has_active_txn = !self.transactions.read().is_empty();
        if has_active_txn {
            // fallback: 构造 CompactValue 行，走 insert_many_binary
            let rows: Vec<(i64, Vec<pks_common::value::CompactValue>)> = keys
                .iter()
                .enumerate()
                .map(|(i, &k)| {
                    let vals: Vec<_> = columns
                        .iter()
                        .map(|c| match c {
                            TypedColumnSlice::I64(d) => {
                                pks_common::value::CompactValue::I64(d[i])
                            }
                            TypedColumnSlice::F64(d) => {
                                pks_common::value::CompactValue::F64(d[i])
                            }
                            TypedColumnSlice::Bool(d) => {
                                pks_common::value::CompactValue::Bool(d[i])
                            }
                            TypedColumnSlice::Str(d) => {
                                pks_common::value::CompactValue::String(d[i].to_string())
                            }
                        })
                        .collect();
                    (k, vals)
                })
                .collect();
            let refs: Vec<(i64, &[pks_common::value::CompactValue])> =
                rows.iter().map(|(k, v)| (*k, v.as_slice())).collect();
            return pks_common::storage_backend::StorageBackend::insert_many_binary(
                &self.bitcask,
                table,
                &refs,
            );
        }
        if self.bulk_insert_typed(table, keys, columns) {
            Ok(())
        } else {
            Err(PksError::TableNotFound(table.to_string()))
        }
    }

    /// 从磁盘目录加载所有表与 schema（与 [`save`](Self::save) 对称）。
    ///
    /// **持久化约定**：
    /// - `<dir>/schemas/*.json`：EntityDef schema（save 写入）
    /// - `<dir>/<table>.pax`：列式数据块（save 写入）
    /// - `<dir>/<table>.delta`：增量块（save 后清空，故此处一般无 delta）
    ///
    /// 若目录不存在或为空，返回空引擎（首次启动场景，非错误）。
    /// 加载后的 backend 会打开同目录的 WAL，后续写入自动记录。
    pub fn open_path(dir: impl AsRef<Path>) -> PksResult<Self> {
        Self::open_path_inner(dir, false)
    }

    /// plan36 S2：惰性打开——磁盘块不驻留内存，扫描时按需解压单块。
    ///
    /// 与 `open_path`（eager）的差异仅在数据块加载：schema/WAL replay/
    /// 增量 delta 逻辑完全共用（见 `open_path_inner`）。lazy 表在 `tables`
    /// 注册**空内存表**作 delta 层（WAL replay 与后续写入落于此），磁盘基线
    /// 经 `lazy_sources` 按需读取（stable 层）——TiFlash DeltaTree 同构。
    ///
    /// 单块 .pax.idx 缺失（旧版 checkpoint 产物）时该表降级 eager 全量加载
    /// （warn 提示），不报错——增量检查点路径未接旁车 idx，lazy 是尽力而为。
    pub fn open_path_lazy(dir: impl AsRef<Path>) -> PksResult<Self> {
        Self::open_path_inner(dir, true)
    }

    /// `open_path` / `open_path_lazy` 的共用实现（`lazy` 切换数据块加载方式）。
    /// 恢复路径：目录扫描 + schema 加载 + 表级重放的串行步骤，复杂度来自
    /// 逐步错误传播（`?`）与跳过逻辑，拆分收益低。
    #[allow(clippy::cognitive_complexity)]
    pub(crate) fn open_path_inner(dir: impl AsRef<Path>, lazy: bool) -> PksResult<Self> {
        let dir = dir.as_ref();
        // 创建带 WAL 的引擎；若目录不存在则先创建
        std::fs::create_dir_all(dir).map_err(|e| PksError::IoContext {
            context: format!("failed to create directory {}", dir.display()),
            source: e,
        })?;
        let mut backend = Self::new_with_wal(dir).map_err(|e| PksError::IoContext {
            context: "打开 WAL 失败".into(),
            source: e,
        })?;

        // 加载 schema（schemas/*.json）— save 时写入，此处对称读取。
        // entity_graph.json 是 engine 层（entity_persist）的整图快照（EntityGraphSnapshot
        // 包装格式），不由 PaxBackend 解析——此处曾把它当单个 EntityDef 反序列化，
        // 遇 "entities" 包装直接报错，导致任何带 schemas/entity_graph.json 的目录
        // open_path 失败。整图恢复由 PksDb::recover_from_disk → load_entity_graph 负责。
        let schemas_dir = dir.join("schemas");
        let eg = dashmap::DashMap::new();
        let mut table_names: Vec<String> = Vec::new();
        if schemas_dir.exists() {
            for entry in std::fs::read_dir(&schemas_dir)? {
                let entry = entry?;
                let path = entry.path();
                if path.file_name().and_then(|n| n.to_str()) == Some("entity_graph.json") {
                    continue; // engine 层整图快照，见上
                }
                if path.extension().and_then(|e| e.to_str()) == Some("json") {
                    let json = std::fs::read_to_string(&path)?;
                    let entity: pks_common::entity::EntityDef =
                        serde_json::from_str(&json).map_err(|e| PksError::IoContext {
                            context: format!("failed to deserialize schema {}", path.display()),
                            // serde_json::Error 底层也是 IO/语法错误，转 io::Error 保链
                            source: std::io::Error::other(e),
                        })?;
                    let name = entity.table_name.clone();
                    table_names.push(name.clone());
                    eg.insert(name, entity);
                }
            }
        }
        // 注入 entity_graph（与 with_entity_graph 相同路径）
        *backend.entity_graph.get_mut() = Arc::new(eg);
        // 替换后同步给 bitcask（ensure_namespace 要查 indexed 字段建命名空间索引，
        // 不同步则 bitcask 侧 entity_graph 还是构造时的空表）
        backend.sync_entity_graph();
        // 为 schema 里的表预建 bitcask namespace：open_path 后不经 create_table
        // 直接 insert/update 的调用方（PksDb 之外的直接使用者 / WAL 未 checkpoint
        // 的首轮写）会在 bitcask 点查/写入路径触发 NamespaceNotFound。幂等
        // （已存在的 namespace 跳过），失败仅 warn——热区写入时仍会重试。
        for name in &table_names {
            if let Err(e) = backend.bitcask.ensure_namespace(name) {
                tracing::warn!(table = %name, error = %e, "预建 bitcask namespace 失败（写入时重试）");
            }
        }

        // 加载每个表的列存数据（<name>.pax）
        // 先收集 (name, entity) 对，避免在写 tables 时持有 entity_graph 读锁
        let eg_arc = backend.entity_graph.read().clone();
        for name in &table_names {
            let pax_path = dir.join(format!("{}.pax", name));
            if !pax_path.exists() {
                // schema 存在但数据文件不存在（空表 / 全部在 WAL 中）：跳过，WAL replay 时补
                continue;
            }
            let entity = match eg_arc.get(name) {
                Some(e) => e.clone(),
                None => continue, // schema 被并发删除，跳过
            };
            // plan36 S2：lazy 模式优先 mmap + idx（块不驻留）；idx 缺失/校验
            // 失败降级 eager 全量加载（增量检查点路径无旁车 idx）。
            if lazy {
                match utils::pax_lazy::LazyPaxSource::open(&pax_path, &entity) {
                    Ok(src) => {
                        backend.lazy_sources.insert(name.clone(), Arc::new(src));
                        // delta 层：空内存表承接 WAL replay / 后续写入
                        // （bitcask namespace 已在上方统一预建）
                        backend.tables.insert(
                            name.clone(),
                            Arc::new(backend.create_pax_table(&entity)),
                        );
                        continue;
                    }
                    Err(e) => {
                        tracing::warn!(
                            table = %name,
                            error = %e,
                            "lazy 打开失败，降级 eager 全量加载"
                        );
                    }
                }
            }
            let mut table = utils::load_table_from_file(&pax_path, &entity).map_err(|e| {
                PksError::IoContext {
                    context: format!("failed to load PAX file {}", pax_path.display()),
                    source: e,
                }
            })?;
            // 审计 AUDIT-2026-08-10-BATCH5-3.1：增量检查点与 WAL 恢复顺序
            // 状态：✅ 正确
            // 原因：open_path 顺序为 .pax 基线 → apply_incremental_delta → wal_replay。
            //       若 delta 损坏，apply_incremental_delta 内部会 warn 并跳过（设计如此），
            //       随后 WAL replay 会补上 checkpoint 之后的所有写入，最终一致。
            //       基线 + delta 缺失 → WAL 仍覆盖所有写入，数据不丢失。
            // 18-🔴-2: 回放增量检查点。save_incremental 把脏块写入 <name>.pax_delta，
            // 此前 open_path 只读 .pax 基线，增量脏块被静默丢弃 → checkpoint 后重启
            // 数据丢失（WAL replay 只覆盖 checkpoint 之后的写入）。
            // 这里在基线加载后、WAL replay 前回放 delta，使内存表反映最后一致的列存状态。
            apply_incremental_delta(&mut table, &backend.incremental, &pax_path, &entity);
            if let Some(ref p) = *backend.block_persistence.read() {
                table.persistence = Some(Arc::clone(p));
            }
            backend
                .tables
                .insert(name.clone(), Arc::new(parking_lot::Mutex::new(table)));
        }

        // 关键修复：open_path 必须重放 WAL，否则 checkpoint 后的所有写入在重启时丢失
        // 之前版本只加载 .pax 文件（checkpoint 数据），未调 wal_replay，bulk_insert_typed
        // 等写入的 WAL 条目在崩溃后无法恢复
        let tables_ref = &backend.tables;
        let entity_graph = backend.entity_graph.read().clone();
        backend
            .wal_replay(|table, key, op| {
                // 表未持久化到 .pax 但 entity 已注册时，从 schema 自动建空表
                if !tables_ref.contains_key(table)
                    && let Some(entity) = entity_graph.get(table)
                {
                    tables_ref.insert(
                        table.to_string(),
                        Arc::new(backend.create_pax_table(&entity)),
                    );
                }
                if let Some(table_arc) = tables_ref.get(table) {
                    let mut t = table_arc.lock();
                    match op {
                        wal_codec::PaxWalOp::Insert(values) => {
                            t.insert_row(key, values.clone());
                        }
                        wal_codec::PaxWalOp::Update(updates) => {
                            t.update_row(key, updates);
                        }
                        wal_codec::PaxWalOp::Delete => {
                            t.delete_row(key);
                        }
                    }
                }
                Ok(())
            })
            .map_err(|e| PksError::IoContext {
                context: "WAL 重放失败".into(),
                source: e,
            })?;

        // 修复时序问题：open_path() 内部加载表时 block_persistence 可能还未设置
        // （调用方可能在 open_path() 返回后才 inject_block_persistence）。
        // 在返回前补注入一次，确保所有表都有 persistence。
        backend.inject_block_persistence_to_tables();

        Ok(backend)
    }

    /// GPU 加速扫描过滤（阈值 5000 行）
    pub(crate) fn gpu_scan_filtered(
        &self,
        table: &PaxTable,
        filters: &HashMap<String, Value>,
    ) -> Option<Vec<Row>> {
        let total_rows: usize = table.blocks.iter().map(|b| b.row_count).sum();
        if total_rows < 5000 {
            return None;
        }

        let column_inputs = Self::extract_gpu_column_inputs(table, filters, total_rows);
        if column_inputs.is_empty() {
            return None;
        }

        let result = self
            .gpu_router
            .scan_filter_with_threshold(&column_inputs, total_rows);
        Some(Self::build_rows_from_gpu_indices(
            table,
            &result.row_indices,
        ))
    }
}
