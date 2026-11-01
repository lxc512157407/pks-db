//! INSERT 主链（自 insert.rs 1:1 下沉）：execute_insert / prepare_row / PK 唯一 / auto_id 愈合 / 批持久化。

/// 插入模块 - 负责处理 Insert 和 Upsert 操作
///
/// 职责：
/// 1. 数据验证和转换
/// 2. 自动生成主键（ID）
/// 3. 调用存储后端写入数据
/// 4. 触发自动索引（向量/文本）
///
/// 设计原则：
/// - 单一职责：只负责写入，不关心查询
/// - 自动化：ID 生成和索引自动完成
use super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
#[cfg(feature = "fulltext")]
use crate::storage::bm25::TextPostingIndex;
use serde_json::{Value, json};
use std::collections::HashMap;

impl DsqpExecutor {
    /// 执行插入操作（批量优化）
    ///
    /// 取表写锁（PK TOCTOU 保护：把 PK 存在性检查与批量写入纳入同一临界区），
    /// 然后委托给 [`execute_insert_locked`]。显式事务下锁持久持有到 COMMIT/ROLLBACK；
    /// 自动提交下语句级释放。
    pub fn execute_insert(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // plan53 §2.2 快车道（2026-10-08）：取锁前提取本语句写集（JSON 行的
        // PK 值集）传入锁仲裁——同表不同 key 的事务并行，不再整表排队。
        // 提取面保守规则见 insert_write_keys：拿不全写集就退回空切片=保守排队
        // （正确性由锁层仲裁与 OCC 提交校验双重兜底）。
        let write_keys = self.insert_write_keys(req);
        let _pk_write_guard =
            self.acquire_write_lock_keys(&req.table, req.transaction_id(), &write_keys)?;
        self.execute_insert_locked(req)
    }

    /// 本语句将写入的 PK 值集（快车道 key 集；提取不到 → 空切片=保守排队）。
    ///
    /// 写集必须**全覆盖**才可上快车道——部分覆盖比不覆盖更危险：交集仲裁
    /// 会漏检未声明的 key（如 AUTO_ID 分配键与并行事务显式键撞车）。故以下
    /// 任一情形整语句退回空切片：
    /// - Arrow 载荷（`data_arrow`）：行集未解码，`data_array()` 为空不代表
    ///   无写入（CTAS 直灌路径）；
    /// - 表无主键（nopk 表，key 由存储水位 `next_nopk_keys` 分配）；
    /// - **任一行**提取不到 i64 主键（AUTO_ID 分配 / String PK）。
    fn insert_write_keys(&self, req: &DsqpRequest) -> Vec<i64> {
        if req.data_arrow.is_some() {
            return Vec::new();
        }
        let Some(pk_name) = self
            .get_entity(&req.table)
            .and_then(|e| e.primary_key().map(|f| f.name.clone()))
        else {
            return Vec::new();
        };
        let rows = req.data_array();
        let mut keys = Vec::with_capacity(rows.len());
        for row in &rows {
            match row.get(&pk_name).and_then(|v| v.as_i64()) {
                Some(k) => keys.push(k),
                None => return Vec::new(),
            }
        }
        keys
    }

