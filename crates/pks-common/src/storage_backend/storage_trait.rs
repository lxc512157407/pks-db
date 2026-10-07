use super::columns::{ColumnarChunk, RangeHint, SealedRegionMeta};
use super::varlen::{VarLenBuffer, values_to_compact};
use crate::transaction::{IsolationLevel, Transaction};
use crate::value::{CompactValue, Row};
use std::collections::HashMap;
/// 流式列扫描的 chunk 迭代器（`scan_columns_iter` 返回值）。
///
/// Send 约束供物理计划跨分区并发消费（锁不跨 chunk 产出）。
pub type ColumnarChunkIter =
    Box<dyn Iterator<Item = crate::error::PksResult<ColumnarChunk>> + Send>;

pub trait StorageBackend: Send + Sync {
    fn as_any(&self) -> &dyn std::any::Any;

    fn open(&self, path: &std::path::Path) -> crate::error::PksResult<()>;
    fn create_table(&self, entity: &crate::entity::EntityDef) -> crate::error::PksResult<()>;
    fn drop_table(&self, table: &str) -> crate::error::PksResult<()>;

    /// 表改名（Plan52 ALTER TABLE RENAME TABLE）。
    /// 默认 NotImplemented：仅 PaxBackend 覆盖；测试 mock 与分布式
    /// backend 继承默认（分布式 ALTER 走 Raft 是 plan53 范围）。
    fn rename_table(&self, _old: &str, _new: &str) -> crate::error::PksResult<()> {
        Err(crate::error::PksError::NotImplemented(
            "rename_table not supported by this storage backend".into(),
        ))
    }

    /// 列重命名（Plan52 ALTER TABLE RENAME COLUMN）。默认同上。
    fn alter_rename_column(
        &self,
        _table: &str,
        _old: &str,
        _new: &str,
    ) -> crate::error::PksResult<()> {
        Err(crate::error::PksError::NotImplemented(
            "alter_rename_column not supported by this storage backend".into(),
        ))
    }

    /// 尾追加列（Plan52 ALTER TABLE ADD COLUMN）。默认同上。
    fn alter_add_column(
        &self,
        _table: &str,
        _field: &crate::entity::FieldDef,
    ) -> crate::error::PksResult<()> {
        Err(crate::error::PksError::NotImplemented(
            "alter_add_column not supported by this storage backend".into(),
        ))
    }

    /// 摘列（ALTER TABLE DROP COLUMN）。默认同上。
    ///
    /// 与 `alter_add_column` **不对称**：ADD 只尾追加（旧行缺尾列读侧补 Null，
    /// 天然正确），DROP 摘中间列会让后续列下标前移，必须做物理列移除，只改
    /// 元数据即按位读错位。故实现方须物理删除该列位置的数据，不得以元数据
    /// 摘除冒充。PaxBackend 覆盖（列存：删掉该列数组，零行重写）。
    fn alter_drop_column(&self, _table: &str, _column: &str) -> crate::error::PksResult<()> {
        Err(crate::error::PksError::NotImplemented(
            "alter_drop_column not supported by this storage backend".into(),
        ))
    }

    /// 全二进制写入（核心接口）
    fn insert_binary(
        &self,
        table: &str,
        key: i64,
        values: &[CompactValue],
    ) -> crate::error::PksResult<()>;

    /// 带事务归属的全二进制写入：rollback 时按快照撤销该行。
    /// 默认实现降级为 autocommit（trait 层无快照通道）；BitcaskBackend/
    /// PaxBackend 覆盖以接入事务快照。缺失此变体时，事务内 insert_binary
    /// 静默变 autocommit → rollback 撤不掉（plan0_crud_equiv count 测试抓到）。
    fn insert_binary_with_txn(
        &self,
        table: &str,
        key: i64,
        values: &[CompactValue],
        _txn_id: Option<&str>,
    ) -> crate::error::PksResult<()> {
        self.insert_binary(table, key, values)
    }

    /// 批量全二进制写入（核心接口）
    fn insert_many_binary(
        &self,
        table: &str,
        rows: &[(i64, &[CompactValue])],
    ) -> crate::error::PksResult<()> {
        for (key, values) in rows {
            self.insert_binary(table, *key, values)?;
        }
        Ok(())
    }

    /// 全二进制全量替换（PUT 语义）：覆盖已有行，允许主键相同
    ///
    /// 默认实现转发到 `insert_binary`（对语义不区分覆盖/插入的后端/mock 等价）。
    /// 真实存储后端（bitcask/pax）按需 override 以实现 PUT 与 INSERT 的差异。
    fn replace_binary(
        &self,
        table: &str,
        key: i64,
        values: &[CompactValue],
    ) -> crate::error::PksResult<()> {
        self.insert_binary(table, key, values)
    }

    /// 批量全量替换（核心接口）
    fn replace_many_binary(
        &self,
        table: &str,
        rows: &[(i64, &[CompactValue])],
    ) -> crate::error::PksResult<()> {
        for (key, values) in rows {
            self.replace_binary(table, *key, values)?;
        }
        Ok(())
    }

    /// JSON 兼容写入
    fn insert(
        &self,
        table: &str,
        key: i64,
        values: std::collections::HashMap<String, serde_json::Value>,
    ) -> crate::error::PksResult<()> {
        self.insert_with_txn(table, key, values, None)
    }

    /// JSON 兼容全量替换（PUT 语义）
    fn replace(
        &self,
        table: &str,
        key: i64,
        values: std::collections::HashMap<String, serde_json::Value>,
    ) -> crate::error::PksResult<()> {
        self.replace_with_txn(table, key, values, None)
    }

