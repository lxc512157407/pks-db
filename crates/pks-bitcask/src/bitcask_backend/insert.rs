/// Bitcask 后端插入操作模块
use pks_common::entity::FieldType;
use pks_common::error::PksResult;
use crate::bitcask::cpu_cache::optimal_workset_per_thread;
use crate::bitcask_backend::open::BitcaskBackend;
use crate::bitcask_backend::serialize::{serialize_row_safe, serialize_values_safe};
use pks_common::value::CompactValue;
use pks_common::value::Row;
use smallvec::SmallVec;
use std::sync::Arc;

/// 根据 schema 字段定义估算单条记录的序列化字节数
///
/// 有 schema：按字段类型精确计算，建表后固定不变
/// 无 schema：返回 0（由调用方序列化第一条数据兜底）
fn estimate_record_size_from_schema(
    table: &str,
    entity_graph: &dashmap::DashMap<String, pks_common::entity::EntityDef>,
) -> usize {
    let entity = match pks_common::entity::registry::get_entity(entity_graph, table) {
        Some(e) => e,
        None => return 0,
    };
    if entity.fields.is_empty() {
        return 0;
    }

    let mut size = 9usize; // format byte(1) + key(8)

    // V2 bitmap 格式：bitmap(8) + 各非 null 字段值
    size += 8; // bitmap
    for field in &entity.fields {
        size += field_type_value_size(&field.field_type);
    }

    size
}

/// 估算单个字段值的序列化字节数（V2 紧凑格式）
fn field_type_value_size(ft: &FieldType) -> usize {
    match ft {
        FieldType::I64
        | FieldType::F64
        | FieldType::Timestamp
        | FieldType::Time
        | FieldType::Date
        | FieldType::Serial => 1 + 8,
        FieldType::Bool => 1 + 1,
        FieldType::Uuid => 1 + 16,
        FieldType::Decimal { .. } => 1 + 16, // tag + i128
        // 变长类型：tag + u32 len + 平均数据
        FieldType::String => 1 + 4 + 24, // 平均 24B（name/email/phone 等）
        FieldType::Bytes => 1 + 4 + 32,
        FieldType::Json => 1 + 4 + 64,
        FieldType::Enum { values } => {
            let avg = values.iter().map(|v| v.len()).next().unwrap_or(8);
            1 + 4 + avg
        }
        FieldType::Array {
            element_type,
            length,
        } => {
            let elem = field_type_value_size(element_type);
            let count = length.unwrap_or(8);
            1 + 4 + elem * count
        }
        FieldType::Struct { fields } => {
            let inner: usize = fields
                .iter()
                .map(|f| field_type_value_size(&f.field_type))
                .sum();
            1 + inner
        }
        // batch-3：向量 = tag + u32 len + dim×4B（f32 平铺）
        FieldType::Vector { dim } => 1 + 4 + *dim as usize * 4,
        // Interval（plan54 D11①）：预估上界 = tag + Arrow MonthDayNano
        // 三元组 16B（months i32 + days i32 + nanos i64）——热区仅预估尺寸
        // 用于容量规划，非精确承诺
        FieldType::Interval { .. } => 1 + 16,
    }
}

impl BitcaskBackend {
    /// 直接写入 Row
    pub fn insert_row_impl(&self, table: &str, row: &Row) -> PksResult<()> {
        self.insert_row_with_txn_impl(table, row, None)
    }

    /// 直接写入 Row，并将插入快照归属到指定事务
    pub fn insert_row_with_txn_impl(
        &self,
        table: &str,
        row: &Row,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        let plain = self.serialize_row_for_table(row, table);
        let data = self.seal_value_bytes(&plain)?;
        let key_bytes = row.key.to_le_bytes();
        // DirectIndex 由 engine.insert 内部 refresh_direct_index 自动维护（engine/insert.rs:122），
        // 无需 backend 层重复 di.set。
        self.engine
            .insert(table, &key_bytes, &data)
            ?;
        // A76: 为所属事务保存插入记录快照（rollback 时删除该行）
        self.save_insert_to_snapshot(table, row.key, txn_id)?;
        self.record_cache
            .write()
            .entry(table.to_string())
            .or_default()
            .insert(row.key, Arc::new(row.clone()));
        // Layer 5：插入新行时清除 deleted_keys tombstone
        self.deleted_keys
            .write()
            .entry(table.to_string())
            .or_default()
            .remove(&row.key);
        Ok(())
    }