    /// [`execute_insert`] 的已持锁版本（假定调用方已取表写锁）。
    ///
    /// 供 [`execute_upsert`] 复用：upsert 入口已取表写锁覆盖 update+insert 两分支，
    /// 直接调本方法避免自动提交（`txn_id=None`）下重入 `acquire_write_lock` 导致自死锁
    /// ——`acquire_write_lock` 的重入跳过仅覆盖显式事务 `Some(tid)`，不覆盖 `None`。
    pub(crate) fn execute_insert_locked(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 请求侧 Arrow 载荷（v1.6 S5，双轨）：BulkInsert 携带 data_arrow 时
        // 解码为行集**替代** data（生产端 CTAS 直灌——RecordBatch → Arrow IPC
        // → base64，跳过 JSON 对象树，宽表不再触发 100k 节点门）。解码点在
        // RLS/归属盖章/行数门**之前**——安全机制对二进制载荷同等生效，零绕过。
        // feature 关闭时 data_arrow 存在即拒（fail-closed，不静默丢载荷）。
        #[cfg(feature = "payload_formats")]
        let arrow_rows: Option<Vec<HashMap<String, Value>>> = match req.data_arrow.as_deref() {
            Some(b64) => {
                if req.operation != crate::protocol::DsqpOperation::BulkInsert {
                    return Err(PksError::ValidationError(format!(
                        "data_arrow is only allowed for bulk_insert operations (got {:?})",
                        req.operation
                    )));
                }
                Some(crate::arrow_util::decode_data_arrow(b64).map_err(
                    |e| PksError::ValidationError(format!("data_arrow decode: {e}")),
                )?)
            }
            None => None,
        };
        #[cfg(not(feature = "payload_formats"))]
        if req.data_arrow.is_some() {
            return Err(PksError::ValidationError(
                "data_arrow requires the payload_formats feature (not compiled in)".into(),
            ));
        }

        // 消费点用属性门控与声明点对称：cfg!() 是运行时判断（两分支都编译），
        // feature 关闭时 arrow_rows 未声明 → E0425。
        #[cfg(feature = "payload_formats")]
        let mut rows = arrow_rows.unwrap_or_else(|| req.data_array());
        #[cfg(not(feature = "payload_formats"))]
        let mut rows = req.data_array();
        if rows.is_empty() {
            return Ok(DsqpResponse::ok("insert", &req.table, vec![], Some(0)));
        }

        // 批量插入行数上限：防止海量微小行（16MB 内可含数百万行 HashMap）耗尽内存。
        // 16 MB 数据大小校验（validate_request）只控字节，不控行数，两者互补。
        // spec §10.3.4：insert 单次行数上限 10000（此前 100_000 与规范不一致）
        const MAX_BULK_INSERT_ROWS: usize = 10_000;
        if rows.len() > MAX_BULK_INSERT_ROWS {
            return Err(crate::error::PksError::CapacityExceeded(format!(
                "bulk insert {} rows exceeds limit {} (split into smaller batches)",
                rows.len(),
                MAX_BULK_INSERT_ROWS
            )));
        }

        // 🔴-17.5 修复：INSERT 路径加 RLS 校验。
        // SELECT/UPDATE/DELETE 经 extract_table_filters 自动注入 RLS 行过滤条件，
        // 但 INSERT 从未调用 apply_rls_filters——租户 A 可 INSERT tenant_id="tenant-B"
        // 写入其他租户数据，绕过跨租户隔离。
        // 修复：对每一行 row data 应用 RLS——
        //   - row 已含 tenant 列且值 ≠ 当前 principal.tenant_id → Err（拒绝越权写入）
        //   - row 未含 tenant 列 → 注入 principal.tenant_id（自动归属）
        //   - 表未启用 RLS / 无 principal / 超管 → 跳过（Ok(false)）
        for row_data in &mut rows {
            crate::auth::apply_rls_filters(row_data, &req.table, &self.rls_config)?;
        }

        // 归属盖章（默认行级安全写侧）：表有归属列时，剥离客户端自带的
        // `_pks_owner` 值（防伪造）后盖当前主体章；超管显式值 = 代写保留。
        // 无 principal + 过滤模式 = fail-closed（无章行写入者自己都不可见）。
        // 与上方 RLS 租户过滤互补：RLS 管"行进哪个租户"，归属章管"行属于谁"。
        if crate::auth::has_owner_field(
            &self
                .get_entity(&req.table)
                .map(|e| e.fields.clone())
                .unwrap_or_default(),
        ) {
            match crate::auth::current_principal() {
                Some(p) => {
                    for row_data in &mut rows {
                        crate::auth::stamp_insert_row(row_data, &p)?;
                    }
                }
                None => {
                    if crate::auth::rls_mode() != crate::auth::RlsMode::Off {
                        return Err(crate::error::PksError::PermissionDenied(format!(
                            "table '{}': writes require an authenticated principal ({})",
                            req.table,
                            crate::auth::DENY_OR_MISSING
                        )));
                    }
                }
            }
        }

        // BUG 修复：主键去重。若用户在 data 中提供了主键值，用它作为存储 key，
        // 这样存储层的主键索引会自然去重（相同主键覆盖）。否则用 AUTO_ID 自增。
        // 原先无条件用 AUTO_ID，导致逻辑层 "id" 字段可重复（数据不一致）。
        let pk_field_name = self
            .get_entity(&req.table)
            .and_then(|e| e.primary_key().map(|f| f.name.clone()));

        // 调用方已持表写锁（execute_insert / execute_upsert 入口取锁）。

        // UNIQUE 索引写路径强制：建表时收集的 unique 索引元数据（含多列 / 表达式键）。
        // 预取一次，避免每行重复取 entity；本就为空时（无 unique 索引）零开销跳过。
        let unique_indexes: Vec<crate::entity::IndexMeta> = self
            .get_entity(&req.table)
            .map(|e| e.indexes.values().filter(|idx| idx.unique).cloned().collect())
            .unwrap_or_default();
        // 批内去重：跟踪本批已计算的唯一索引复合键，避免「批量插入多行互相撞键、
        // 但各自落库前都查不到对方」的漏检（storage 全扫只含已提交数据）。
        let mut batch_seen: std::collections::HashMap<String, std::collections::HashSet<String>> =
            std::collections::HashMap::new();

        // 批量生成 key 和构建 values
        let mut results = Vec::with_capacity(rows.len());
        let mut batch = Vec::with_capacity(rows.len());
        for row_data in &rows {
            let (key, values) = self.prepare_row_for_insert(req, row_data, &pk_field_name)?;
            // UNIQUE 索引写路径强制：新行值与「既有存储数据 + 本批已处理行」冲突则拒。
            for idx in &unique_indexes {
                let Some(ck) = self.sql_indexes.compute_index_key_string(&idx, &values) else {
                    continue; // 新行键为 NULL / 不可求值，UNIQUE 不计重复
                };
                let seen = batch_seen.entry(idx.name.clone()).or_default();
                if seen.contains(&ck) {
                    return Err(PksError::DuplicateKey(format!(
                        "UNIQUE constraint failed on index '{}' for table '{}' (duplicate within batch)",
                        idx.name, req.table
                    )));
                }
                if self.enforce_unique_index(&req.table, idx, &values, None)? {
                    return Err(PksError::DuplicateKey(format!(
                        "UNIQUE constraint failed on index '{}' for table '{}'",
                        idx.name, req.table
                    )));
                }
                seen.insert(ck);
            }
            // CHECK 约束强制（列级/表级）：任一 CHECK 求值 FALSE / 不可求值 → 拒绝（fail-closed）。
            self.enforce_row_constraints(&req.table, &values)?;
            batch.push((key, values.clone()));
            results.push(values);
        }

        // 外键批量强制：父表扫描一次，校验本批所有行（FK 列任一 NULL 则豁免）。
        {
            let all_values: Vec<std::collections::HashMap<String, serde_json::Value>> =
                batch.iter().map(|(_, v)| v.clone()).collect();
            self.enforce_foreign_keys(&req.table, &all_values)?;
        }

        // K9：批量写入（单次 journal append + 批量索引/缓存更新），
        // 替代此前逐条 insert_with_txn + values.clone() 的循环。
        let batch_refs: Vec<(i64, HashMap<String, Value>)> = batch;
        self.persist_insert_batch(req, &batch_refs)?;

        // 索引/TTL/_pks_uid 处理：仅自动提交路径立即执行。
        // 显式事务的索引更新延迟到 COMMIT 刷盘后（缓冲期行不在存储，索引指向会不一致）。
        self.finalize_auto_commit_insert(req, &batch_refs)?;

        let total = results.len() as u64;
        let new_values = results
            .first()
            .map(|row| serde_json::to_value(row).unwrap_or(Value::Null));
        let mut resp = DsqpResponse::ok("insert", &req.table, results, Some(total));
        resp.new_values = new_values;
        Ok(resp)
    }