    /// 带事务归属的 JSON 写入
    fn insert_with_txn(
        &self,
        table: &str,
        key: i64,
        values: std::collections::HashMap<String, serde_json::Value>,
        _txn_id: Option<&str>,
    ) -> crate::error::PksResult<()> {
        // P4.R1：trait 默认实现无实例级 entity_graph，直接以 values 键序为字段序。
        // 具体后端（BitcaskBackend/PaxBackend）会覆盖此方法并使用自身 entity_graph。
        let field_names: Vec<String> = values.keys().cloned().collect();
        let compact_values = values_to_compact(&values, &field_names);
        self.insert_binary(table, key, &compact_values)
    }

    /// 带事务归属的 JSON 全量替换（PUT 语义）
    fn replace_with_txn(
        &self,
        table: &str,
        key: i64,
        values: std::collections::HashMap<String, serde_json::Value>,
        _txn_id: Option<&str>,
    ) -> crate::error::PksResult<()> {
        let field_names: Vec<String> = values.keys().cloned().collect();
        let compact_values = values_to_compact(&values, &field_names);
        self.replace_binary(table, key, &compact_values)
    }

    /// 批量 JSON 写入
    fn insert_many(
        &self,
        table: &str,
        rows: &[(i64, std::collections::HashMap<String, serde_json::Value>)],
    ) -> crate::error::PksResult<()> {
        if rows.is_empty() {
            return Ok(());
        }
        // P4.R1：trait 默认实现无实例级 entity_graph，直接以首行 keys 为字段序。
        // 具体后端会覆盖此方法并使用自身 entity_graph 保证字段顺序一致性。
        // （is_empty 已提前返回，first 恒命中；get 双保险消除 panic 家族索引）
        let field_names: Vec<String> = rows
            .first()
            .map(|(_, values)| values.keys().cloned().collect())
            .unwrap_or_default();

        let binary_rows: Vec<(i64, Vec<CompactValue>)> = rows
            .iter()
            .map(|(key, values)| {
                let compact_values = values_to_compact(values, &field_names);
                (*key, compact_values)
            })
            .collect();

        let ptr_rows: Vec<(i64, &[CompactValue])> = binary_rows
            .iter()
            .map(|(k, v)| (*k, v.as_slice()))
            .collect();

        self.insert_many_binary(table, &ptr_rows)
    }

    /// 批量 JSON 全量替换（PUT 语义）
    fn replace_many(
        &self,
        table: &str,
        rows: &[(i64, std::collections::HashMap<String, serde_json::Value>)],
    ) -> crate::error::PksResult<()> {
        if rows.is_empty() {
            return Ok(());
        }
        // （is_empty 已提前返回，first 恒命中；get 双保险消除 panic 家族索引）
        let field_names: Vec<String> = rows
            .first()
            .map(|(_, values)| values.keys().cloned().collect())
            .unwrap_or_default();
        let binary_rows: Vec<(i64, Vec<CompactValue>)> = rows
            .iter()
            .map(|(key, values)| {
                let compact_values = values_to_compact(values, &field_names);
                (*key, compact_values)
            })
            .collect();
        let ptr_rows: Vec<(i64, &[CompactValue])> = binary_rows
            .iter()
            .map(|(k, v)| (*k, v.as_slice()))
            .collect();
        self.replace_many_binary(table, &ptr_rows)
    }

    /// 批量带事务归属的 JSON 写入（K9：executor 批量 insert 入口）
    ///
    /// 默认实现退化为逐条 `insert_with_txn`；支持批量 journal 的后端（BitcaskBackend）
    /// 覆盖之以走真正的批量写入路径（单次 journal append + 批量索引/缓存更新）。
    fn insert_many_with_txn(
        &self,
        table: &str,
        rows: &[(i64, std::collections::HashMap<String, serde_json::Value>)],
        txn_id: Option<&str>,
    ) -> crate::error::PksResult<()> {
        for (key, values) in rows {
            self.insert_with_txn(table, *key, values.clone(), txn_id)?;
        }
        Ok(())
    }

    /// 批量带事务归属的 JSON 全量替换（PUT 语义）
    fn replace_many_with_txn(
        &self,
        table: &str,
        rows: &[(i64, std::collections::HashMap<String, serde_json::Value>)],
        txn_id: Option<&str>,
    ) -> crate::error::PksResult<()> {
        for (key, values) in rows {
            self.replace_with_txn(table, *key, values.clone(), txn_id)?;
        }
        Ok(())
    }

    /// 全二进制读取（核心接口）
    fn get_raw(
        &self,
        table: &str,
        key: i64,
    ) -> crate::error::PksResult<Option<std::sync::Arc<Vec<u8>>>>;

    /// JSON 兼容读取
    fn get(&self, table: &str, key: i64) -> crate::error::PksResult<Option<std::sync::Arc<Row>>>;

    /// 投影点查（plan ②，2026-10-07）：只物化 `projection` 指定的列。
    ///
    /// 默认实现退化为整行 `get`——对所有未覆盖的后端（bitcask 行存、远程分片、
    /// 测试 mock 等）零行为变更。只有冷区列存后端（PaxBackend）覆盖之以在块级只读
    /// 投影列（延迟物化下沉到冷区点查），真正减少列读取量。
    ///
    /// 约定：`projection` 中的列名须均为该表真实 schema 列；覆盖方返回的 Row 其
    /// `field_names` 应为 `projection` 的子集（顺序一致）；默认方直接返回 `get` 的整行。
    /// 调用方需保证 `projection` 覆盖二次过滤与输出所需列。
    fn get_projected(
        &self,
        table: &str,
        key: i64,
        _projection: &[String],
    ) -> crate::error::PksResult<Option<std::sync::Arc<Row>>> {
        self.get(table, key)
    }