    /// 直接批量写入 Row
    pub(crate) fn insert_many_rows_impl(&self, table: &str, rows: &[(i64, Row)]) -> PksResult<()> {
        self.insert_many_rows_with_txn_impl(table, rows, None)
    }

    /// A63: 批量写入并支持事务快照
    pub(crate) fn insert_many_rows_with_txn_impl(
        &self,
        table: &str,
        rows: &[(i64, Row)],
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        let schema_available = self.is_schema_registered(table);
        // 同步序列化：不再 spawn 嵌套线程池
        //
        // 此前每 batch spawn available_parallelism()（32核=32线程）做序列化，
        // 与外层写入线程叠加后（8×32=256线程挤32核）→ context switch 爆炸，
        // 多核扩展性急剧退化。序列化是 CPU-bound 轻量操作，
        // spawn + join 的开销（~10μs/线程）远大于序列化收益。
        // 改为调用线程内同步完成，让真正的并行度交由外层写入线程控制。
        let pairs: Vec<(Vec<u8>, Vec<u8>)> = rows
            .iter()
            .map(|(key, row)| {
                let data = serialize_row_safe(row, schema_available);
                (key.to_le_bytes().to_vec(), data)
            })
            .collect();

        let pairs: Vec<(Vec<u8>, Vec<u8>)> = pairs
            .into_iter()
            .map(|(key, data)| Ok((key, self.seal_value_bytes(&data)?)))
            .collect::<PksResult<_>>()?;

        // DirectIndex 由 engine.insert_many 内部 refresh_direct_index 自动维护，
        // 无需 backend 层重复 di.set。
        self.engine
            .insert_many(table, &pairs)
            ?;
        // 快路径：txn_id 为 None 时跳过事务快照（save_insert_to_snapshot 内部也会短路）
        if txn_id.is_some() {
            for (key, _row) in rows {
                self.save_insert_to_snapshot(table, *key, txn_id)?;
            }
        }
        // record_cache 仅对小批量有意义；大批量写入时跳过缓存更新，
        // 避免全局写锁成为多线程瓶颈。读取时会从 engine lazy-load。
        if rows.len() <= 1024 {
            // plan43 M3（2026-09-12 重设计）：超限时拒绝准入，零清理成本
            let admit = self.record_cache_admit();
            let mut cache = self.record_cache.write();
            let table_cache = cache.entry(table.to_string()).or_default();
            for (key, row) in rows {
                if admit {
                    table_cache.insert(*key, Arc::new(row.clone()));
                }
            }
            // Layer 5：插入新行时清除 deleted_keys tombstone，保证后续 get_impl
            // 不因 tombstone 误判行已删除。
            self.deleted_keys
                .write()
                .entry(table.to_string())
                .or_default()
                .clear();
        }

        Ok(())
    }

    #[allow(dead_code)]
    pub(crate) fn insert_many_binary_impl(
        &self,
        table: &str,
        rows: &[(i64, SmallVec<[CompactValue; 32]>)],
    ) -> PksResult<()> {
        if rows.is_empty() {
            return Ok(());
        }
        // 转换为引用切片，复用同一个零 clone 内部路径
        let refs: Vec<(i64, &[CompactValue])> =
            rows.iter().map(|(k, v)| (*k, v.as_slice())).collect();
        self.insert_many_binary_refs_impl(table, &refs)
    }