    /// 校验主键非空并生成存储 key + 行 values（单行处理，从 [`execute_insert_locked`] 提取）。
    ///
    /// - 主键字段存在但值为 NULL → Err（拒绝而非静默替换为 AUTO_ID）。
    /// - 优先使用用户提供的主键值；未提供时回退 per-table AUTO_ID。
    /// - 用户提供了主键时校验重复（OCC 工作集 + 存储）。
    fn prepare_row_for_insert(
        &self,
        req: &DsqpRequest,
        row_data: &HashMap<String, Value>,
        pk_field_name: &Option<String>,
    ) -> PksResult<(i64, HashMap<String, Value>)> {
        // Bug 修复: 检查主键是否为NULL
        // BATCH-31 例外：AUTO_INCREMENT 列的显式 NULL = MySQL 自增分配语义
        //（archive_bitfield `insert (NULL, b'1...')` 20 条 PK NULL 拒实锤），
        // 下方 key 分配面（next_auto_id）+ 列值同步（execute 路径回填）接管。
        if let Some(pk_name) = pk_field_name
            && let Some(pk_value) = row_data.get(pk_name)
            && pk_value.is_null()
        {
            let is_auto = self
                .get_entity(&req.table)
                .map(|e| {
                    e.fields
                        .iter()
                        .any(|f| f.name == *pk_name && f.auto_increment)
                })
                .unwrap_or(false);
            if !is_auto {
                return Err(PksError::ValidationError(format!(
                    "Primary key '{}' cannot be NULL",
                    pk_name
                )));
            }
        }

        // 优先使用用户提供的主键值；未提供时回退 per-table AUTO_ID
        // 🟡-2: 改为 per-table 计数器（替代全局 AUTO_ID）。
        // 全局唯一由 _pks_uid 承担，id 只需单表内唯一。
        // 安全修复：只计算一次 key 并复用（原实现计算两次，浪费 ID + 检查/插入 key 不一致）。
        // F1 注（testhub e2e 20260904）：主键为 String（如 test_runs.run_id）时
        // as_i64()=None，键实际取自 next_auto_id——此时撞 DUPLICATE_KEY 属计数器
        // 回退（见下方自愈），不是用户重复主键，不能直接抛给客户端。
        let user_pk_key = pk_field_name
            .as_ref()
            .and_then(|pk| row_data.get(pk))
            .and_then(|v| v.as_i64());
        // nopk 表（pk_field_name=None）改走 storage 统一高水位（2026-09-16 日间
        // 落地，夜间回退记录的"正确修复方向"）：与 DF INSERT-SELECT 通道共享
        // next_nopk_keys 的 fetch_add 水位，双通道不再各自为政 → 撞键静默覆盖
        //（in1.test t4n 值 2 失踪）根除；O(1) 分配，不走每 INSERT 全表扫描老路
        //（夜间 61s→100min 教训）。有 PK 表保持 per-table 计数器（撞键有
        // ensure_pk_unique + F1 自愈兜底，语义不变）。
        let mut key = match (&pk_field_name, user_pk_key) {
            (None, _) => self
                .storage
                .next_nopk_keys(&req.table, 1)
                .map(|r| r.start as i64)
                .unwrap_or_else(|_| self.next_auto_id(&req.table) as i64),
            (Some(_), Some(k)) => k,
            (Some(_), None) => self.next_auto_id(&req.table) as i64,
        };
        // nopk 已删夜间留注：双通道水位统一后缺口关闭（历史回退记录见 git
        // e97751ab；扫描式对齐的性能教训见下一节 F1 注释上方）。

        // 检查主键是否已存在（仅对用户提供的主键值有意义）
        // CR-2026-09-06-A3：unwrap 改 if-let 绑定，语义不变（is_some_and 与
        // filter 等价），但消除 None 直达 panic 的脆弱点。
        if let Some(pk_name) = pk_field_name
            .as_ref()
            .filter(|pk| row_data.contains_key(*pk))
            && let Err(e) = self.ensure_pk_unique(req, pk_name, key) {
                // F1 自愈（testhub e2e 20260904 三轮复现）：auto_id 高水位仅在
                // DDL 后落盘，insert 推高从不落盘；硬杀/崩溃重启后从 stale
                // auto_id.dat 恢复的计数器可能低于 WAL 重放回来的既有行 key，
                // next_auto_id 撞 DUPLICATE_KEY（fetch_add 单调递增故连续撞几次
                // 后自愈，但首个碰撞请求整体失败——单次上报行丢失）。
                // 自愈仅限"键来自 auto_id"的碰撞：扫表取实际 max(key) 推高计数器
                // （fetch_max 单调，重复自愈安全）+ 立即持久化 auto_id.dat（防
                // 下次重启重演），换新键重查。用户显式主键碰撞语义不变。
                if user_pk_key.is_none() && matches!(e, PksError::DuplicateKey(_)) {
                    // 自愈方法内完成「扫表推高 → 新键分配 → 立即落盘」——分配后落盘
                    // 保证 dat ≥ 已用键 +1（下次重启不再撞；并发残余至多多一轮
                    // 对请求方不可见的自愈）
                    match self.heal_auto_id_on_collision(&req.table) {
                        Some(new_key) => {
                            key = new_key;
                            self.ensure_pk_unique(req, pk_name, key)?;
                        }
                        None => return Err(e),
                    }
                } else {
                    return Err(e);
                }
            }

        let mut values = HashMap::new();
        values.insert("id".into(), json!(key));
        for (field, val) in row_data {
            values.insert(field.clone(), val.clone());
        }
        // BATCH-31：AUTO_INCREMENT 列位同步——key 分配面（上方 next_auto_id）
        // 早已工作，但列值没跟上：显式 NULL（MySQL 语义=请求自增分配）或
        // 缺列时列里落 NULL → 读侧 non-nullable 校验崩（archive.slt 55 条
        // "NOT NULL constraint failed"、fulltext_order_by 12 条读侧崩实锤）。
        // 修：自增列的显式 NULL / 缺列 → 回填已分配的 key。
        if let Some(entity) = self.get_entity(&req.table) {
            for field in &entity.fields {
                if !field.auto_increment {
                    continue;
                }
                let needs_fill = match values.get(&field.name) {
                    None | Some(serde_json::Value::Null) => true,
                    Some(_) => false,
                };
                if needs_fill {
                    // 自增列几乎必是 PK（key 即分配值）；非 PK 自增（MySQL
                    // 允许 UNIQUE 自增）用同表计数器另行分配
                    let v = if field.primary_key {
                        key
                    } else {
                        self.next_auto_id(&req.table) as i64
                    };
                    values.insert(field.name.clone(), json!(v));
                }
            }
        }
        // DEFAULT 填充 + NOT NULL 强制（2026-09-08，DuckDB 语料 test_default_not_null
        // 实锤）：部分列 INSERT（`INSERT INTO t (a) VALUES (1)`）缺列此前直接不填
        // → 落库缺值（读出 NULL）；显式插 NULL 到 NOT NULL 列静默成功。修复：
        // 缺列按 schema default 填充；NOT NULL 列（非主键——主键上方已单独校验）
        // 无 default 且无值 / 显式 NULL → ValidationError 拒绝。
        if let Some(entity) = self.get_entity(&req.table) {
            for field in &entity.fields {
                if field.primary_key || field.name.starts_with("_pks_") {
                    continue;
                }
                match values.get(&field.name) {
                    None => {
                        // 缺列：按 schema default 填充（DEFAULT 语义只覆盖缺列）。
                        // 2026-09-26 补漏：上方注释声称"无 default 且无值 → 拒绝"
                        // 但代码只填 default 不拒绝——NOT NULL 无 DEFAULT 的缺列
                        // 静默落 NULL（存储短行读侧补 Null），SELECT 物化即炸
                        // non-nullable contains nulls（MTR 语料三分法 55 处同族）。
                        // 现补齐代码对齐注释（MySQL 1364 同义）。
                        // G-07：字面量 default 直接填；函数默认值（default_expr，
                        // 如 CURRENT_TIMESTAMP）每行插入时刻求值——SQL 标准语义
                        // （存表达式不存值）。求值失败/无默认 → NOT NULL 校验拒绝。
                        let default_filled = if let Some(default) = &field.default {
                            values.insert(field.name.clone(), default.clone());
                            true
                        } else if let Some(expr) = &field.default_expr {
                            match pks_common::entity::ExtendedValue::eval_default_expr(expr) {
                                Some(v) => {
                                    values.insert(field.name.clone(), v);
                                    true
                                }
                                None => false,
                            }
                        } else {
                            false
                        };
                        if !default_filled && !field.nullable && !field.auto_increment {
                            return Err(PksError::ValidationError(format!(
                                "NOT NULL constraint failed: {}.{} (missing column, no DEFAULT)",
                                req.table, field.name
                            )));
                        }
                    }
                    Some(Value::Null) => {
                        // 显式 NULL：NOT NULL 列拒绝（default 不救显式 NULL——
                        // SQL 语义：用户显式给 NULL 是违约，非缺省场景）。
                        // BATCH-31 例外：AUTO_INCREMENT 列的显式 NULL = MySQL
                        // 自增分配语义（上方已回填 key，此分支不可达——防御
                        // 双保险：万一 entity 未注册漏填，仍按违约拒绝）
                        if !field.nullable && !field.auto_increment {
                            return Err(PksError::ValidationError(format!(
                                "NOT NULL constraint failed: {}.{}",
                                req.table, field.name
                            )));
                        }
                    }
                    Some(_) => {}
                }
            }
        }
        // Schema 驱动的数值列字符串矫正（2026-09-13，DuckDB infinity_test 实锤）：
        // `INSERT INTO floats VALUES ('INF')` 入 FLOAT/F64 列——字符串原样落库
        // （SmallStr("INF")），读侧类型统一失配。SQL 语义：INSERT 值按目标列
        // 类型 cast。**注意 inf/-inf 经 serde_json::json! 会被折叠成 null**
        // （serde_json Number 不承载非有限浮点）——所以这里只转**有限值**；
        // 非有限形态（INF/-INF/NaN）保留字符串，由 hashmap_to_row 的类型感知
        // 分支直产 CompactValue::F64(±inf)（绕开 JSON 中转）。
        // plan70（2026-10-24）：Bool 列同款矫正——`bool 'True'` 经翻译层以
        // 文本 'True' 进 Bool 列，此前无强转段静默落 NULL 假行
        // （boolean.slt:198 BOOLTBL1 三行全 NULL 实锚）。PG cast 全谱：
        // true/false 大小写任意 + t/f/true/false 缩写 + y/n/yes/no/on/off +
        // 1/0；非法文本报错拒行（对齐 F64 刀法，不给静默 NULL 机会）。
        if let Some(entity) = self.get_entity(&req.table) {
            for field in &entity.fields {
                if field.field_type == crate::entity::field::FieldType::Bool
                    && let Some(Value::String(s)) = values.get(&field.name)
                {
                    match s.trim().to_ascii_lowercase().as_str() {
                        "true" | "t" | "yes" | "y" | "on" | "1" => {
                            values.insert(field.name.clone(), json!(true));
                        }
                        "false" | "f" | "no" | "n" | "off" | "0" => {
                            values.insert(field.name.clone(), json!(false));
                        }
                        _ => {
                            return Err(PksError::ValidationError(format!(
                                "invalid input syntax for type boolean: \"{s}\" ({}.{}",
                                req.table, field.name
                            )));
                        }
                    }
                }
            }
        }
        if let Some(entity) = self.get_entity(&req.table) {
            for field in &entity.fields {
                if field.field_type == crate::entity::field::FieldType::F64 {
                    if let Some(Value::String(s)) = values.get(&field.name) {
                        // PG cast 语义（float8.slt 实锚，2026-10-18 两刀）：
                        // ①前后空白合法（'  0.0 ' → 0；Rust parse 不 trim）；
                        // ②parse 失败 = 非法数值文本（'5.0.0'/'5 . 0'/
                        //   '- 3'/'123  5'）必须**报错拒行**——曾静默落库
                        //   成 F64 列字符串，读侧变 NULL 假行（f8t5 复现
                        //   count=4，PG 应 0 行）。注意 INF/NaN 家族 Rust
                        //   parse 本身认（inf/nan 大小写不敏感），is_finite
                        //   分流保 2026-09-13 infinity_test 契约。
                        match s.trim().parse::<f64>() {
                            Ok(f) if f.is_finite() => {
                                values.insert(field.name.clone(), json!(f));
                            }
                            Ok(_) => {
                                // inf/nan：保留字符串走 hashmap_to_row 直产
                                // CompactValue::F64(±inf)/NaN（JSON 中转折叠 null 绕开）
                            }
                            Err(_) => {
                                return Err(PksError::ValidationError(format!(
                                    "invalid input syntax for type double precision: \"{s}\" ({}.{}",
                                    req.table, field.name
                                )));
                            }
                        }
                    }
                }
            }
        }
        // plan71 ㉒（BATCH-144）：I64 列同款矫正——int8/int4/int2/oid 等
        // 整型列的字符串值按 PG cast 语义处理：trim 后可 i64 解析 → 转
        // 数值；不可解析（'xxx'/'- 123'/超界）→ invalid input syntax
        // 报错拒行。此前字符串原样落库（int8.slt 前置 5 条 statement
        // error 全部成功进表→全文件 50 条 mm 实锚；STMT-DBG 探针破案）。
        // 注意 '+123' 带号合法（PG 认），Rust i64 parse 不认 '+' 前缀——
        // 显式剥；纯空白 PG 报错（Rust parse 空 Err）不对齐——空白非
        // 空 Err 即拒 ✓（'      ' 六空格实锚语句预期 error）。
        if let Some(entity) = self.get_entity(&req.table) {
            for field in &entity.fields {
                if field.field_type == crate::entity::field::FieldType::I64 {
                    // 窄域判定值提取：String（带引号直译）与 Number（insert_unq
                    // 剥引号改写后的裸数字——'100000' 经此路径已是 Number，
                    // 只查 String 会放行，probe-int17/20 双探针实锚）都收。
                    let int_val: Option<(i64, Option<String>)> =
                        match values.get(&field.name) {
                            Some(Value::String(s)) => {
                                let t = s.trim();
                                let core = t.strip_prefix('+').unwrap_or(t);
                                match core.parse::<i64>() {
                                    Ok(v) => Some((v, Some(s.clone()))),
                                    Err(_) => {
                                        return Err(PksError::ValidationError(format!(
                                            "invalid input syntax for type bigint: \"{s}\" ({}.{}",
                                            req.table, field.name
                                        )));
                                    }
                                }
                            }
                            Some(Value::Number(n)) => n.as_i64().map(|v| (v, None)),
                            _ => None,
                        };
                    if let Some((v, orig)) = int_val {
                        // plan71 三十二（BATCH-144）：窄整型域检查
                        //（narrow_int_bits，同 narrow_float 模式）——
                        // int2/int4 列折 I64 存储，越 i16/i32 域报
                        // PG 同款 out of range 拒行（int2.slt:8
                        // '100000' / int4 '1000000000000' 此前静默
                        // 收 → 行数差 1 级联全文件 mm 实锚）。
                        if field.narrow_int_bits == 16
                            && !(i16::MIN as i64..=i16::MAX as i64).contains(&v)
                            || field.narrow_int_bits == 32
                                && !(i32::MIN as i64..=i32::MAX as i64).contains(&v)
                        {
                            let ty = if field.narrow_int_bits == 16 { "smallint" } else { "integer" };
                            let shown = match orig.as_deref() {
                                Some(s) => s.to_string(),
                                None => v.to_string(),
                            };
                            return Err(PksError::ValidationError(format!(
                                "\"{shown}\" is out of range for type {ty} ({}.{}",
                                req.table, field.name
                            )));
                        }
                        if orig.is_some() {
                            values.insert(field.name.clone(), json!(v));
                        }
                    }
                }
            }
        }
        // plan71 三十一（BATCH-144）：uuid 列同款矫正——字符串值按 PG cast
        // 语义校验：去 dash 后 32 hex 位即合法（`{…}` 大括号包裹 PG 也认，
        // 剥壳后再验；32 hex 串无 dash 也认——uuid.slt:48 实锚）。非法格式
        //（'11+11111-…'/'{2222… ' 尾空格/G 混入等，uuid.slt 六条 statement
        // error 实锚）此前静默落库为文本 → 表 9 行 vs 期望 3 行。
        // 合法值转 hex 规范形式落库（Engine 侧 Uuid 值域统一 16 字节承载）。
        if let Some(entity) = self.get_entity(&req.table) {
            for field in &entity.fields {
                if field.field_type == crate::entity::field::FieldType::Uuid {
                    if let Some(Value::String(s)) = values.get(&field.name) {
                        let t = s.trim();
                        let core = t
                            .strip_prefix('{')
                            .and_then(|x| x.strip_suffix('}'))
                            .unwrap_or(t);
                        // PG 合法形态三选一：32 hex 无 dash / 8-4-4-4-12
                        // dash 分组 / 上述两者的 {} 包裹。仅验"32 hex 位"
                        // 会放行错位 dash（'111-11111-…' 3+5+4+4+4+12=32 数位
                        // 实锚：PG 拒分组错误）。
                        let grouped = core.split('-').collect::<Vec<_>>();
                        let grouped_ok = grouped.len() == 5
                            && [8usize, 4, 4, 4, 12]
                                .iter()
                                .zip(&grouped)
                                .all(|(n, g)| g.len() == *n && g.chars().all(|c| c.is_ascii_hexdigit()));
                        let no_dash_ok = !core.contains('-')
                            && core.len() == 32
                            && core.chars().all(|c| c.is_ascii_hexdigit());
                        if !grouped_ok && !no_dash_ok {
                            return Err(PksError::ValidationError(format!(
                                "invalid input syntax for type uuid: \"{s}\" ({}.{}",
                                req.table, field.name
                            )));
                        }
                        // 规范化落库：8-4-4-4-12 小写 dashed（PG 显示与排序
                        // 口径；32-hex 无 dash 形态同样转此形——uuid.slt
                        // '3f3e…' 32 位进表后渲染无 dash → rowsort 行序错位
                        // 实锚）。大写 hex 输入也转小写（PG 输出小写）。
                        let hex: String =
                            core.chars().filter(|c| *c != '-').collect::<String>().to_lowercase();
                        let canonical = format!(
                            "{}-{}-{}-{}-{}",
                            &hex[0..8],
                            &hex[8..12],
                            &hex[12..16],
                            &hex[16..20],
                            &hex[20..32]
                        );
                        values.insert(field.name.clone(), json!(canonical));
                    }
                }
            }
        }
        // plan71 P1-①（BATCH-144）：窄浮点域检查——float4/real 列（DDL 侧
        // narrow_float 置位）的值超 f32 域报 PG 同款 out of range 拒行，
        // 不再静默收（float4.slt:23 `10e70` 实锚：PG 拒、17 行 vs 期望 5）。
        if let Some(entity) = self.get_entity(&req.table) {
            for field in &entity.fields {
                if field.narrow_float {
                    if let Some(v) = values.get(&field.name) {
                        let as_f64 = match v {
                            Value::Number(n) => n.as_f64(),
                            Value::String(s) => s.trim().parse::<f64>().ok().filter(|f| f.is_finite()),
                            _ => None,
                        };
                        // PG real 域 = ±3.4e38 内**且**非零绝对值 ≥
                        // f32::MIN_POSITIVE（1.17e-38）——两端越域都报 out
                        // of range（float4.slt 语料 20 条 statement error：
                        // 10e70 超上 + 10e-70 超下对称）。0 与 f32 正常值
                        // /非数值文本（后者交由 F64 段原路径）直通。
                        let in_range = match as_f64 {
                            None => true,
                            Some(f) if f == 0.0 => true,
                            Some(f) => {
                                f.abs() <= f32::MAX as f64 && f.abs() >= f32::MIN_POSITIVE as f64
                            }
                        };
                        if !in_range {
                            return Err(PksError::ValidationError(format!(
                                "\"{v}\" is out of range for type real ({}.{}",
                                req.table, field.name
                            )));
                        }
                    }
                }
            }
        }
        // plan71 P0-④（BATCH-144）：range 列装载归一化——range_text 列的
        // String 值 parse→规范重排（去界内空白 `[, 5)`→`[,5)`、`[3,]`→
        // `[3,)`——PG 渲染恒归一形态，rangetypes.out 源铁证）；解析失败
        // 原样保留（宽松，约束面另行）。归一逻辑与 pks-sql-compat 的
        // normalize_range_text 同源（executor 不依赖 sql-compat，内联）。
        if let Some(entity) = self.get_entity(&req.table) {
            for field in &entity.fields {
                if field.range_text {
                    if let Some(Value::String(s)) = values.get(&field.name) {
                        let normalized = normalize_range_value(s);
                        if normalized != *s {
                            values.insert(field.name.clone(), json!(normalized));
                        }
                    }
                }
                // plan71 P1-③（BATCH-144）：定长 BIT(n) 长度域——DDL 侧
                // max_length 承载 n（route 复用既有位），装载值位数≠n 报
                // PG 同款 bit string length 错拒行（bit.slt B'10' too short /
                // B'101011111010' too long 应拒、PG 源 out 3 rows 铁锚）。
                // 值形态：Bytes（bit→Bytes 映射，字节序列的 0/1 文本）或
                // String（'1010' 文本）；位数按字符计（bit 语义）。
                if let Some(n) = field.max_length
                    && field.field_type == crate::entity::field::FieldType::Bytes
                {
                    let bit_len = match values.get(&field.name) {
                        Some(Value::String(s)) => Some(s.trim_matches('\'').chars().count()),
                        Some(Value::Array(a)) => Some(a.len()),
                        _ => None,
                    };
                    if let Some(len) = bit_len
                        && len != n
                    {
                        return Err(PksError::ValidationError(format!(
                            "bit string length {len} does not match type bit({n}) ({}.{}",
                            req.table, field.name
                        )));
                    }
                }
            }
        }
        // plan64 时钟基建（挂账矿，plan63 timestamptz 17 条交接）：Timestamp 列
        // 的 PG 特殊字面量矫正——today/yesterday/tomorrow/now/epoch 在 iso_ts
        // 解析前被拦（None → 脏值 null 位），±infinity 则直接产 i64 哨兵
        //（读侧渲染 "±infinity"，与 to_json 无穷面同族，plan63 :1222 先例）。
        // 与 F64 trim 同款挂点（schema 驱动、INSERT 前）；'tomorrow EST'/
        // 'zulu' 等带时区后缀形态不受理（时区深水区挂账），原样走 iso_ts
        // 解析由下游报错。
        if let Some(entity) = self.get_entity(&req.table) {
            for field in &entity.fields {
                if field.field_type == crate::entity::field::FieldType::Timestamp {
                    if let Some(Value::String(s)) = values.get(&field.name) {
                        let t = s.trim();
                        match t.to_ascii_lowercase().as_str() {
                            "infinity" | "+infinity" => {
                                values.insert(field.name.clone(), json!(i64::MAX));
                            }
                            "-infinity" => {
                                values.insert(field.name.clone(), json!(i64::MIN));
                            }
                            _ => {
                                if let Some(norm) =
                                    pks_common::entity::ExtendedValue::resolve_pg_timestamp_literal(t)
                                {
                                    values.insert(field.name.clone(), json!(norm));
                                }
                                // None = 普通字面量，原样走 iso_ts 解析
                            }
                        }
                    }
                }
            }
        }
        // plan65 S4c：Interval 列文本校验 + 归一——PG 语义 INSERT 文本必须是
        // 合法 interval（`badly formatted interval`/`@ 30 eons ago` 报
        // invalid input syntax，不允许静默落 NULL 假行）。合法文本折算为
        // verbose 规范形（N years N mons N days N hours N mins N secs），
        // 读侧共享同一解析器（pks-common interval 模块），消除写侧收、
        // 读侧不认的语法漂移。
        if let Some(entity) = self.get_entity(&req.table) {
            for field in &entity.fields {
                if matches!(
                    field.field_type,
                    crate::entity::field::FieldType::Interval { .. }
                ) && let Some(Value::String(s)) = values.get(&field.name).cloned()
                {
                    match pks_common::entity::extended_types::canonicalize_pg_interval_text(&s) {
                        Some(norm) => {
                            values.insert(field.name.clone(), json!(norm));
                        }
                        None => {
                            return Err(PksError::ValidationError(format!(
                                "invalid input syntax for type interval: \"{s}\""
                            )));
                        }
                    }
                }
            }
        }
        // plan65 S1：timestamptz 列（TimestampTz）——显式时区（偏移/命名区）
        // 折算 UTC；无时区按**会话时区**解释（PG 语义；runner 用
        // PKS_TIMEZONE 等价 PGTZ）。特殊字面量（today/now/epoch）先解析为
        // 朴素时刻再折算。
        if let Some(entity) = self.get_entity(&req.table) {
            for field in &entity.fields {
                if matches!(
                    field.field_type,
                    crate::entity::field::FieldType::TimestampTz
                ) && let Some(Value::String(s)) = values.get(&field.name).cloned()
                {
                    let t = s.trim();
                    let norm = match t.to_ascii_lowercase().as_str() {
                        "infinity" | "+infinity" => Some(json!(i64::MAX)),
                        "-infinity" => Some(json!(i64::MIN)),
                        _ => pks_common::entity::ExtendedValue::resolve_pg_timestamptz_literal(t)
                            .map(|v| json!(v)),
                    };
                    if let Some(v) = norm {
                        values.insert(field.name.clone(), v);
                    }
                }
            }
        }
        // Auto-embed：缺失 $vector 时自动生成（统一入口）。
        // fail-fast：嵌入失败则整条 insert 失败，保证 SQL 行与向量同事务一致。
        self.auto_embed_if_needed(&req.table, &mut values)?;
        // plan61 P0.2：代理主键可见化——nopk 表的分配键同步回填 `_pks_seq`
        // 列（建表层注入，见 db_ddl.rs）。列值与物理 Row.key 恒一致，SQL 面
        // SELECT/WHERE 可定位行。用户显式给了值则不覆盖；有 PK 表不适用。
        if pk_field_name.is_none()
            && let Some(entity) = self.get_entity(&req.table)
            && entity.fields.iter().any(|f| f.name == "_pks_seq")
            && !matches!(values.get("_pks_seq"), Some(serde_json::Value::Number(_)))
        {
            values.insert("_pks_seq".to_string(), json!(key));
        }
        Ok((key, values))
    }
}

