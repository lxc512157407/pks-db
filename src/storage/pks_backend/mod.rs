//! PKS-DB 存储后端模块
//!
//! 自研 Bitcask 引擎已完全替代 emdb
//!
//! 设计原则：二进制优先
//! - 所有 JSON 操作默认调用二进制版本（通过自动转换）
//! - 后端只需实现二进制接口，JSON 接口自动工作
//! - 后端可选择性覆盖 JSON 接口以优化特定场景
//!
//! 模块结构：
//! - types：SmallStr, CompactValue, Row 类型定义
//! - compact_value_impl：CompactValue trait 实现
//! - serialize：序列化/反序列化函数
//! - transaction：事务类型定义
//! - utils：工具函数

pub mod compact_value_impl;
pub mod serialize;
pub mod timestamp;
pub mod transaction;
pub mod types;
pub mod utils;

// Re-export types
pub use timestamp::TimestampOracle;
pub use transaction::{Transaction, TransactionStatus};
pub use types::{CompactValue, Row, SmallStr};

// Re-export utilities for external use
pub use utils::{apply_update_operation_to_value, eval_filter_op, filter_rows, project_fields};

/// 后端无关的已封印 Region 元数据（供 filter_optimizer 做区域级裁剪）。
///
/// 由具体后端（如 BitcaskBackend）从自身 RegionManager 转换而来。
/// `field_min`/`field_max` 为该字段在该 Region 内的数值 min/max（None = 无统计）。
#[derive(Debug, Clone, Default)]
pub struct SealedRegionMeta {
    /// Region ID
    pub region_id: u32,
    /// 字段 → (min, max) ZoneMap
    pub field_ranges: std::collections::HashMap<String, (Option<f64>, Option<f64>)>,
}

// ========================================================================
// 类型兼容：region::RegionMeta → SealedRegionMeta（下一代架构 Breaking Change）
// ========================================================================

impl From<crate::storage::region::RegionMeta> for SealedRegionMeta {
    fn from(meta: crate::storage::region::RegionMeta) -> Self {
        let mut field_ranges: std::collections::HashMap<String, (Option<f64>, Option<f64>)> =
            std::collections::HashMap::new();
        for stripe in &meta.stripe_stats {
            for (field, min_val) in &stripe.field_min {
                let max_val = stripe.field_max.get(field);
                let min_f64 = match min_val {
                    serde_json::Value::Number(n) => n.as_f64(),
                    _ => None,
                };
                let max_f64 = max_val.and_then(|v| match v {
                    serde_json::Value::Number(n) => n.as_f64(),
                    _ => None,
                });
                field_ranges
                    .entry(field.clone())
                    .and_modify(|(cur_min, cur_max)| {
                        if let Some(new_min) = min_f64 {
                            if cur_min.map_or(true, |cur| new_min < cur) {
                                *cur_min = Some(new_min);
                            }
                        }
                        if let Some(new_max) = max_f64 {
                            if cur_max.map_or(true, |cur| new_max > cur) {
                                *cur_max = Some(new_max);
                            }
                        }
                    })
                    .or_insert((min_f64, max_f64));
            }
        }
        Self {
            region_id: meta.region_id,
            field_ranges,
        }
    }
}

/// StorageBackend trait — 统一存储后端接口
///
/// BitcaskBackend 等具体实现需实现此 trait
pub trait StorageBackend: Send + Sync {
    fn as_any(&self) -> &dyn std::any::Any;

    fn open(&self, path: &std::path::Path) -> crate::error::PksResult<()>;
    fn create_table(&self, entity: &crate::entity::EntityDef) -> crate::error::PksResult<()>;
    fn drop_table(&self, table: &str) -> crate::error::PksResult<()>;

    /// 全二进制写入（核心接口）
    fn insert_binary(
        &self,
        table: &str,
        key: i64,
        values: &[CompactValue],
    ) -> crate::error::PksResult<()>;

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
        let compact_values = utils::values_to_compact(&values, &field_names);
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
        let compact_values = utils::values_to_compact(&values, &field_names);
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
        let field_names: Vec<String> = rows[0].1.keys().cloned().collect();

        let binary_rows: Vec<(i64, Vec<CompactValue>)> = rows
            .iter()
            .map(|(key, values)| {
                let compact_values = utils::values_to_compact(values, &field_names);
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
        let field_names: Vec<String> = rows[0].1.keys().cloned().collect();
        let binary_rows: Vec<(i64, Vec<CompactValue>)> = rows
            .iter()
            .map(|(key, values)| {
                let compact_values = utils::values_to_compact(values, &field_names);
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

    /// 排序索引二分范围查找（扫描 + 数值过滤实现）
    fn find_range_sorted(&self, _field: &str, _low: f64, _high: f64) -> Vec<u64> {
        Vec::new()
    }

    fn count(&self, table: &str) -> crate::error::PksResult<u64>;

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
    /// - 默认空实现（不支持加密的后端忽略）
    fn set_encryption(&self, _enable: bool, _provider_name: &str) -> crate::error::PksResult<()> {
        Ok(())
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
    fn pitr_scan_as_of(
        &self,
        _table: &str,
        _as_of_lsn: u64,
    ) -> crate::error::PksResult<Vec<Row>> {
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

    /// D3：注入实例级 CAMAL 调优缓存（默认空；BitcaskBackend 转发给 PksEngine，
    /// 消除多实例下调优参数跨实例串扰）。
    fn set_camal_cache(
        &self,
        _cache: std::sync::Arc<crate::storage::camal_tuner::CamalParamsCache>,
    ) {
        // 默认空实现
    }

    // ─────────────────────────────────────────────────────────────────────────
    // Phase 2: 跨分片 2PC 事务扩展
    // ─────────────────────────────────────────────────────────────────────────

    /// 检测操作是否需要跨分片 2PC
    ///
    /// - 默认实现：返回 `Ok(false)`（单分片后端无需 2PC）
    /// - `RemoteShardBackend` 覆盖：查询 `TwoPhaseCoordinator::needs_two_phase()`
    fn needs_two_phase(
        &self,
        _ops: &[(String, i64)],
    ) -> crate::error::PksResult<bool> {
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
}