    /// 零 clone 批量写入入口：直接接受 (i64, &[CompactValue]) 切片
    ///
    /// 避免 backend_impl.rs 里 insert_many_binary 的 `.cloned()` 开销。
    /// 每个 CompactValue 只借用，不复制。
    pub(crate) fn insert_many_binary_refs_impl(
        &self,
        table: &str,
        rows: &[(i64, &[CompactValue])],
    ) -> PksResult<()> {
        if rows.is_empty() {
            return Ok(());
        }

        // L3 缓存友好的自适应分批
        //
        // 策略：workset = min(L2, L3 / 逻辑核数)
        //   - L2 每核独占，不随线程数变化（典型 1MB）
        //   - L3 所有核共享，按逻辑核数分摊（32核 32MB → 1MB/核）
        //   - 取较小值保证工作集不溢出
        //
        // CPUID 实时探测缓存大小，适配不同硬件。
        let target_workset = optimal_workset_per_thread();

        let schema_available = self.is_schema_registered(table);

        // 有 schema → 按字段类型精确估算（建表后固定不变，O(1)）
        // 无 schema → 序列化第一条数据兜底
        let avg_record_size = {
            let from_schema = estimate_record_size_from_schema(table, &self.entity_graph_arc());
            if from_schema > 0 {
                from_schema
            } else if !rows.is_empty() {
                let field_names = self.cached_field_names(table);
                let sample =
                    serialize_values_safe(rows[0].0, &field_names, rows[0].1, schema_available);
                sample.len() + 8
            } else {
                128
            }
        };
        let l3_batch = (target_workset / avg_record_size.max(1)).clamp(500, 50_000);

        if rows.len() <= l3_batch {
            return self.insert_many_binary_refs_single(table, rows);
        }
        for chunk in rows.chunks(l3_batch) {
            self.insert_many_binary_refs_single(table, chunk)?;
        }
        Ok(())
    }

    fn insert_many_binary_refs_single(
        &self,
        table: &str,
        rows: &[(i64, &[CompactValue])],
    ) -> PksResult<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let schema_available = self.is_schema_registered(table);
        let field_names = self.cached_field_names(table);

        // 零 clone 快路径：直接序列化 CompactValue → bytes，跳过 Row 构造
        let pairs: Vec<(Vec<u8>, Vec<u8>)> = rows
            .iter()
            .map(|(key, values)| {
                let data = serialize_values_safe(*key, &field_names, values, schema_available);
                let sealed = self.seal_value_bytes(&data)?;
                Ok((key.to_le_bytes().to_vec(), sealed))
            })
            .collect::<PksResult<_>>()?;