    /// 全二进制更新（核心接口）
    fn update_binary(
        &self,
        table: &str,
        key: i64,
        updates: &[CompactValue],
    ) -> crate::error::PksResult<()>;

    /// JSON 兼容更新
    fn update(
        &self,
        table: &str,
        key: i64,
        values: std::collections::HashMap<String, serde_json::Value>,
    ) -> crate::error::PksResult<()>;

    /// 带事务归属的 JSON 更新
    fn update_with_txn(
        &self,
        table: &str,
        key: i64,
        values: std::collections::HashMap<String, serde_json::Value>,
        _txn_id: Option<&str>,
    ) -> crate::error::PksResult<()> {
        self.update(table, key, values)
    }

    /// 批量更新（同表多行，每行相同字段集合）
    ///
    /// 默认实现退化为逐条 `update_with_txn`；支持批量写入的后端覆盖之以走
    /// 批量读取→批量修改→一次 journal append 的快路径。
    fn update_many_with_txn(
        &self,
        table: &str,
        keys: &[i64],
        values: &std::collections::HashMap<String, serde_json::Value>,
        txn_id: Option<&str>,
    ) -> crate::error::PksResult<()> {
        for &key in keys {
            self.update_with_txn(table, key, values.clone(), txn_id)?;
        }
        Ok(())
    }

    /// 原子更新
    fn update_atomic(
        &self,
        table: &str,
        key: i64,
        atomic_data: &std::collections::HashMap<String, serde_json::Value>,
    ) -> crate::error::PksResult<()>;

    /// 带事务归属的原子更新
    fn update_atomic_with_txn(
        &self,
        table: &str,
        key: i64,
        atomic_data: &std::collections::HashMap<String, serde_json::Value>,
        _txn_id: Option<&str>,
    ) -> crate::error::PksResult<()> {
        self.update_atomic(table, key, atomic_data)
    }

    /// 全二进制删除（核心接口）
    fn delete_binary(&self, table: &str, key: i64) -> crate::error::PksResult<()>;

    /// JSON 兼容删除
    fn delete(&self, table: &str, key: i64) -> crate::error::PksResult<()> {
        self.delete_with_txn(table, key, None)
    }

    /// 带事务归属的删除
    fn delete_with_txn(
        &self,
        table: &str,
        key: i64,
        _txn_id: Option<&str>,
    ) -> crate::error::PksResult<()> {
        self.delete_binary(table, key)
    }

    /// 原始字节扫描（核心接口）
    fn scan_raw(&self, table: &str) -> crate::error::PksResult<Vec<(i64, Vec<u8>)>>;

    /// JSON 兼容扫描
    fn scan(&self, table: &str) -> crate::error::PksResult<Vec<Row>>;

    /// 投影扫描
    fn scan_projected(&self, table: &str, fields: &[String]) -> crate::error::PksResult<Vec<Row>>;

    /// 带过滤下推的扫描
    fn scan_filtered(
        &self,
        table: &str,
        filters: &std::collections::HashMap<String, serde_json::Value>,
    ) -> crate::error::PksResult<Vec<Row>>;

    /// 过滤+投影组合扫描：WHERE 过滤后只组装投影列（避免读全部列）。
    ///
    /// 默认实现退化为 `scan_filtered`（全列），不裁列——保持正确性。
    /// PaxBackend 覆盖此方法实现真正的列级裁剪。
    fn scan_filtered_projected(
        &self,
        table: &str,
        filters: &std::collections::HashMap<String, serde_json::Value>,
        fields: &[String],
    ) -> crate::error::PksResult<Vec<Row>> {
        // 默认：先过滤全列再裁列（正确但非最优）
        let _ = fields;
        self.scan_filtered(table, filters)
    }

    /// 有序范围扫描
    fn scan_range(&self, table: &str, start: i64, end: i64) -> crate::error::PksResult<Vec<Row>>;

    /// 列式投影扫描（P0：SQL 读路径列直出）。
    ///
    /// 语义：返回 `fields` 投影列（fields 为空 = 全部列），多块时按块序返回。
    /// 默认实现回退行路径（`scan_projected`）再按列重排——任何后端不覆写也正确，
    /// 只是慢；PaxBackend 覆写以跳过行物化。
    fn scan_columns(
        &self,
        table: &str,
        fields: &[String],
    ) -> crate::error::PksResult<Vec<ColumnarChunk>> {
        let fields: Vec<String> = if fields.is_empty() {
            // 全列：借 scan_projected 空投影回退 scan 的语义拿全列行
            self.scan(table)?
                .into_iter()
                .map(|r| r.field_names)
                .next()
                .map(|names| (*names).clone())
                .unwrap_or_default()
        } else {
            fields.to_vec()
        };
        if fields.is_empty() {
            return Ok(Vec::new());
        }
        let rows = self.scan_projected(table, &fields)?;
        Ok(vec![ColumnarChunk::from_rows(rows, &fields)])
    }

    /// 列式投影扫描 + 块级 zone-map 剪枝（plan30）。
    ///
    /// **hints 是剪枝提示不是过滤承诺**：允许保守多扫（该剪不剪只是慢），
    /// 漏扫才是错——实现方拿不准一律放行整块。值过滤权威始终在
    /// DataFusion FilterExec，本接口只减少搬运的数据量。
    /// 默认实现忽略 hints 直接回退 `scan_columns`——非 pax 后端零改动、永远正确。
    fn scan_columns_pruned(
        &self,
        table: &str,
        fields: &[String],
        hints: &std::collections::HashMap<String, RangeHint>,
    ) -> crate::error::PksResult<Vec<ColumnarChunk>> {
        let _ = hints;
        self.scan_columns(table, fields)
    }

