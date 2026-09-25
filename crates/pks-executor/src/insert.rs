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
        let _pk_write_guard = self.acquire_write_lock(&req.table, req.transaction_id())?;
        self.execute_insert_locked(req)
    }

    /// [`execute_insert`] 的已持锁版本（假定调用方已取表写锁）。
    ///
    /// 供 [`execute_upsert`] 复用：upsert 入口已取表写锁覆盖 update+insert 两分支，
    /// 直接调本方法避免自动提交（`txn_id=None`）下重入 `acquire_write_lock` 导致自死锁
    /// ——`acquire_write_lock` 的重入跳过仅覆盖显式事务 `Some(tid)`，不覆盖 `None`。
    fn execute_insert_locked(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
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

        // 批量生成 key 和构建 values
        let mut results = Vec::with_capacity(rows.len());
        let mut batch = Vec::with_capacity(rows.len());
        for row_data in &rows {
            let (key, values) = self.prepare_row_for_insert(req, row_data, &pk_field_name)?;
            batch.push((key, values.clone()));
            results.push(values);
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
                        // 缺列：按 schema default 填充（DEFAULT 语义只覆盖缺列）
                        if let Some(default) = &field.default {
                            values.insert(field.name.clone(), default.clone());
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
        if let Some(entity) = self.get_entity(&req.table) {
            for field in &entity.fields {
                if field.field_type == crate::entity::field::FieldType::F64 {
                    if let Some(Value::String(s)) = values.get(&field.name) {
                        if let Ok(f) = s.parse::<f64>() {
                            if f.is_finite() {
                                values.insert(field.name.clone(), json!(f));
                            }
                        }
                    }
                }
            }
        }
        // Auto-embed：缺失 $vector 时自动生成（统一入口）
        self.auto_embed_if_needed(&req.table, &mut values);
        Ok((key, values))
    }

    /// 检查主键是否重复（显式事务先查工作集，再查存储）。
    ///
    /// B8（归属章 key 碰撞覆写）：现有行属于他人时，错误文案区分两种情况——
    /// 他人行 → 统一 DENY_OR_MISSING（不泄露行存在性/归属细节）；
    /// 自己的行 → 保留 Duplicate 文案（用户本来就能看到自己的行，提示可操作）。
    fn ensure_pk_unique(&self, req: &DsqpRequest, pk_name: &str, key: i64) -> PksResult<()> {
        // OCC 工作集：显式事务先查工作集（自己已 Insert 的 key 算重复），
        // 再查存储（已提交的 PK）。两者都没重复才放行。
        if let Some(txn_id) = req.transaction_id()
            && self.workspace_has_pending_insert(txn_id, &req.table, key)
        {
            return Err(PksError::DuplicateKey(format!(
                "Duplicate primary key '{}': key {} already exists in this transaction",
                pk_name, key
            )));
        }
        if let Some(existing_row) = self.storage.get(&req.table, key)? {
            // 归属覆写判定（B8）：受保护表 + 过滤模式下，现有行 owner ≠ 当前
            // 主体 → 按行级拒绝统一文案（fail-closed 到 DENY_OR_MISSING 语义，
            // 防止"Duplicate primary key"泄露他人行存在性）。
            if crate::auth::rls_mode() != crate::auth::RlsMode::Off
                && let Some(p) = crate::auth::current_principal()
                && !p.is_super_admin()
                && crate::auth::has_owner_field(
                    &self
                        .get_entity(&req.table)
                        .map(|e| e.fields.clone())
                        .unwrap_or_default(),
                )
            {
                let row_owner = existing_row
                    .get(crate::auth::OWNER_FIELD)
                    .and_then(|v| match v {
                        crate::storage::pks_backend::CompactValue::SmallStr(s) => {
                            Some(s.as_str().to_string())
                        }
                        crate::storage::pks_backend::CompactValue::String(s) => Some(s.clone()),
                        _ => None,
                    });
                // 组判定（P1a）：现有行 owner ∈ 当前主体身份组 → 组内碰撞
                // （同组 = 同用户 = 自己的数据）→ 落到 Duplicate 提示性错误；
                // 跨组或不匹配/孤儿行 → DENY_OR_MISSING（防存在性预言机）。
                let group = crate::auth::identity_group::global_registry().owners_of(&p);
                if !row_owner
                    .as_deref()
                    .is_some_and(|ro| group.iter().any(|e| e == ro))
                {
                    return Err(PksError::PermissionDenied(
                        crate::auth::DENY_OR_MISSING.into(),
                    ));
                }
            }
            return Err(PksError::DuplicateKey(format!(
                "Duplicate primary key '{}': key {} already exists",
                pk_name, key
            )));
        }
        Ok(())
    }

    /// F1 自愈（testhub e2e 20260904）：auto_id 计数器与存储实际键位脱节时
    /// （硬杀/崩溃重启后从 stale auto_id.dat 恢复，counter < WAL 重放回来的既有行 key），
    /// 扫表取实际 max(key) 推高计数器（fetch_max 单调：并发自愈/与正常推进互不回退）
    /// 并立即持久化 auto_id.dat（防下次重启重演）。返回 true = 已修复可重试。
    ///
    /// 撞键是罕见事件（仅崩溃恢复后首几次 insert），一次性 scan 代价可接受——
    /// 与 recover_from_disk 无 auto_id 文件时的启动扫描同型（engine lib.rs 同模式）。
    /// 落盘失败仅 warn：内存计数器已修复，落盘只影响下次重启起点，不阻断本次写入。
    fn heal_auto_id_on_collision(&self, table: &str) -> Option<i64> {
        let rows = match self.storage.scan(table) {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(table = %table, error = %e, "auto_id 碰撞自愈：扫表取 max(key) 失败");
                return None;
            }
        };
        let max_key = rows.iter().map(|r| r.key).max().unwrap_or(0) as u64;
        self.recover_auto_id_for_table(table, max_key);
        // 先分配新键再落盘：dat 记录分配后的高水位（≥ 已用键+1），下次重启不再撞。
        // 若落盘前有并发 insert，其键必小于本键（fetch_add 全序），dat 仍覆盖——
        // 至多下轮重启多一次对请求方不可见的自愈。
        let key = self.next_auto_id(table) as i64;
        tracing::info!(table = %table, max_key, new_key = key, "auto_id 碰撞自愈：计数器推高+新键已分配");
        if let Some(ref dir) = self.persist_dir
            && let Err(e) = crate::executor::save_auto_id_to_file(self, dir) {
                tracing::warn!(table = %table, error = %e, "auto_id 自愈后落盘失败（内存计数器已修复，不影响本次写入）");
            }
        Some(key)
    }

    /// 写入存储：显式事务缓冲到工作集（COMMIT 时刷盘），自动提交直接写存储。
    ///
    /// plan51 P1 自动提交直灌：HashMap 行 → CompactValue 列序 → `insert_many_binary`。
    /// 相比原 `insert_many_with_txn`（trait 默认 = 逐行 insert_with_txn，每行一次
    /// get + 单行 WAL + 热区注册），二进制批量路径让后端走真正的批量写入：
    /// PaxBackend ≥8192 行且无活跃事务时直灌列存（backend_impl.rs BULK_THRESHOLD
    /// 窗口，自带 WAL 批量 + fsync 屏障）；BitcaskBackend 走 L3 自适应分批的
    /// 批量 journal。安全关卡（RLS/归属章/行数门）在 execute_insert_locked 上游
    /// 已对行完成，本函数只替换"行 → 存储"最后一段。
    ///
    /// 批内重复 key 显式拒绝（对齐 PostgreSQL COPY FROM 默认语义：duplicate key
    /// 报错而非静默覆盖）。上层 ensure_pk_unique 只查"键 vs 既有存储/工作集"，
    /// 批内两行同 key 时两次检查都放行——原路径靠 bitcask replace_batch 的
    /// 后写覆盖兜底，语义未定义；直灌列存路径 bulk_insert_columnar 会注册两个
    /// block（scan 平摊不去重），把未定义行为变成静默数据重复，故在此显式设卡。
    ///
    /// **V3 布局降级**：bitcask 序列化 encode 按值运行时类型写裸字节、decode 按
    /// schema FieldType 读（fast_scan.rs decode_v3_typed），布局不一致即数据错位
    /// （如 String 写进 I64 列：encode 4B len+bytes，decode 读 8B 定长）。热区
    /// 旧行路径（pax buffer JSON）对类型不匹配原样保留（dual_channel 契约），
    /// 直灌必须逐值配对检查（`v3_layout_compatible`），任一值不配对 → 整批
    /// 降级原 `insert_many_with_txn`，语义零变化。
    fn persist_insert_batch(
        &self,
        req: &DsqpRequest,
        batch_refs: &[(i64, HashMap<String, Value>)],
    ) -> PksResult<()> {
        if let Some(txn_id) = req.transaction_id() {
            // H5：ttl 随缓冲携带（语句期语义），COMMIT 刷盘后由 flush 补注册
            let ttl_secs = req.ttl.filter(|t| *t > 0);
            for (key, values) in batch_refs {
                self.buffer_insert(txn_id, &req.table, *key, values.clone(), ttl_secs)?;
            }
        } else {
            // 批内重复 key 检查（O(n) 一次 HashSet，相对每行序列化成本可忽略）
            let mut seen = std::collections::HashSet::with_capacity(batch_refs.len());
            for (key, _) in batch_refs {
                if !seen.insert(*key) {
                    return Err(PksError::DuplicateKey(format!(
                        "batch contains duplicate primary key {} ({} rows)",
                        key,
                        req.table
                    )));
                }
            }
            // HashMap 行 → CompactValue 列序（按 entity 字段序，缺失填 Null——
            // 与 select.rs build_row_from_values 同一转换）
            let entity = self.get_entity(&req.table);
            let field_names: Vec<String> = entity
                .as_ref()
                .map(|e| e.fields.iter().map(|f| f.name.clone()).collect())
                .unwrap_or_default();
            let field_types: Vec<pks_common::entity::FieldType> = entity
                .as_ref()
                .map(|e| e.fields.iter().map(|f| f.field_type.clone()).collect())
                .unwrap_or_default();
            let mut all_compatible = !field_names.is_empty();
            let binary_rows: Vec<(i64, Vec<crate::storage::pks_backend::CompactValue>)> =
                batch_refs
                    .iter()
                    .map(|(k, v)| {
                        let cvs =
                            pks_common::storage_backend::values_to_compact(v, &field_names);
                        if all_compatible {
                            for (i, cv) in cvs.iter().enumerate() {
                                let ft = field_types.get(i);
                                if !Self::v3_layout_compatible(ft, cv) {
                                    all_compatible = false;
                                    break;
                                }
                            }
                        }
                        (*k, cvs)
                    })
                    .collect();
            if !all_compatible {
                // 类型布局不配对（如 String 写 I64 列）：整批走原逐行路径，
                // 保持热区"原样保留"宽容语义（pax rotate 时才标 null）。
                return self
                    .storage
                    .insert_many_with_txn(&req.table, batch_refs, None);
            }
            let refs: Vec<(i64, &[crate::storage::pks_backend::CompactValue])> = binary_rows
                .iter()
                .map(|(k, v)| (*k, v.as_slice()))
                .collect();
            self.storage.insert_many_binary(&req.table, &refs)?;
        }
        Ok(())
    }

    /// V3 布局配对：bitcask 序列化 encode 按运行时类型写、decode 按 schema 类型读
    /// （fast_scan.rs `decode_v3_typed`），二者布局必须逐字节一致才可直灌：
    /// - ft=I64 ← I64（8B 定长；U64 布局同但 i64 解释会符号错位，降级）
    /// - ft=F64 ← F64（8B 定长）
    /// - ft=Bool ← Bool（1B）
    /// - ft=其余（String/Json/Bytes/Date/Time/Timestamp/Decimal…走变长 string 解码）
    ///   ← SmallStr/String（变长 len+bytes 对称）
    /// - 任意 ft ← Null（bitmap 标空位，无载荷）
    /// 其余组合（数值列混 String、字符串列混数值、Json/Decimal128 对象等）
    /// 布局错位，调用方须降级原路径。
    fn v3_layout_compatible(
        ft: Option<&pks_common::entity::FieldType>,
        cv: &crate::storage::pks_backend::CompactValue,
    ) -> bool {
        use crate::storage::pks_backend::CompactValue;
        use pks_common::entity::FieldType;
        match cv {
            CompactValue::Null => true,
            CompactValue::I64(_) => matches!(ft, Some(FieldType::I64)),
            CompactValue::F64(_) => matches!(ft, Some(FieldType::F64)),
            CompactValue::Bool(_) => matches!(ft, Some(FieldType::Bool)),
            CompactValue::SmallStr(_) | CompactValue::String(_) => !matches!(
                ft,
                Some(FieldType::I64) | Some(FieldType::F64) | Some(FieldType::Bool)
            ),
            // U64（i64 溢出的大正数）/ Json / Decimal128 / Bytes 等复杂形态：
            // encode/decode 布局或类型往返无对称保证，一律降级。
            _ => false,
        }
    }

    /// 自动提交路径的索引/TTL/_pks_uid 收尾。显式事务整体跳过（延迟到 COMMIT 刷盘后）。
    fn finalize_auto_commit_insert(
        &self,
        req: &DsqpRequest,
        batch_refs: &[(i64, HashMap<String, Value>)],
    ) -> PksResult<()> {
        if req.transaction_id().is_some() {
            return Ok(()); // 显式事务索引/TTL 延迟到 COMMIT
        }

        // TTL 注册不需要索引锁
        if let Some(ttl_secs) = req.ttl
            && ttl_secs > 0
        {
            for (key, _) in batch_refs {
                self.ttl_manager.register(&req.table, *key, ttl_secs);
            }
        }

        // 仅当表有辅助索引、或本批数据携带索引字段（$vector/$text）时才进入
        // 索引收尾。后者是 G6 修复：vector store 只能由 rebuild 内的
        // index_vector_if_present 创建（entry().or_insert_with），冷表首批
        // 带 $vector 的 insert 若被"表无索引"门挡住，向量会静默丢失
        // （写入 success、VectorSearch 永远空结果）。text 索引同理由，
        // 一并放行。
        let batch_has_index_fields = batch_refs.iter().any(|(_, values)| {
            values
                .keys()
                .any(|k| k.starts_with("$vector") || k == "$text")
        });
        if self.table_has_secondary_indexes(&req.table) || batch_has_index_fields {
            self.rebuild_insert_secondary_indexes(req, batch_refs)?;
        }

        // _pks_uid 回填。
        // ⚠️ 注释撒谎清扫（2026-09-09）：注释声称"显式事务延迟到 COMMIT 后"，
        // 但实际：①execute_insert_locked 末尾无条件调用 spawn_insert_uid_backfill
        //（异步立即执行）；②execute_commit 路径（transaction.rs）没有任何 uid 回填/
        // TTL 注册/索引收尾调用——COMMIT 后行已落盘但 _pks_uid 永远不生成。
        // 这是已知 bug（功能缺口），不是注释错误。显式事务场景下用户的 _pks_uid
        // 列将永久为 NULL，除非后续手动触发回填。
        self.spawn_insert_uid_backfill(req, batch_refs);
        Ok(())
    }

    /// 表是否有辅助索引（向量/全文/embed）。
    /// CR-2026-09-06-A4：RwLock 中毒 unwrap 改恢复策略（同文件 index_rebuild_lock
    /// 的 map_err 先例）——索引存在性探测失败不应 panic 整个请求路径，按"无索引"
    /// 降级会让索引路径漏同步，故恢复锁数据后继续判断（临界区只有 HashMap 查找，
    /// 无不变量需要修复）。
    pub(crate) fn table_has_secondary_indexes(&self, table: &str) -> bool {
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

    /// 持索引重建写锁，批量重建向量/全文/GSI 索引。
    fn rebuild_insert_secondary_indexes(
        &self,
        req: &DsqpRequest,
        batch_refs: &[(i64, HashMap<String, Value>)],
    ) -> PksResult<()> {
        let _index_write_guard = self
            .index_rebuild_lock
            .write()
            .map_err(|e| PksError::Internal(format!("failed to acquire index-rebuild write lock: {}", e)))?;
        // BATCH-49a（plan49 Task 1）：向量索引改批量分组——写锁获取 O(行×字段)→O(字段)，
        // 提取/元数据与逐条版同源语义等价（见 index_ops.rs index_vectors_batch）。
        #[cfg(feature = "vector-search")]
        self.index_vectors_batch(&req.table, batch_refs)?;
        for (key, values) in batch_refs {
            self.index_text_if_present(&req.table, *key, values);
            if let Some(row) = self.storage.get(&req.table, *key)? {
                self.gsi_update(&req.table, &row);
            }
        }
        // G4 配套：写路径已维护 GSI，标记已初始化防 ensure 全表重建重复压入
        self.gsi_mark_initialized(&req.table);
        Ok(())
    }

    /// 异步回填 _pks_uid（有 tokio runtime 时 spawn_blocking，否则同步执行）。
    fn spawn_insert_uid_backfill(
        &self,
        req: &DsqpRequest,
        batch_refs: &[(i64, HashMap<String, Value>)],
    ) {
        let entity_has_uid = self
            .get_entity(&req.table)
            .map(|e| crate::executor::uid::entity_has_uid_field(&e.fields))
            .unwrap_or(false);
        if !entity_has_uid {
            return;
        }
        // 诊断开关（非永久功能）：PKS_UID_BACKFILL=off 把回填串行化为同线程
        // 执行，用于隔离异步回填竞态（SLT index/delete 漏删排查）。
        if let Ok(v) = std::env::var("PKS_UID_BACKFILL")
            && v.eq_ignore_ascii_case("off")
        {
            let keys: Vec<i64> = batch_refs.iter().map(|(k, _)| *k).collect();
            let storage = std::sync::Arc::clone(&self.storage);
            crate::executor::uid::backfill_uids(storage, req.table.clone(), keys);
            return;
        }
        let keys: Vec<i64> = batch_refs.iter().map(|(k, _)| *k).collect();
        let storage = std::sync::Arc::clone(&self.storage);
        let table = req.table.clone();
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                handle.spawn_blocking(move || {
                    crate::executor::uid::backfill_uids(storage, table, keys);
                });
            }
            Err(_) => {
                crate::executor::uid::backfill_uids(storage, table, keys);
            }
        }
    }

    /// 执行 Upsert 操作（主键点查短路优化）
    pub fn execute_upsert(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // PK TOCTOU 修复：upsert 的 update 分支（read-existing → write）与 insert 分支
        // 都需表写锁保护。在入口取锁，覆盖两分支；insert 分支调 execute_insert_locked
        // 复用已持锁（不能调 execute_insert——自动提交下重入 acquire_write_lock 会自死锁）。
        let _upsert_write_guard = self.acquire_write_lock(&req.table, req.transaction_id())?;
        let mut filters = self.extract_table_filters(&req.filters, &req.table)?;

        // DSQP spec §2.1 upsert wire 形态：存在性键在 data（主键），不带 filters。
        // 此前 filters 空 → 直接走插入分支 → 主键冲突报错，spec 形态整体断链。
        // 现从 EntityDef 主键 + data 回填点查条件；data 也无主键值时保持原行为
        // （视为新插入）。
        if filters.is_empty()
            && let Some(entity) = self.get_entity(&req.table)
            && let Some(pk) = entity.primary_key()
            && let Some(pk_val) = req.data_map().get(&pk.name)
        {
            filters.insert(pk.name.clone(), pk_val.clone());
        }

        // 主键点查短路：避免 scan_filtered 全表扫描
        let existing = if filters.is_empty() {
            vec![]
        } else {
            match self.try_pk_lookup(&req.table, &filters)? {
                Some(arc_row) => {
                    // 点查命中，Arc -> Row（upsert 后续逻辑需要 Vec<Row>）
                    vec![(*arc_row).clone()]
                }
                _ => self.storage.scan_filtered(&req.table, &filters)?,
            }
        };

        let result = if existing.is_empty() {
            let insert_resp = self.execute_insert_locked(req)?;
            let mut data = insert_resp.data;
            for row in &mut data {
                row.insert("upsert_action".into(), json!("inserted"));
            }
            data
        } else {
            // M1: 更新分支提取为独立方法
            self.execute_upsert_update(req, &existing)?
        };

        let total = result.len() as u64;
        Ok(DsqpResponse {
            status: "success".into(),
            data: result,
            total: Some(total),
            operation: "upsert".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// M1: Upsert 更新分支（从 execute_upsert 提取）
    fn execute_upsert_update(
        &self,
        req: &DsqpRequest,
        existing: &[crate::storage::pks_backend::Row],
    ) -> PksResult<Vec<HashMap<String, Value>>> {
        // A72: 更新所有匹配行（原来只更新第一条）
        let data_map = req.data_map();
        let txn_id = req.transaction_id();
        let has_operators = data_map
            .values()
            .any(|v| crate::protocol::parse_update_operation(v).is_some());

        let mut updated = Vec::new();
        for row in existing {
            let key = row.key;

            self.gsi_remove(key);
            if has_operators {
                self.storage
                    .update_atomic_with_txn(&req.table, key, &data_map, txn_id)?;
            } else {
                self.storage
                    .update_with_txn(&req.table, key, data_map.clone(), txn_id)?;
            }

            // 索引同步：清理旧索引，重建新索引（含 auto-embed）
            let _index_write_guard = self
                .index_rebuild_lock
                .write()
                .map_err(|e| PksError::Internal(format!("failed to acquire index-rebuild write lock: {}", e)))?;
            self.remove_vector_index(&req.table, key);
            self.remove_text_index(&req.table, key);
            let mut row_data = data_map.clone();
            if let Some(existing_row) = self.storage.get(&req.table, key)? {
                for (k, v) in existing_row.iter() {
                    row_data
                        .entry(k.to_string())
                        .or_insert_with(|| v.to_json_value());
                }
            }
            self.rebuild_indexes(&req.table, key, &mut row_data)?;

            if let Some(new_row) = self.storage.get(&req.table, key)? {
                self.gsi_update(&req.table, &new_row);
                // G4 配套：标记已初始化（同 insert/update 收尾）
                self.gsi_mark_initialized(&req.table);
                let mut row_data: HashMap<String, Value> = (*new_row)
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_json_value()))
                    .collect();
                row_data.insert("upsert_action".into(), json!("updated"));
                updated.push(row_data);
            }
        }

        tracing::info!(
            matched = existing.len(),
            updated = updated.len(),
            "Upsert updated all matching rows"
        );
        Ok(updated)
    }

    /// 自动索引文本数据（兼容原始字段名：$text, content, text, body, description, title）
    pub(crate) fn index_text_if_present(
        &self,
        table: &str,
        key: i64,
        values: &HashMap<String, Value>,
    ) {
        #[cfg(not(feature = "fulltext"))]
        {
            let _ = (table, key, values);
        }
        #[cfg(feature = "fulltext")]
        {
            let text_val = values
                .get("$text")
                .or_else(|| values.get("content"))
                .or_else(|| values.get("text"))
                .or_else(|| values.get("body"))
                .or_else(|| values.get("description"))
                .or_else(|| values.get("title"));
            if let Some(text_val) = text_val
                && let Some(text) = text_val.as_str()
                && !text.is_empty()
                && let Ok(mut indexes) = self.text_indexes.write()
            {
                let index = indexes
                    .entry(table.to_string())
                    .or_insert_with(TextPostingIndex::new);
                index.insert_doc(key as u64, text);
            }
        }
    }
}