        // DirectIndex 由 engine.insert_many 内部 refresh_direct_index 自动维护，
        // 无需 backend 层重复 di.set/set_batch。
        self.engine
            .insert_many(table, &pairs)
            ?;
        Ok(())
    }

    /// Shared-nothing 快路径批量插入（IoT/日志场景最优解）
    ///
    /// 与 insert_many_binary_impl 的区别：走 engine.insert_many_raw，
    /// 绕过 field_indexes 全局写锁，仅更新分片化 index + ShardedKeySet。
    /// 写入后可通过 build_secondary_indexes 异步补建字段索引。
    #[allow(dead_code)]
    pub(crate) fn insert_many_binary_raw_impl(
        &self,
        table: &str,
        rows: &[(i64, SmallVec<[CompactValue; 32]>)],
    ) -> PksResult<u64> {
        if rows.is_empty() {
            return Ok(0);
        }
        let schema_available = self.is_schema_registered(table);
        let field_names = self.cached_field_names(table);
        // 零 clone 快路径：直接序列化，跳过 Row 构造
        let pairs: Vec<(Vec<u8>, Vec<u8>)> = rows
            .iter()
            .map(|(key, values)| {
                let data = serialize_values_safe(*key, &field_names, values, schema_available);
                Ok((key.to_le_bytes().to_vec(), self.seal_value_bytes(&data)?))
            })
            .collect::<PksResult<_>>()?;

        // DirectIndex 由 engine.insert_many_raw 内部 refresh_direct_index 自动维护（engine/insert.rs:346-349），
        // 无需 backend 层重复 di.set。
        let count = self
            .engine
            .insert_many_raw(table, &pairs)
            ?;

        Ok(count)
    }

    /// 直接写入 Row（全量替换，PUT 语义）
    pub(crate) fn replace_row_impl(&self, table: &str, row: &Row) -> PksResult<()> {
        self.replace_row_with_txn_impl(table, row, None)
    }

    /// 直接写入 Row，支持事务快照（PUT 语义）
    ///
    /// 与 insert_row_with_txn_impl 的区别：
    /// - 允许覆盖已有主键（PUT 语义）
    /// - 覆盖时保存旧值快照（rollback 可还原），插入时保存插入快照（rollback 可删除）
    pub(crate) fn replace_row_with_txn_impl(
        &self,
        table: &str,
        row: &Row,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        let plain = self.serialize_row_for_table(row, table);
        let data = self.seal_value_bytes(&plain)?;
        let key_bytes = row.key.to_le_bytes();

        // 读取旧值（用于事务快照）
        let old_bytes = self
            .engine
            .get(table, &key_bytes)
            ?;

        if let Some(ref old) = old_bytes {
            // 覆盖已有行：保存旧值快照（rollback 还原）
            self.save_to_snapshot(table, row.key, old, txn_id)?;
        } else {
            // 新插入行：保存插入快照（rollback 删除）
            self.save_insert_to_snapshot(table, row.key, txn_id)?;
        }

        self.engine
            .insert(table, &key_bytes, &data)
            ?;

        // record_cache 直接覆盖（PUT 语义允许主键相同）；
        // plan43 M3（2026-09-12 重设计）：超限时拒绝准入，零清理成本
        if self.record_cache_admit() {
            self.record_cache
                .write()
                .entry(table.to_string())
                .or_default()
                .insert(row.key, Arc::new(row.clone()));
        }
        Ok(())
    }

    /// 直接批量写入 Row（全量替换，PUT 语义）
    #[allow(dead_code)] // 无事务便捷包装：调用方当前统一走 with_txn 版本
    pub(crate) fn replace_many_rows_impl(&self, table: &str, rows: &[(i64, Row)]) -> PksResult<()> {
        self.replace_many_rows_with_txn_impl(table, rows, None)
    }

    /// 批量写入 Row，支持事务快照（PUT 语义）
    pub(crate) fn replace_many_rows_with_txn_impl(
        &self,
        table: &str,
        rows: &[(i64, Row)],
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let schema_available = self.is_schema_registered(table);
        let _field_names = self.cached_field_names(table);

        // 阶段1：批量序列化 + 保存事务快照
        let mut pairs: Vec<(Vec<u8>, Vec<u8>)> = Vec::with_capacity(rows.len());
        for (key, row) in rows {
            let key_bytes = key.to_le_bytes();

            // 读取旧值（用于事务快照）
            let old_bytes = self
                .engine
                .get(table, &key_bytes)
                ?;

            if let Some(ref old) = old_bytes {
                self.save_to_snapshot(table, *key, old, txn_id)?;
            } else {
                self.save_insert_to_snapshot(table, *key, txn_id)?;
            }

            let data = serialize_row_safe(row, schema_available);
            let sealed = self.seal_value_bytes(&data)?;
            pairs.push((key_bytes.to_vec(), sealed));
        }

        // 阶段2：一次 journal append（DirectIndex 自动维护）
        self.engine
            .insert_many(table, &pairs)
            ?;

        // 阶段3：更新 record_cache
        if txn_id.is_some() || !self.transactions.read().is_ok_and(|t| t.is_empty()) {
            // 有活跃事务时逐行保存快照（上面已在循环中处理）
        }
        // 阶段3：更新 record_cache（plan43 M3 2026-09-12 重设计：超限拒绝准入）
        if self.record_cache_admit() {
            for (key, row) in rows {
                self.record_cache
                    .write()
                    .entry(table.to_string())
                    .or_default()
                    .insert(*key, Arc::new(row.clone()));
            }
        }
        Ok(())
    }

    /// 零 clone 批量全量替换入口（PUT 语义）
    ///
    /// 与 insert_many_binary 的区别：允许覆盖已有主键，不检查重复键。
    pub(crate) fn replace_many_binary_refs_impl(
        &self,
        table: &str,
        rows: &[(i64, &[CompactValue])],
    ) -> PksResult<()> {
        if rows.is_empty() {
            return Ok(());
        }

        let target_workset = optimal_workset_per_thread();
        let schema_available = self.is_schema_registered(table);
        let field_names = self.cached_field_names(table);

        let avg_record_size = {
            let from_schema = estimate_record_size_from_schema(table, &self.entity_graph_arc());
            if from_schema > 0 {
                from_schema
            } else if !rows.is_empty() {
                let sample =
                    serialize_values_safe(rows[0].0, &field_names, rows[0].1, schema_available);
                sample.len() + 8
            } else {
                128
            }
        };
        let l3_batch = (target_workset / avg_record_size.max(1)).clamp(500, 50_000);

        if rows.len() <= l3_batch {
            self.replace_many_binary_refs_single(table, rows)?;
        } else {
            for chunk in rows.chunks(l3_batch) {
                self.replace_many_binary_refs_single(table, chunk)?;
            }
        }
        Ok(())
    }

    /// 单批次零 clone 批量全量替换（PUT 语义）
    fn replace_many_binary_refs_single(
        &self,
        table: &str,
        rows: &[(i64, &[CompactValue])],
    ) -> PksResult<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let schema_available = self.is_schema_registered(table);
        let field_names = self.cached_field_names(table);

        // 零 clone 快路径：直接序列化 CompactValue → bytes，跳过 Row 构造
        let pairs: Vec<(Vec<u8>, Vec<u8>)> = rows
            .iter()
            .map(|(key, values)| {
                let data = serialize_values_safe(*key, &field_names, values, schema_available);
                let sealed = self.seal_value_bytes(&data)?;
                Ok((key.to_le_bytes().to_vec(), sealed))
            })
            .collect::<PksResult<_>>()?;

        self.engine
            .insert_many(table, &pairs)
            ?;
        Ok(())
    }
}