    /// 仅键扫描（plan32 W2.5）：空投影（count(*) 等无列聚合）不需要任何数据列。
    ///
    /// 语义：返回 chunk 仅 keys 有值（columns/field_names 恒空），删除/热区
    /// 过滤与 `scan_columns_pruned` 一致；hints 仅用于跳块（同一保守性契约：
    /// 允许多扫，漏扫才是错）。默认实现回退 `scan` 行路径取键——任何后端
    /// 不覆写也正确，只是慢；PaxBackend 覆写以完全跳过列 gather。
    fn scan_keys_pruned(
        &self,
        table: &str,
        hints: &std::collections::HashMap<String, RangeHint>,
    ) -> crate::error::PksResult<Vec<ColumnarChunk>> {
        let _ = hints;
        let rows = self.scan(table)?;
        Ok(vec![ColumnarChunk {
            keys: rows.iter().map(|r| r.key).collect(),
            columns: Vec::new(),
            field_names: Vec::new(),
        }])
    }

    /// 流式列扫描（plan36 S2）：逐 chunk 拉取，内存界 = 在飞 chunk 而非全表。
    ///
    /// 语义与 `scan_columns_pruned` 一致（fields 投影、空=全列、hints 仅剪枝
    /// 提示），返回分区数供物理计划对齐。默认实现打包 Vec 版——任何后端不
    /// 覆写也正确，只是失去流式性质；PaxBackend lazy 模式覆写为按需解压
    /// 单块迭代。迭代器 Send（跨分区并发消费），锁不跨 chunk 产出。
    fn scan_columns_iter(
        &self,
        table: &str,
        fields: &[String],
        hints: &std::collections::HashMap<String, RangeHint>,
    ) -> crate::error::PksResult<(ColumnarChunkIter, usize)> {
        let chunks = self.scan_columns_pruned(table, fields, hints)?;
        let partitions = chunks.len();
        Ok((Box::new(chunks.into_iter().map(Ok)), partitions))
    }

    /// 该表是否在流式扫描路径上（plan36 S2 lazy 模式）。
    ///
    /// provider 据此选择流式 plan（scan_columns_iter）而非 Vec 版一次性
    /// gather——eager 表返回 false 走原路径，行为零变化。
    fn has_lazy_scan(&self, _table: &str) -> bool {
        false
    }

    /// 排序索引二分范围查找（扫描 + 数值过滤实现）
    fn find_range_sorted(&self, _field: &str, _low: f64, _high: f64) -> Vec<u64> {
        Vec::new()
    }

    fn count(&self, table: &str) -> crate::error::PksResult<u64>;

    /// 表代际：每次 DROP（或 CREATE）递增。用于异步后台任务（如 uid 回填）
    /// 的跨 DDL 竞态防护——任务 spawn 时记录代际，写回前校验未变。
    /// 默认 0（无代际能力的 backend 视为恒定）。
    fn table_generation(&self, _table: &str) -> u64 {
        0
    }

    /// 列出当前存储后端中的表名
    fn list_tables(&self) -> crate::error::PksResult<Vec<String>> {
        Ok(Vec::new())
    }

    fn flush(&self) -> crate::error::PksResult<()>;

    /// 应用 CAMAL 调优参数到存储引擎（运行时调整刷盘策略）
    fn apply_camal_config(
        &self,
        _memtable_size: usize,
        _batch_count: usize,
        _flush_interval_ms: u64,
    ) -> crate::error::PksResult<()> {
        Ok(()) // 默认空实现
    }

    /// 设置 Region 封存阈值（bytes），供 CAMAL 调优使用
    fn set_region_size(&self, _bytes: u64) -> crate::error::PksResult<()> {
        Ok(()) // 默认空实现
    }

    /// 设置 GC 触发阈值（sealed region 数量），供 CAMAL 调优使用
    fn set_gc_threshold(&self, _threshold: usize) -> crate::error::PksResult<()> {
        Ok(()) // 默认空实现
    }

    /// 设置 Region 封存阈值（MB），供配置系统外部化使用
    fn set_region_size_mb(&self, _mb: u64) -> crate::error::PksResult<()> {
        Ok(()) // 默认空实现
    }

    /// 🟠-24：热切换存储加密开关（供 Dashboard 配置驱动）。
    ///
    /// - `enable=true` + `provider_name`：启用 SecureRecord 加密
    /// - `enable=false`：关闭加密，后续写入明文（旧密文仍可读取）
    /// - 默认实现 fail-closed：`enable=true`（用户显式要求加密）一律拒绝——
    ///   安全控制不得静默降级明文（对齐主流 TDE 行为：MySQL keyring 缺失即
    ///   报错、MongoDB keyfile 缺失即拒启）；`enable=false` 保持 Ok（关闭
    ///   本就未启用的能力无害）。engine_config 的 record_outcome 会把该
    ///   Err 落进 report.failed，不会静默丢失。
    fn set_encryption(&self, enable: bool, _provider_name: &str) -> crate::error::PksResult<()> {
        if enable {
            Err(crate::error::PksError::CryptoError(
                "backend does not support encryption".to_string(),
            ))
        } else {
            Ok(())
        }
    }

    /// 🟠-24：读取当前加密是否启用（供 export_config 导出实际生效值）
    fn get_encryption_enabled(&self) -> bool {
        false
    }

    /// 🟠-24：读取当前加密 provider 名称（供 export_config 导出）
    fn get_crypto_provider(&self) -> String {
        "gmcrypto".to_string()
    }

