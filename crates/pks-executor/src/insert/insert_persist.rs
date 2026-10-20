//! 插入持久化（自 insert_main.rs 1:1 下沉）：persist_insert_batch/v3_layout/finalize。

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
use pks_common::value::is_vector_system_column;
use serde_json::{Value, json};
use std::collections::HashMap;

impl DsqpExecutor {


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
    pub(crate) fn persist_insert_batch(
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
            // #16 修复：批内若携带 AI 原生系统列（$vector/$vector_*），必须走
            // hashmap_to_row 路径（insert_many_with_txn → insert_many__shell →
            // hashmap_to_row → extract_system_columns），把 $vector 写入
            // Row.system_values 随行耐久段。否则直灌二进制路径只序列化 schema
            // 位置数组，$vector 被 values_to_compact 丢弃（不在 field_names 中），
            // 向量仅进向量 store、不进系统段，with_vector 回读在重启后取不到原向量。
            let batch_has_system_cols = batch_refs.iter().any(|(_, values)| {
                values.keys().any(|k| is_vector_system_column(k))
            });
            if !all_compatible || batch_has_system_cols {
                // 类型布局不配对（如 String 写 I64 列），或含系统列需填充
                // system_values：整批走 hashmap_to_row 路径，保持热区"原样保留"
                // 宽容语义，并确保 $vector 随行耐久。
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
    pub(crate) fn v3_layout_compatible(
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
    pub(crate) fn finalize_auto_commit_insert(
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
        // plan64 切片4：schema 声明的具名 VECTOR 列同理由放行（SQL 建表
        // `embedding VECTOR(3)` 的行存 INSERT 需进向量索引，探针实锚
        // rows=0 缺口）。
        let batch_has_index_fields = batch_refs.iter().any(|(_, values)| {
            values
                .keys()
                .any(|k| k.starts_with("$vector") || k == "$text")
        }) || self.get_entity(&req.table).is_some_and(|e| {
            e.fields
                .iter()
                .any(|f| matches!(f.field_type, crate::entity::FieldType::Vector { .. }))
        });
        if self.table_has_secondary_indexes(&req.table) || batch_has_index_fields {
            self.rebuild_insert_secondary_indexes(req, batch_refs)?;
        }

        // SQL 二级索引增量记账（Phase 2，2026-10-06）：自动提交路径逐行记账，
        // 下次 probe 增量兑现（替代写即失效全表重建）。显式事务上方已短路。
        if let Some(entity) = self.get_entity(&req.table) {
            for (key, values) in batch_refs {
                self.sql_indexes
                    .record_write(&req.table, &entity, *key, None, Some(values));
            }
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
}