// ═══════════════════════════════════════════════════════════════════════
// R3 全量批（plan41-coverage-closure，2026-09-17）：field_type_value_size
// 全变体 / record size 估算 / insert→tombstone 清除（Layer5）/ replace PUT
// 语义 + rollback 快照还原（insert 快照删行 / 覆盖快照还原旧值）/ 批量等价。
// ═══════════════════════════════════════════════════════════════════════
#[cfg(test)]
mod insert_deep_tests {
    use super::*;
    use pks_common::storage_backend::StorageBackend as _;
    use pks_common::entity::{EntityDef, FieldDef};

    fn backend() -> BitcaskBackend {
        BitcaskBackend::open_memory().unwrap()
    }

    fn entity(name: &str) -> EntityDef {
        EntityDef {
            table_name: name.into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
            ],
            ..Default::default()
        }
    }

    fn two_i64_row(key: i64, v: i64) -> Row {
        Row {
            key,
            field_names: std::sync::Arc::new(vec!["id".into(), "v".into()]),
            values: SmallVec::from_vec(vec![CompactValue::I64(key), CompactValue::I64(v)]),
        }
    }

    #[test]
    fn field_type_value_size_exact_matrix() {
        use FieldType as FT;
        assert_eq!(field_type_value_size(&FT::I64), 9, "tag(1)+8");
        assert_eq!(field_type_value_size(&FT::F64), 9);
        assert_eq!(field_type_value_size(&FT::Timestamp), 9);
        assert_eq!(field_type_value_size(&FT::Time), 9);
        assert_eq!(field_type_value_size(&FT::Date), 9);
        assert_eq!(field_type_value_size(&FT::Serial), 9);
        assert_eq!(field_type_value_size(&FT::Bool), 2, "tag(1)+1");
        assert_eq!(field_type_value_size(&FT::Uuid), 17, "tag(1)+16");
        assert_eq!(field_type_value_size(&FT::Decimal { precision: 38, scale: 4 }), 17);
        assert_eq!(field_type_value_size(&FT::String), 29, "tag(1)+len(4)+avg24");
        assert_eq!(field_type_value_size(&FT::Bytes), 37);
        assert_eq!(field_type_value_size(&FT::Json), 69);
        assert_eq!(
            field_type_value_size(&FT::Enum { values: vec!["abcd".into(), "xy".into()] }),
            1 + 4 + 4,
            "avg = 首个值长度"
        );
        assert_eq!(
            field_type_value_size(&FT::Array { element_type: Box::new(FT::I64), length: None }),
            1 + 4 + 9 * 8,
            "length None → 默认 8"
        );
        assert_eq!(
            field_type_value_size(&FT::Array { element_type: Box::new(FT::Bool), length: Some(3) }),
            1 + 4 + 2 * 3
        );
        assert_eq!(
            field_type_value_size(&FT::Struct {
                fields: vec![
                    FieldDef { name: "x".into(), field_type: FT::I64, ..Default::default() },
                    FieldDef { name: "y".into(), field_type: FT::Bool, ..Default::default() },
                ],
            }),
            1 + 9 + 2,
            "tag(1) + Σ 内部"
        );
    }

    #[test]
    fn estimate_record_size_schema_vs_missing() {
        let b = backend();
        b.create_table(&entity("est")).unwrap();
        // base 9 + bitmap 8 + id(9) + v(9) = 35
        assert_eq!(estimate_record_size_from_schema("est", &b.entity_graph_arc()), 35);
        assert_eq!(estimate_record_size_from_schema("ghost", &b.entity_graph_arc()), 0, "未注册表 0");
        let empty = EntityDef { table_name: "mt".into(), ..Default::default() };
        b.create_table(&empty).unwrap();
        assert_eq!(estimate_record_size_from_schema("mt", &b.entity_graph_arc()), 0, "空字段表 0");
    }

    #[test]
    fn insert_row_roundtrip_and_tombstone_clear() {
        // Layer 5 回归锚：delete 后重插同 key，get 不因 tombstone 误判已删
        let b = backend();
        b.create_table(&entity("tc")).unwrap();
        b.insert_row_impl("tc", &two_i64_row(1, 100)).unwrap();
        assert_eq!(
            b.get("tc", 1).unwrap().map(|r| r.values[1].to_json_value()),
            Some(serde_json::json!(100))
        );
        b.delete_binary("tc", 1).unwrap();
        assert!(b.get("tc", 1).unwrap().is_none(), "删除后 None");
        b.insert_row_impl("tc", &two_i64_row(1, 200)).unwrap();
        assert_eq!(
            b.get("tc", 1).unwrap().map(|r| r.values[1].to_json_value()),
            Some(serde_json::json!(200)),
            "重插复活（tombstone 清除契约）"
        );
    }

    #[test]
    fn insert_many_rows_batch_semantics() {
        let b = backend();
        b.create_table(&entity("mb")).unwrap();
        let rows: Vec<(i64, Row)> = (1..=50).map(|i| (i, two_i64_row(i, i * 2))).collect();
        b.insert_many_rows_impl("mb", &rows).unwrap();
        assert_eq!(b.count("mb").unwrap(), 50);
        assert_eq!(
            b.get("mb", 25).unwrap().map(|r| r.values[1].to_json_value()),
            Some(serde_json::json!(50))
        );
    }

    #[test]
    fn insert_many_binary_refs_chunked_equivalence() {
        let b = backend();
        b.create_table(&entity("ch")).unwrap();
        let rows: Vec<(i64, Vec<CompactValue>)> = (1..=2000)
            .map(|i| (i, vec![CompactValue::I64(i), CompactValue::I64(i)]))
            .collect();
        let refs: Vec<(i64, &[CompactValue])> =
            rows.iter().map(|(k, v)| (*k, v.as_slice())).collect();
        b.insert_many_binary_refs_impl("ch", &refs).unwrap();
        assert_eq!(b.count("ch").unwrap(), 2000, "分批与单批行为等价：全量落库");
    }

    /// ★ 核心契约：replace 的两种事务快照（insert 快照删行 / 覆盖快照还原旧值）
    #[test]
    fn replace_txn_snapshot_semantics() {
        let b = backend();
        b.create_table(&entity("rs")).unwrap();
        b.insert_row_impl("rs", &two_i64_row(1, 100)).unwrap();

        // 场景 A：replace 新 key（insert 快照）→ rollback 删行
        b.begin("txn-a").unwrap();
        b.replace_row_with_txn_impl("rs", &two_i64_row(2, 200), Some("txn-a")).unwrap();
        assert!(b.get("rs", 2).unwrap().is_some());
        b.rollback("txn-a").unwrap();
        assert!(b.get("rs", 2).unwrap().is_none(), "新插入行 rollback 删除");

        // 场景 B：replace 已有 key 改值（旧值快照）→ rollback 还原 100
        b.begin("txn-b").unwrap();
        b.replace_row_with_txn_impl("rs", &two_i64_row(1, 111), Some("txn-b")).unwrap();
        assert_eq!(
            b.get("rs", 1).unwrap().map(|r| r.values[1].to_json_value()),
            Some(serde_json::json!(111))
        );
        b.rollback("txn-b").unwrap();
        assert_eq!(
            b.get("rs", 1).unwrap().map(|r| r.values[1].to_json_value()),
            Some(serde_json::json!(100)),
            "覆盖行 rollback 还原旧值 100"
        );

        // 场景 C：commit 不撤销
        b.begin("txn-c").unwrap();
        b.replace_row_with_txn_impl("rs", &two_i64_row(1, 222), Some("txn-c")).unwrap();
        b.commit("txn-c").unwrap();
        assert_eq!(
            b.get("rs", 1).unwrap().map(|r| r.values[1].to_json_value()),
            Some(serde_json::json!(222))
        );
    }

    #[test]
    fn replace_many_binary_overwrites_without_duplicate_check() {
        let b = backend();
        b.create_table(&entity("rm")).unwrap();
        b.insert_row_impl("rm", &two_i64_row(1, 1)).unwrap();
        let rows: Vec<(i64, Vec<CompactValue>)> = vec![
            (1, vec![CompactValue::I64(1), CompactValue::I64(111)]),
            (2, vec![CompactValue::I64(2), CompactValue::I64(222)]),
        ];
        let refs: Vec<(i64, &[CompactValue])> =
            rows.iter().map(|(k, v)| (*k, v.as_slice())).collect();
        b.replace_many_binary_refs_impl("rm", &refs).unwrap();
        let all = b.scan("rm").unwrap();
        assert_eq!(all.len(), 2, "覆盖不增行");
        let v1 = all.iter().find(|r| r.key == 1).map(|r| r.values[1].to_json_value());
        assert_eq!(v1, Some(serde_json::json!(111)), "旧键被覆盖");
    }

    #[test]
    fn replace_many_rows_with_txn_rollback_restores_batch() {
        let b = backend();
        b.create_table(&entity("rb")).unwrap();
        b.insert_row_impl("rb", &two_i64_row(1, 100)).unwrap();
        b.begin("txn-rb").unwrap();
        let rows: Vec<(i64, Row)> = vec![
            (1, two_i64_row(1, 111)), // 覆盖：快照旧值 100
            (2, two_i64_row(2, 222)), // 新插入：insert 快照
        ];
        b.replace_many_rows_with_txn_impl("rb", &rows, Some("txn-rb")).unwrap();
        b.rollback("txn-rb").unwrap();
        assert_eq!(
            b.get("rb", 1).unwrap().map(|r| r.values[1].to_json_value()),
            Some(serde_json::json!(100)),
            "覆盖行还原旧值"
        );
        assert!(b.get("rb", 2).unwrap().is_none(), "新增行被删除");
    }
}