    /// 热切换 LZ4 值压缩开关（供 Dashboard 配置驱动）。
    fn set_compression(&self, _enable: bool) -> crate::error::PksResult<()> {
        Ok(())
    }

    /// 读取压缩是否启用
    fn get_compression_enabled(&self) -> bool {
        false
    }

    /// 设置 Journal 刷盘间隔（毫秒），供配置系统外部化使用
    fn set_flush_interval_ms(&self, _ms: u64) -> crate::error::PksResult<()> {
        Ok(()) // 默认空实现
    }

    /// 设置 bitcask 写批缓冲上限（KB），供配置系统外部化使用
    /// （2026-09-05 [bitcask].batch_buffer_kb 接线）。默认空实现（非 bitcask
    /// 后端无批缓冲概念）；CAMAL 调参器激活后仍拥有运行时覆盖权。
    fn set_batch_buffer_kb(&self, _kb: u64) -> crate::error::PksResult<()> {
        Ok(()) // 默认空实现
    }

    /// 读取当前 Region 封存阈值（MB），供 export_config 导出实际生效配置
    fn get_region_size_mb(&self) -> u64 {
        0 // 默认实现返回 0，表示后端未跟踪此参数
    }

    /// 读取当前 Journal 刷盘间隔（毫秒）
    fn get_flush_interval_ms(&self) -> u64 {
        0
    }

    /// 读取当前 GC 触发阈值（sealed region 数量）
    fn get_gc_threshold(&self) -> usize {
        0
    }

    /// PITR 时间旅行扫描：回放 WAL 到 `as_of_lsn`（含），返回 `table` 在该 LSN 时刻的状态。
    ///
    /// 语义（AS OF）：只回放 `entry.lsn <= as_of_lsn` 的记录，按 Insert/Update/Delete
    /// 重建目标表在那一刻的完整行集合。供 `SELECT ... AS OF LSN <n>` 使用。
    ///
    /// 默认不支持（返回 Err）；具体后端按需 override。WAL 未启用时也返回 Err。
    fn pitr_scan_as_of(&self, _table: &str, _as_of_lsn: u64) -> crate::error::PksResult<Vec<Row>> {
        Err(crate::error::PksError::Internal(
            "PITR AS OF not supported by this backend".into(),
        ))
    }

    /// 事务操作
    fn begin(&self, txn_id: &str) -> crate::error::PksResult<Transaction>;
    fn commit(&self, txn_id: &str) -> crate::error::PksResult<()>;
    fn rollback(&self, txn_id: &str) -> crate::error::PksResult<()>;

    /// P4.R1：注入实例级 entity_graph，让 storage 层与 PksDb 共享同一份注册表。
    ///
    /// 默认空实现（不关心 entity 的后端无需覆盖）。
    /// BitcaskBackend/PaxBackend 覆盖此方法，将传入的 Arc 存储到自身字段，
    /// 使 create_table 写入的 schema 在存储层可见（修复 entity_graph 不同步问题）。
    fn inject_entity_graph(
        &self,
        _entity_graph: std::sync::Arc<dashmap::DashMap<String, crate::entity::EntityDef>>,
    ) {
        // 默认空实现
    }

    /// 表 schema 是否含指定字段（归属章/RLS 判定用；注入 entity_graph 的后端覆写）。
    ///
    /// 默认 `false`（无 schema 概念的后端 = 无归属列，跳过盖章/过滤）。
    fn table_has_field(&self, _table: &str, _field: &str) -> bool {
        false
    }

    /// D3：注入实例级 CAMAL 调优缓存（默认空；BitcaskBackend 转发给 PksEngine，
    /// 消除多实例下调优参数跨实例串扰）。
    fn set_camal_cache(&self, _cache: std::sync::Arc<crate::storage_config::CamalParamsCache>) {
        // 默认空实现
    }

    // ─────────────────────────────────────────────────────────────────────────
    // Phase 2: 跨分片 2PC 事务扩展
    // ─────────────────────────────────────────────────────────────────────────

    /// 检测操作是否需要跨分片 2PC
    ///
    /// - 默认实现：返回 `Ok(false)`（单分片后端无需 2PC）
    /// - `RemoteShardBackend` 覆盖：查询 `TwoPhaseCoordinator::needs_two_phase()`
    fn needs_two_phase(&self, _ops: &[(String, i64)]) -> crate::error::PksResult<bool> {
        Ok(false)
    }

    /// 2PC Prepare 阶段：在所有参与者上打开事务
    ///
    /// - 默认实现：空操作（单分片后端无需 2PC）
    /// - `RemoteShardBackend` 覆盖：通过 `TwoPhaseCoordinator` 并行 prepare 所有分片
    ///
    /// 调用方应在 `begin(txn_id)` 之后、执行 DML 之前调用。
    fn prepare_two_phase(
        &self,
        _txn_id: &str,
        _ops: &[(String, i64)],
    ) -> crate::error::PksResult<()> {
        Ok(())
    }

    /// 2PC Commit 阶段：向所有参与者发送提交决定
    ///
    /// - 默认实现：空操作（单分片后端用普通 `commit()` 即可）
    /// - `RemoteShardBackend` 覆盖：通过 `TwoPhaseCoordinator` 并行 commit 所有分片
    fn commit_two_phase(&self, _txn_id: &str) -> crate::error::PksResult<()> {
        Ok(())
    }

    /// 2PC Rollback 阶段：向所有参与者发送中止决定
    ///
    /// - 默认实现：空操作（单分片后端用普通 `rollback()` 即可）
    /// - `RemoteShardBackend` 覆盖：通过 `TwoPhaseCoordinator` 并行 rollback 所有分片
    fn rollback_two_phase(&self, _txn_id: &str) -> crate::error::PksResult<()> {
        Ok(())
    }