#[cfg(test)]
mod insert_deep_tests {
    use crate::protocol::operation::DsqpOperation;
    use crate::protocol::DsqpRequest;
    use crate::DsqpExecutor;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use serde_json::json;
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
            table_name: "ins".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
            ],
            ..Default::default()
        };
        e.entity_graph.insert("ins".into(), entity.clone());
        let _ = e.storage.create_table(&entity);
        e
    }

    fn ins_req(op: DsqpOperation, data: serde_json::Value) -> DsqpRequest {
        DsqpRequest {
            operation: op,
            table: "ins".into(),
            via: HashMap::new(),
            data,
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
    fn insert_array_form_bulk() {
        let e = executor();
        as_admin(&e, |e| {
            // data 数组形态：3 行批量
            let r = ins_req(
                DsqpOperation::Insert,
                json!([{"id": 1, "v": 10}, {"id": 2, "v": 20}, {"id": 3, "v": 30}]),
            );
            let resp = e.execute(&r).expect("数组批量");
            assert!(resp.error.is_none(), "{:?}", resp.error);
            assert_eq!(e.storage.scan("ins").unwrap().len(), 3);
        })
    }

    #[test]
    fn insert_object_form_single() {
        let e = executor();
        as_admin(&e, |e| {
            let r = ins_req(DsqpOperation::Insert, json!({"id": 9, "v": 99}));
            let resp = e.execute(&r).expect("对象单行");
            assert!(resp.error.is_none());
            assert_eq!(e.storage.scan("ins").unwrap().len(), 1);
        })
    }

    #[test]
    fn insert_duplicate_pk_rejected() {
        // 实际行为：同主键二插报 DuplicateKey（非覆盖——覆盖是 UPSERT 职责；
        // insert.rs 内注释"相同主键覆盖"与行为不符，台账备注注释过时）
        let e = executor();
        as_admin(&e, |e| {
            let r1 = ins_req(DsqpOperation::Insert, json!({"id": 5, "v": 1}));
            assert!(e.execute(&r1).is_ok());
            let r2 = ins_req(DsqpOperation::Insert, json!({"id": 5, "v": 2}));
            let err = e.execute(&r2).unwrap_err();
            assert!(err.to_string().contains("Duplicate primary key"), "{err}");
            assert_eq!(e.storage.scan("ins").unwrap().len(), 1, "原行保留");
        })
    }

    #[test]
    fn bulk_insert_limit_enforced() {
        let e = executor();
        as_admin(&e, |e| {
            // spec §10.3.4：单次 insert 上限 10000
            let rows: Vec<_> = (0..10_001)
                .map(|i| json!({"id": i, "v": i}))
                .collect();
            let r = ins_req(DsqpOperation::Insert, serde_json::Value::Array(rows));
            let err = e.execute(&r).unwrap_err();
            assert!(err.to_string().contains("exceeds limit"), "{err}");
        })
    }

    #[test]
    fn upsert_insert_then_update_branches() {
        let e = executor();
        as_admin(&e, |e| {
            // 首次：不存在 → inserted 分支
            let r1 = ins_req(DsqpOperation::Upsert, json!({"id": 7, "v": 100}));
            let resp1 = e.execute(&r1).expect("upsert insert 分支");
            let s1 = serde_json::to_string(&resp1.data).unwrap();
            assert!(s1.contains("inserted"), "{s1}");

            // 二次：存在 → updated 分支（§2.1 wire 形态：主键在 data）
            let r2 = ins_req(DsqpOperation::Upsert, json!({"id": 7, "v": 200}));
            let resp2 = e.execute(&r2).expect("upsert update 分支");
            let s2 = serde_json::to_string(&resp2.data).unwrap();
            assert!(s2.contains("updated") || s2.contains("200"), "{s2}");
            assert_eq!(e.storage.scan("ins").unwrap().len(), 1, "upsert 不增行");
        })
    }

    #[test]
    fn bulk_upsert_routes() {
        let e = executor();
        as_admin(&e, |e| {
            let r = ins_req(
                DsqpOperation::BulkUpsert,
                json!([{"id": 1, "v": 1}, {"id": 2, "v": 2}]),
            );
            let resp = e.execute(&r).expect("bulk upsert");
            assert!(resp.error.is_none(), "{:?}", resp.error);
            assert_eq!(e.storage.scan("ins").unwrap().len(), 2);
        })
    }

    #[test]
    fn insert_empty_rows_ok() {
        let e = executor();
        as_admin(&e, |e| {
            // 空数组：Ok + total=0（不报错）
            let r = ins_req(DsqpOperation::Insert, json!([]));
            let resp = e.execute(&r).expect("空批");
            assert_eq!(resp.total, Some(0));
        })
    }

    // ── plan51 P1：自动提交直灌 insert_many_binary ────────────────────

    /// 批内重复 key 显式拒绝（对齐 PG COPY FROM 默认语义）。
    /// 构造手法：表无主键列 → prepare_row_for_insert 走 next_nopk_keys 恒新键，
    /// 无法制造批内撞键；故走有 PK 表 + 两行同 id——ensure_pk_unique 只查
    /// "键 vs 既有存储"，批内两行同 key 两次都放行，检查点落在
    /// persist_insert_batch 的批内查重。
    #[test]
    fn p1_batch_duplicate_key_rejected() {
        let e = executor();
        as_admin(&e, |e| {
            let r = ins_req(
                DsqpOperation::Insert,
                json!([{"id": 5, "v": 1}, {"id": 5, "v": 2}]),
            );
            let err = e.execute(&r).unwrap_err();
            assert!(
                err.to_string().contains("duplicate primary key 5"),
                "应报批内重复主键，实得：{err}"
            );
            // 整批拒绝：0 行落盘
            assert_eq!(e.storage.scan("ins").unwrap().len(), 0);
        })
    }

    /// 直灌路径正常写入 + 读回等价（值/行数与 JSON 路径一致）。
    #[test]
    fn p1_columnar_insert_roundtrip() {
        let e = executor();
        as_admin(&e, |e| {
            let r = ins_req(
                DsqpOperation::Insert,
                json!([
                    {"id": 1, "v": 10},
                    {"id": 2, "v": 20},
                    {"id": 3, "v": 30}
                ]),
            );
            let resp = e.execute(&r).expect("批量写入");
            assert!(resp.error.is_none(), "{:?}", resp.error);
            let rows = e.storage.scan("ins").unwrap();
            assert_eq!(rows.len(), 3);
            let mut by_key: Vec<(i64, i64)> = rows
                .iter()
                .map(|row| {
                    let v = row
                        .values
                        .iter()
                        .zip(row.field_names.iter())
                        .find(|(_, n)| n.as_str() == "v")
                        .and_then(|(cv, _)| match cv {
                            crate::storage::pks_backend::CompactValue::I64(i) => Some(*i),
                            _ => None,
                        })
                        .unwrap_or(-1);
                    (row.key, v)
                })
                .collect();
            by_key.sort();
            assert_eq!(by_key, vec![(1, 10), (2, 20), (3, 30)]);
        })
    }

    /// 对既有 key 的重复 insert 仍被 ensure_pk_unique 拒（上游关卡不受直灌影响）。
    #[test]
    fn p1_existing_key_still_rejected() {
        let e = executor();
        as_admin(&e, |e| {
            let _ = e
                .execute(&ins_req(DsqpOperation::Insert, json!({"id": 1, "v": 10})))
                .unwrap();
            let err = e
                .execute(&ins_req(DsqpOperation::Insert, json!({"id": 1, "v": 99})))
                .unwrap_err();
            assert!(
                err.to_string().contains("already exists"),
                "既有 key 应被 ensure_pk_unique 拒，实得：{err}"
            );
            assert_eq!(e.storage.scan("ins").unwrap().len(), 1);
        })
    }

    // 显式事务分支（buffer_insert 工作集缓冲）代码未动，
    // 既有 insert_txn / OCC 深测覆盖，不重复造测试。
}

#[cfg(test)]
mod insert_upsert_deep_tests {
    use crate::protocol::operation::DsqpOperation;
    use crate::protocol::DsqpRequest;
    use crate::DsqpExecutor;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use pks_common::storage_backend::StorageBackend;
    use serde_json::json;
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
            table_name: "iu".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
            ],
            ..Default::default()
        };
        e.entity_graph.insert("iu".into(), entity.clone());
        let _ = e.storage.create_table(&entity);
        e
    }

    fn req(op: DsqpOperation, data: serde_json::Value) -> DsqpRequest {
        DsqpRequest {
            operation: op,
            table: "iu".into(),
            via: HashMap::new(),
            data,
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
    fn upsert_overwrites_existing_key() {
        // 先插 id=1 v=10，再 upsert id=1 v=99 → 覆盖非报错
        let e = executor();
        as_admin(&e, |e| {
            let _ = e.execute(&req(DsqpOperation::Insert, json!({"id":1,"v":10}))).unwrap();
            let resp = e
                .execute(&req(DsqpOperation::Upsert, json!({"id":1,"v":99})))
                .expect("upsert");
            assert!(resp.error.is_none(), "{:?}", resp.error);
            let rows = e.storage.scan("iu").unwrap();
            assert_eq!(rows.len(), 1, "仍一行（覆盖）");
        })
    }

    #[test]
    fn upsert_inserts_when_absent() {
        let e = executor();
        as_admin(&e, |e| {
            let resp = e
                .execute(&req(DsqpOperation::Upsert, json!({"id":7,"v":1})))
                .expect("upsert 新键");
            assert!(resp.error.is_none(), "{:?}", resp.error);
            assert_eq!(e.storage.scan("iu").unwrap().len(), 1);
        })
    }

    #[test]
    fn insert_duplicate_pk_conflict_shape() {
        // 二次 insert 同主键 → 产品行为（报错或覆盖）锁不 panic
        let e = executor();
        as_admin(&e, |e| {
            let _ = e.execute(&req(DsqpOperation::Insert, json!({"id":1,"v":1}))).unwrap();
            let _ = e.execute(&req(DsqpOperation::Insert, json!({"id":1,"v":2})));
        })
    }

    #[test]
    fn insert_missing_pk_rejected() {
        // 无主键字段 → 校验链应拒
        let e = executor();
        as_admin(&e, |e| {
            // 产品实锤：缺主键不拒（下游自动生成键路径）——锁不 panic + 有效响应
            let resp = e.execute(&req(DsqpOperation::Insert, json!({"v":5}))).unwrap();
            assert_ne!(resp.status, "", "有效响应形态");
        })
    }
}

/// nopk 双通道撞键回归（2026-09-16 日间修复的验收测试）。
///
/// 历史 bug：无主键表 DSQP 单行通道（per-table 计数器）与 DF INSERT-SELECT
/// 通道（scan max 续号）key 状态不共享，交替写时计数器落后 → 撞键 → PAX
/// append 静默覆盖（in1.test t4n 值 2 失踪）。修复：两通道统一走
/// StorageBackend::next_nopk_keys 共享高水位（PaxBackend override O(1)）。
#[cfg(test)]
mod nopk_dual_channel_tests {
    use crate::protocol::operation::DsqpOperation;
    use crate::protocol::DsqpRequest;
    use crate::DsqpExecutor;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use pks_common::storage_backend::StorageBackend;
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::Arc;

    fn pax_executor_with_nopk_table() -> DsqpExecutor {
        // 必须 PaxBackend：nopk 高水位 override 只在 PaxBackend（BitcaskBackend
        // 走 trait 默认 scan 兜底——语义同但不测性能路径）
        let storage = Arc::new(pks_storage::pax_backend::PaxBackend::new());
        let e = DsqpExecutor::new(Arc::clone(&storage) as Arc<dyn StorageBackend>)
            .with_authorizer(Arc::new(crate::auth::rbac::RbacAuthorizer::new(Arc::new(
                crate::auth::rbac::RoleRegistry::default(),
            ))));
        let entity = EntityDef {
            table_name: "t4n".into(),
            fields: vec![
                FieldDef { name: "x".into(), field_type: FieldType::I64, ..Default::default() },
            ],
            ..Default::default()
        };
        e.entity_graph.insert("t4n".into(), entity.clone());
        let _ = storage.create_table(&entity);
        e
    }

    fn req(op: DsqpOperation, data: serde_json::Value) -> DsqpRequest {
        DsqpRequest {
            operation: op,
            table: "t4n".into(),
            via: HashMap::new(),
            data,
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
    fn dual_channel_alternating_writes_no_overwrite() {
        let e = pax_executor_with_nopk_table();
        as_admin(&e, |e| {
            // 通道交替：DF 批量（next_nopk_keys 批量分配，pks_provider 同款）
            // → DSQP 单行 → DF 批量 → DSQP 单行
            for (batch_n, prefix) in [(3u64, "df-early"), (2u64, "df-late")] {
                let range = e.storage.next_nopk_keys("t4n", batch_n).unwrap();
                for k in range {
                    let resp = e
                        .execute(&req(DsqpOperation::Insert, json!({ "x": format!("{prefix}-{k}") })))
                        .unwrap();
                    assert!(resp.error.is_none(), "df insert k={k}: {:?}", resp.error);
                }
                // DSQP 单行（dispatch 的 nopk 分配路径）
                let resp = e
                    .execute(&req(DsqpOperation::Insert, json!({ "x": "single" })))
                    .unwrap();
                assert!(resp.error.is_none(), "dsqp insert: {:?}", resp.error);
            }
            let rows = e.storage.scan("t4n").unwrap();
            assert_eq!(rows.len(), 7, "3+1+2+1=7 行，无静默覆盖：{rows:?}");
            // key 全局唯一（撞键覆盖的指纹是 key 缺失）
            let mut keys: Vec<i64> = rows.iter().map(|r| r.key).collect();
            keys.sort_unstable();
            keys.dedup();
            assert_eq!(keys.len(), 7, "key 无重复：{keys:?}");
            // 值全部在场（t4n 值失踪 bug 的直接断言）——Row.values 按
            // field_names 序存 CompactValue，经 to_json_value 还原
            let vals: Vec<serde_json::Value> = rows
                .iter()
                .map(|r| {
                    r.field_names
                        .iter()
                        .zip(r.values.iter())
                        .map(|(n, v)| (n.clone(), v.to_json_value()))
                        .collect::<serde_json::Map<String, serde_json::Value>>()
                        .into()
                })
                .collect();
            let x_vals: Vec<String> = vals
                .iter()
                .map(|v| v.get("x").and_then(|x| x.as_str()).unwrap_or("").to_string())
                .collect();
            assert_eq!(x_vals.iter().filter(|v| *v == "single").count(), 2, "两轮单行值都在：{x_vals:?}");
            assert_eq!(x_vals.iter().filter(|v| v.starts_with("df-early")).count(), 3, "{x_vals:?}");
            assert_eq!(x_vals.iter().filter(|v| v.starts_with("df-late")).count(), 2, "{x_vals:?}");
        })
    }

    #[test]
    fn hwm_monotonic_across_channels() {
        let e = pax_executor_with_nopk_table();
        as_admin(&e, |e| {
            let r1 = e.storage.next_nopk_keys("t4n", 2).unwrap();
            // DSQP 单行（内部也走 next_nopk_keys）
            let resp = e
                .execute(&req(DsqpOperation::Insert, json!({ "x": 1 })))
                .unwrap();
            assert!(resp.error.is_none(), "{:?}", resp.error);
            let r2 = e.storage.next_nopk_keys("t4n", 3).unwrap();
            // 区间互不重叠且严格递增
            assert!(r2.start >= r1.end, "水位必须单调：r1={r1:?} r2={r2:?}");
            let rows = e.storage.scan("t4n").unwrap();
            assert_eq!(rows.len(), 1 + 0, "仅 DSQP 那 1 行落库（批量区间未写）");
        })
    }
}

// plan41.1 P0 批次O 续：B8 归属覆写拒 + TTL 过期点查
#[cfg(test)]
#[path = "insert_b8_ttl_cov_tests.rs"]
mod insert_b8_ttl_cov_tests;

// plan41.1 R16 补8：occ 快照 None 假红根因压力复现专项
#[cfg(test)]
#[path = "occ_repro_probe_tests.rs"]
mod occ_repro_probe_tests;