// ═══ plan53 §2.2 快车道写集提取契约（2026-10-08）：保守规则钉死 ═══
// 写集必须全覆盖才可上快车道——部分覆盖会漏检未声明 key，比不覆盖危险。
#[cfg(test)]
mod insert_write_keys_tests {
    use super::*;
    use std::sync::Arc;

    fn executor() -> DsqpExecutor {
        let storage = Arc::new(pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap());
        let e = DsqpExecutor::new(storage);
        e.entity_graph.insert(
            "wk".into(),
            crate::entity::EntityDef {
                table_name: "wk".into(),
                fields: vec![
                    crate::entity::FieldDef {
                        name: "id".into(),
                        field_type: crate::entity::FieldType::I64,
                        primary_key: true,
                        auto_increment: true,
                        ..Default::default()
                    },
                    crate::entity::FieldDef {
                        name: "v".into(),
                        field_type: crate::entity::FieldType::I64,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
        );
        let _ = e.storage.create_table(&e.entity_graph.get("wk").unwrap());
        e
    }

    fn ins_req(data: serde_json::Value) -> DsqpRequest {
        DsqpRequest {
            operation: crate::protocol::operation::DsqpOperation::Insert,
            table: "wk".into(),
            data,
            ..Default::default()
        }
    }

    #[test]
    fn full_pk_extraction_declares_all_keys() {
        let e = executor();
        let req = ins_req(serde_json::json!([
            {"id": 1, "v": 10},
            {"id": 2, "v": 20}
        ]));
        assert_eq!(
            e.insert_write_keys(&req),
            vec![1, 2],
            "全行主键可提取 → 全量声明（快车道准入集合）"
        );
    }

    #[test]
    fn any_row_missing_pk_is_conservative() {
        let e = executor();
        // 第二行缺 PK（AUTO_ID 分配）→ 键由 next_auto_id 产生，写集不可预知。
        // 旧实现 filter_map 静默丢弃该行 → 声明 {1}（部分覆盖）→ 并行事务
        // 显式写 id=2 时交集判定漏检（空/缺键路径曾误判为 disjoint 恒真）。
        let req = ins_req(serde_json::json!([
            {"id": 1, "v": 10},
            {"v": 20}
        ]));
        assert!(
            e.insert_write_keys(&req).is_empty(),
            "部分覆盖比不覆盖危险：任一行缺 PK 必须整语句退回保守（空切片）"
        );
    }

    #[test]
    fn arrow_payload_is_conservative() {
        let e = executor();
        // Arrow 载荷行集未解码：data_array() 为空不代表无写入（CTAS 直灌路径）
        let mut req = ins_req(serde_json::json!({}));
        req.data_arrow = Some("ZmFrZQ==".into());
        assert!(
            e.insert_write_keys(&req).is_empty(),
            "arrow 载荷写集不可见 → 保守排队"
        );
    }

    #[test]
    fn string_pk_is_conservative() {
        let e = executor();
        // 非 i64 主键（String PK）：键实际取自 next_auto_id（insert 主链 F1 注）
        let req = ins_req(serde_json::json!([{"id": "abc", "v": 10}]));
        assert!(
            e.insert_write_keys(&req).is_empty(),
            "非 i64 主键不可提取 → 保守排队"
        );
    }
}

// ═══ F64 列字符串值 PG cast 契约（plan63 批 I，2026-10-18）═══
// 三态：带空白数字串矫正入列 / 坏数字串报错拒行 / inf-nan 保字符串走读侧归一。
// 实锚 float8.slt（'  0.0 ' 得 0；'5.0.0' 拒行）与 DuckDB infinity_test
// （'INF' 直产 F64(inf) 绕开 serde_json 非有限折叠）。
#[cfg(test)]
mod f64_string_cast_tests {
    use super::*;
    use std::sync::Arc;

    fn executor_f64() -> DsqpExecutor {
        let storage = Arc::new(pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap());
        let e = DsqpExecutor::new(storage);
        e.entity_graph.insert(
            "f8".into(),
            crate::entity::EntityDef {
                table_name: "f8".into(),
                fields: vec![
                    crate::entity::FieldDef {
                        name: "id".into(),
                        field_type: crate::entity::FieldType::I64,
                        primary_key: true,
                        auto_increment: true,
                        ..Default::default()
                    },
                    crate::entity::FieldDef {
                        name: "v".into(),
                        field_type: crate::entity::FieldType::F64,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
        );
        let _ = e.storage.create_table(&e.entity_graph.get("f8").unwrap());
        e
    }

    #[test]
    fn padded_numeric_string_inserts_as_number() {
        let e = executor_f64();
        let req = DsqpRequest {
            operation: crate::protocol::operation::DsqpOperation::Insert,
            table: "f8".into(),
            data: serde_json::json!({"id": 1, "v": "    0.0   "}),
            ..Default::default()
        };
        assert!(e.execute_insert(&req).is_ok(), "带空白数字串应按 PG cast 矫正入列");
        let rows = e.storage.scan("f8").unwrap();
        assert!(
            matches!(rows[0].values[1], pks_common::value::CompactValue::F64(f) if f == 0.0),
            "落库形态应为 F64(0.0)，got {:?}",
            rows[0].values[1]
        );
    }

    #[test]
    fn garbage_numeric_string_is_rejected() {
        let e = executor_f64();
        for bad in ["5.0.0", "5 . 0", "    - 3", "123           5"] {
            let req = DsqpRequest {
                operation: crate::protocol::operation::DsqpOperation::Insert,
                table: "f8".into(),
                data: serde_json::json!({"id": 1, "v": bad}),
                ..Default::default()
            };
            let r = e.execute_insert(&req);
            assert!(
                r.is_err(),
                "坏数字串 {bad:?} 必须拒行（PG invalid input syntax），got ok"
            );
        }
        let rows = e.storage.scan("f8").unwrap();
        assert!(rows.is_empty(), "拒行后表应无假 NULL 行，got {} 行", rows.len());
    }

    #[test]
    fn inf_string_bypasses_rejection() {
        // DuckDB infinity_test 契约（2026-09-13）：'INF'/'-INF'/'NaN' 保字符串
        // 落库，读侧归一直产 F64(±inf)——不能被坏串拒行误伤
        let e = executor_f64();
        for (i, (s, expect)) in [("INF", f64::INFINITY), ("-INF", f64::NEG_INFINITY)]
            .into_iter()
            .enumerate()
        {
            let req = DsqpRequest {
                operation: crate::protocol::operation::DsqpOperation::Insert,
                table: "f8".into(),
                data: serde_json::json!({"id": i as i64 + 1, "v": s}),
                ..Default::default()
            };
            assert!(e.execute_insert(&req).is_ok(), "{s} 不应被拒（非有限家族）");
            let rows = e.storage.scan("f8").unwrap();
            // scan 行序不保证插入序——按本条 id 定位（id 列在 values[0]）
            let this = rows
                .iter()
                .find(|r| matches!(r.values[0], pks_common::value::CompactValue::I64(id) if id == i as i64 + 1))
                .unwrap_or_else(|| panic!("id={} 行未落库", i + 1));
            assert!(
                matches!(this.values[1], pks_common::value::CompactValue::F64(f) if f == expect),
                "{s} 读侧应归一 F64({expect})，got {:?}",
                this.values[1]
            );
        }
    }
}

/// plan71 P0-④：range 文本装载归一化（与 pks-sql-compat
/// normalize_range_text 同源——executor 无该依赖，内联）：
/// `[, 5)`→`[,5)`、`[3,]`→`[3,)`、去界内空白；解析失败原样返回。
/// plan71 零查询解锁⑦扩展：multirange 文本 `{…}`——内层逐 range 归一
///（去空白/无穷界括号规范/empty 剔除），外壳保留 `{…}`（相邻合并是
/// 语义级操作，装载层只做形态归一）。
fn normalize_range_value(s: &str) -> String {
    let t = s.trim();
    // multirange 外壳：{} 包裹的逗号序列（元素含括号组，括号内逗号不算）
    if t.starts_with('{') && t.ends_with('}') && t.len() >= 2 {
        let inner = &t[1..t.len() - 1];
        if inner.trim().is_empty() {
            return "{}".to_string();
        }
        let mut parts: Vec<String> = Vec::new();
        let mut depth = 0i32;
        let mut start = 0usize;
        let bytes = inner.as_bytes();
        for (i, &c) in bytes.iter().enumerate() {
            match c {
                b'(' | b'[' => depth += 1,
                b')' | b']' => depth -= 1,
                b',' if depth == 0 => {
                    let seg = inner[start..i].trim();
                    let norm_seg = normalize_range_value(seg);
                    if norm_seg.eq_ignore_ascii_case("empty") || norm_seg.is_empty() {
                        // empty 元素剔除（PG multirange 不含空区间）
                    } else {
                        parts.push(norm_seg);
                    }
                    start = i + 1;
                }
                _ => {}
            }
        }
        let last = inner[start..].trim();
        let norm_last = normalize_range_value(last);
        if !(norm_last.eq_ignore_ascii_case("empty") || norm_last.is_empty()) {
            parts.push(norm_last);
        }
        return format!("{{{}}}", parts.join(","));
    }
    let b = t.as_bytes();
    if t.eq_ignore_ascii_case("empty") || b.len() < 3 {
        return s.to_string();
    }
    let lo_inc = matches!(b[0], b'[');
    let up_inc = matches!(b[b.len() - 1], b']');
    // 顶层逗号分割（跳过引号内）
    let mut depth_quote = false;
    let mut split = None;
    for i in 1..b.len() - 1 {
        match b[i] {
            b'"' => depth_quote = !depth_quote,
            b',' if !depth_quote => {
                split = Some(i);
                break;
            }
            _ => {}
        }
    }
    let Some(sp) = split else {
        return s.to_string();
    };
    let trim_bound = |v: &str| -> String {
        let v = v.trim();
        if v.starts_with('"') && v.ends_with('"') && v.len() >= 2 {
            v.to_string() // 引号界值保留（text 域）
        } else {
            v.to_string()
        }
    };
    let lo = trim_bound(&t[1..sp]);
    let hi = trim_bound(&t[sp + 1..b.len() - 1]);
    // 无穷界括号归一（PG 渲染语义，rangetypes.out 铁证：`[,)`/`[3,]` 装载
    // 渲染 `(,)`/`[3,)`——无穷界上含/闭标记无意义，恒渲染开括号；源字面
    // 的 `[`/`]` 被归一掉）。plan71 零查询解锁②修正：下界无穷同样归一。
    let hi_bracket = if hi.is_empty() { ')' } else if up_inc { ']' } else { ')' };
    let lo_bracket = if lo.is_empty() { '(' } else if lo_inc { '[' } else { '(' };
    format!("{lo_bracket}{lo},{hi}{hi_bracket}")
}