    /// 🟠-23：返回指定表的已封印 Region 元数据（供 filter_optimizer 做区域级裁剪）。
    ///
    /// - 默认实现：返回空 Vec（不支持 Region 裁剪的后端，如 PaxBackend/MemoryBackend）
    /// - `BitcaskBackend` 覆盖：从 `PksEngine` 的 RegionManager 提取已封印 Region 的
    ///   FieldZoneMap，转换为 `SealedRegionMeta` 返回。
    /// - executor 调用 `build_filter_context` + `FilterOptimizer::filter` 后，
    ///   得到候选 Region ID 列表，用于加速范围/等值扫描。
    fn sealed_region_metas(&self, _table: &str) -> crate::error::PksResult<Vec<SealedRegionMeta>> {
        Ok(Vec::new())
    }

    /// 🟠-23：在指定候选 Region 集合上执行过滤扫描（scan_filtered 的区域裁剪版）。
    ///
    /// - 默认实现：退化为全表 `scan_filtered`（不裁剪，保持正确性）
    /// - `BitcaskBackend` 覆盖：使用 `engine.for_each_value_in_regions` 只扫描候选 Region，
    ///   跳过被 ZoneMap 裁剪掉的 Region，减少 I/O。
    /// - `candidate_region_ids` 为空时返回空结果（调用方负责传入合理候选集）。
    fn scan_filtered_in_regions(
        &self,
        table: &str,
        filters: &std::collections::HashMap<String, serde_json::Value>,
        candidate_region_ids: &[u32],
    ) -> crate::error::PksResult<Vec<Row>> {
        // 默认：忽略 region 裁剪，退化为全表过滤扫描
        let _ = candidate_region_ids;
        self.scan_filtered(table, filters)
    }

    /// 无主键表的 key 批量原子分配（返回 [base+1 ..= base+n] 连续区间）。
    ///
    /// 背景（2026-09-16，SLT in1.test t4n 值静默失踪实证）：无 PK 表存在两条
    /// 不共享 key 状态的写入通道——DSQP 单行通道用 executor 内存计数器
    /// （`next_auto_id`），DF INSERT-SELECT 通道按 scan max(key) 续号。计数器
    /// 落后时分配的 key 撞上 DF 通道已写的行，无 PK 列则唯一性闸门不触发，
    /// PAX append 静默覆盖既有行。统一落点：两通道都从本方法取 key。
    ///
    /// - 默认实现：scan max(key) 对齐（每批 O(表行数)，正确但慢——仅 mock/
    ///   测试后端用；曾在 DSQP 通道裸用此策略，nopk 高频 INSERT 语料下黄金门
    ///   61s→100min O(n²) 实证，勿在热路径裸用）
    /// - `PaxBackend` 覆盖：per-table 单调高水位（惰性 scan 对齐一次，此后
    ///   fetch_add O(1)；所有已分配表的写入自动推 fetch_max 保险）
    fn next_nopk_keys(&self, table: &str, n: u64) -> crate::error::PksResult<std::ops::Range<u64>> {
        let base = self
            .scan(table)?
            .iter()
            .map(|r| r.key)
            .max()
            .unwrap_or(0) as u64;
        Ok(base..base + n)
    }
}

#[cfg(test)]
mod storage_trait_default_impl_tests {
    use super::*;
    use crate::entity::{EntityDef, FieldDef, FieldType};
    use crate::storage_backend::StorageBackend;
    use std::sync::Arc;

    /// 最小实现：只实现必须方法（无默认实现的），其余吃 trait 默认垫片
    struct MinimalBackend;

    impl StorageBackend for MinimalBackend {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn open(&self, _path: &std::path::Path) -> crate::error::PksResult<()> {
            Ok(())
        }
        fn create_table(&self, _entity: &EntityDef) -> crate::error::PksResult<()> {
            Ok(())
        }
        fn drop_table(&self, _table: &str) -> crate::error::PksResult<()> {
            Ok(())
        }
        fn insert_binary(
            &self,
            _table: &str,
            _key: i64,
            _values: &[CompactValue],
        ) -> crate::error::PksResult<()> {
            Ok(())
        }
        fn get_raw(
            &self,
            _table: &str,
            _key: i64,
        ) -> crate::error::PksResult<Option<std::sync::Arc<Vec<u8>>>> {
            Ok(None)
        }
        fn get(&self, _table: &str, _key: i64) -> crate::error::PksResult<Option<std::sync::Arc<Row>>> {
            Ok(None)
        }
        fn update_binary(
            &self,
            _table: &str,
            _key: i64,
            _updates: &[CompactValue],
        ) -> crate::error::PksResult<()> {
            Ok(())
        }
        fn update(
            &self,
            _table: &str,
            _key: i64,
            _values: std::collections::HashMap<String, serde_json::Value>,
        ) -> crate::error::PksResult<()> {
            let _ = _values;
            Ok(())
        }
        fn update_atomic(
            &self,
            _table: &str,
            _key: i64,
            _atomic: &std::collections::HashMap<String, serde_json::Value>,
        ) -> crate::error::PksResult<()> {
            Ok(())
        }
        fn delete_binary(&self, _table: &str, _key: i64) -> crate::error::PksResult<()> {
            Ok(())
        }
        fn scan(&self, _table: &str) -> crate::error::PksResult<Vec<Row>> {
            Ok(vec![])
        }
        fn scan_raw(&self, _table: &str) -> crate::error::PksResult<Vec<(i64, Vec<u8>)>> {
            Ok(vec![])
        }
        fn scan_projected(&self, _table: &str, _fields: &[String]) -> crate::error::PksResult<Vec<Row>> {
            let _ = _fields;
            Ok(vec![])
        }
        fn scan_filtered(
            &self,
            _table: &str,
            _filters: &HashMap<String, serde_json::Value>,
        ) -> crate::error::PksResult<Vec<Row>> {
            let _ = _filters;
            Ok(vec![])
        }
        fn scan_range(&self, _table: &str, _start: i64, _end: i64) -> crate::error::PksResult<Vec<Row>> {
            Ok(vec![])
        }
        fn count(&self, _table: &str) -> crate::error::PksResult<u64> {
            Ok(0)
        }
        fn flush(&self) -> crate::error::PksResult<()> {
            Ok(())
        }
        fn begin(&self, _txn_id: &str) -> crate::error::PksResult<Transaction> {
            Ok(Transaction {
                txn_id: _txn_id.to_string(),
                status: crate::transaction::TransactionStatus::Active,
                snapshot: Default::default(),
                begin_ts: 0,
                commit_ts: None,
            isolation_level: IsolationLevel::default(),
            })
        }
        fn commit(&self, _txn_id: &str) -> crate::error::PksResult<()> {
            Ok(())
        }
        fn rollback(&self, _txn_id: &str) -> crate::error::PksResult<()> {
            Ok(())
        }
    }

    #[test]
    fn trait_object_dispatch_reaches_impl() {
        let b: &dyn StorageBackend = &MinimalBackend;
        // trait 对象分发到具体实现——锁"必须项可调 + 不 panic"
        assert!(b.create_table(&EntityDef {
            table_name: "t".into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            ..Default::default()
        })
        .is_ok());
        assert!(b.insert_binary("t", 1, &[CompactValue::I64(1)]).is_ok());
        assert!(b.get("t", 1).unwrap().is_none());
        assert_eq!(b.count("t").unwrap(), 0);
    }

    #[test]
    fn txn_lifecycle_on_minimal() {
        let b: &dyn StorageBackend = &MinimalBackend;
        let txn = b.begin("txn_1").expect("begin");
        let _ = txn; // Transaction 字段形态由 transaction 域测试覆盖
        assert!(b.commit("txn_1").is_ok());
        assert!(b.rollback("txn_2").is_ok());
    }
}

// ═══════════════════════════════════════════════════════════════════════
// R5 全量批（plan41-coverage-closure，2026-09-17）：默认委托垫片转发矩阵——
// replace→insert / insert_with_txn→insert / insert_many→逐条 / update 族→
// update_binary/update / update_atomic_with_txn→update_atomic / replace_many→
// 逐条 / delete→delete_binary / 表配置 setter 垫片。RecordingBackend 记录
// 每次转发的落点方法与参数，锁"垫片转发到正确终点"契约。
// ═══════════════════════════════════════════════════════════════════════
#[cfg(test)]
mod storage_trait_delegation_matrix_tests {
    use super::*;
    use crate::entity::{EntityDef, FieldDef, FieldType};
    use std::cell::RefCell;
    use std::collections::HashMap;

    /// 记录型最小后端：把每次"终点方法"调用记为字符串事件
    struct RecordingBackend {
        log: std::sync::Mutex<Vec<String>>,
    }

    impl RecordingBackend {
        fn new() -> Self {
            Self { log: std::sync::Mutex::new(Vec::new()) }
        }
        fn events(&self) -> Vec<String> {
            self.log.lock().unwrap().clone()
        }
    }

    impl StorageBackend for RecordingBackend {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn open(&self, _p: &std::path::Path) -> crate::error::PksResult<()> {
            Ok(())
        }
        fn create_table(&self, _e: &EntityDef) -> crate::error::PksResult<()> {
            Ok(())
        }
        fn drop_table(&self, _t: &str) -> crate::error::PksResult<()> {
            Ok(())
        }
        fn insert_binary(&self, _t: &str, key: i64, _v: &[CompactValue]) -> crate::error::PksResult<()> {
            self.log.lock().unwrap().push(format!("insert_binary:{key}"));
            Ok(())
        }
        fn get_raw(&self, _t: &str, _k: i64) -> crate::error::PksResult<Option<std::sync::Arc<Vec<u8>>>> {
            Ok(None)
        }
        fn get(&self, _t: &str, _k: i64) -> crate::error::PksResult<Option<std::sync::Arc<Row>>> {
            Ok(None)
        }
        fn update_binary(&self, _t: &str, key: i64, _u: &[CompactValue]) -> crate::error::PksResult<()> {
            self.log.lock().unwrap().push(format!("update_binary:{key}"));
            Ok(())
        }
        fn update(&self, _t: &str, key: i64, _v: HashMap<String, serde_json::Value>) -> crate::error::PksResult<()> {
            self.log.lock().unwrap().push(format!("update:{key}"));
            Ok(())
        }
        fn update_atomic(&self, _t: &str, key: i64, _d: &HashMap<String, serde_json::Value>) -> crate::error::PksResult<()> {
            self.log.lock().unwrap().push(format!("update_atomic:{key}"));
            Ok(())
        }
        fn delete_binary(&self, _t: &str, key: i64) -> crate::error::PksResult<()> {
            self.log.lock().unwrap().push(format!("delete_binary:{key}"));
            Ok(())
        }
        fn scan(&self, _t: &str) -> crate::error::PksResult<Vec<Row>> {
            Ok(Vec::new())
        }
        fn scan_raw(&self, _t: &str) -> crate::error::PksResult<Vec<(i64, Vec<u8>)>> {
            Ok(Vec::new())
        }
        fn scan_projected(&self, _t: &str, _f: &[String]) -> crate::error::PksResult<Vec<Row>> {
            Ok(Vec::new())
        }
        fn scan_range(&self, _t: &str, _s: i64, _e: i64) -> crate::error::PksResult<Vec<Row>> {
            Ok(Vec::new())
        }
        fn scan_filtered(
            &self,
            _t: &str,
            _f: &std::collections::HashMap<String, serde_json::Value>,
        ) -> crate::error::PksResult<Vec<Row>> {
            Ok(Vec::new())
        }
        fn count(&self, _t: &str) -> crate::error::PksResult<u64> {
            Ok(0)
        }
        fn flush(&self) -> crate::error::PksResult<()> {
            Ok(())
        }
        fn begin(&self, id: &str) -> crate::error::PksResult<Transaction> {
            Ok(Transaction {
                txn_id: id.into(),
                status: crate::backend_utils::TransactionStatus::Active,
                snapshot: HashMap::new(),
                begin_ts: 0,
                commit_ts: None,
            isolation_level: IsolationLevel::default(),
            })
        }
        fn commit(&self, _id: &str) -> crate::error::PksResult<()> {
            Ok(())
        }
        fn rollback(&self, _id: &str) -> crate::error::PksResult<()> {
            Ok(())
        }
    }

    fn row_pair(key: i64) -> (i64, HashMap<String, serde_json::Value>) {
        (
            key,
            HashMap::from([("id".to_string(), serde_json::json!(key))]),
        )
    }

    #[test]
    fn replace_binary_delegates_to_insert_binary() {
        let b = RecordingBackend::new();
        b.replace_binary("t", 5, &[CompactValue::I64(5)]).unwrap();
        assert_eq!(b.events(), vec!["insert_binary:5"], "replace→insert 垫片");
    }

    #[test]
    fn insert_json_delegates_to_insert_binary() {
        let b = RecordingBackend::new();
        let (k, vals) = row_pair(7);
        b.insert("t", k, vals).unwrap();
        assert_eq!(b.events(), vec!["insert_binary:7"]);
        // replace 同点
        let (k2, vals2) = row_pair(8);
        b.replace("t", k2, vals2).unwrap();
        assert_eq!(b.events(), vec!["insert_binary:7", "insert_binary:8"]);
    }

    #[test]
    fn with_txn_defaults_forward_without_txn() {
        let b = RecordingBackend::new();
        let (k, vals) = row_pair(1);
        b.insert_with_txn("t", k, vals, Some("tx")).unwrap();
        let (k2, vals2) = row_pair(2);
        b.replace_with_txn("t", k2, vals2, None).unwrap();
        b.update_with_txn("t", 3, HashMap::from([("a".to_string(), serde_json::json!(1))]), Some("tx")).unwrap();
        b.update_atomic_with_txn("t", 4, &HashMap::new(), Some("tx")).unwrap();
        b.delete_with_txn("t", 5, None).unwrap();
        assert_eq!(
            b.events(),
            vec!["insert_binary:1", "insert_binary:2", "update:3", "update_atomic:4", "delete_binary:5"],
            "with_txn 族垫片转发（txn 参数被垫片丢弃，归属语义由覆盖方提供）"
        );
    }

    #[test]
    fn insert_many_default_loops_insert_binary() {
        let b = RecordingBackend::new();
        let rows = vec![row_pair(1), row_pair(2), row_pair(3)];
        b.insert_many("t", &rows).unwrap();
        assert_eq!(b.events(), vec!["insert_binary:1", "insert_binary:2", "insert_binary:3"], "逐条垫片");
    }

    #[test]
    fn update_many_default_loops_update_with_txn() {
        let b = RecordingBackend::new();
        let vals = HashMap::from([("v".to_string(), serde_json::json!(1))]);
        b.update_many_with_txn("t", &[1, 2], &vals, None).unwrap();
        assert_eq!(b.events(), vec!["update:1", "update:2"], "update_many 逐条垫片");
    }

    #[test]
    fn replace_many_default_loops_replace() {
        let b = RecordingBackend::new();
        let rows = vec![row_pair(9), row_pair(10)];
        b.replace_many("t", &rows).unwrap();
        assert_eq!(b.events(), vec!["insert_binary:9", "insert_binary:10"]);
    }

    #[test]
    fn delete_delegates_to_delete_binary() {
        let b = RecordingBackend::new();
        b.delete("t", 42).unwrap();
        assert_eq!(b.events(), vec!["delete_binary:42"]);
    }

    #[test]
    fn config_shim_setters_silent_ok() {
        let b = RecordingBackend::new();
        // 默认垫片：set 系 Ok 空操作、get 系返回安全默认
        b.set_region_size(1024).unwrap();
        b.set_gc_threshold(10).unwrap();
        b.set_compression(true).unwrap();
        b.set_flush_interval_ms(100).unwrap();
        assert!(!b.get_encryption_enabled(), "默认无加密");
        assert!(b.list_tables().unwrap().is_empty(), "默认空表清单");
        assert!(b.table_has_field("t", "f") == false, "默认无字段");
        assert!(!b.needs_two_phase(&[]).unwrap(), "默认单阶段提交");
    }

    #[test]
    fn insert_many_binary_default_via_replace_binary_chain() {
        // insert_many_binary 默认：转 (key, values) 逐条走 insert_binary
        let b = RecordingBackend::new();
        let vals = [CompactValue::I64(1)];
        let rows = [(1i64, &vals[..])];
        b.insert_many_binary("t", &rows).unwrap();
        assert_eq!(b.events(), vec!["insert_binary:1"]);
    }
}
