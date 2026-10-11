use super::*;
impl PaxBackend {
    /// plan28 W8 补口：bitcask 热区行按 schema 归一 Decimal/F64 列形态。
    ///
    /// 热区行来自 bitcask 行存（无 schema 解码），Decimal 字段停留在
    /// 字符串/数字形态；而 pax 行扫描（rows_scan）与块路径都产出
    /// `CompactValue::Decimal128`。同一列旋转前后形态漂移会让 DSQP 聚合
    /// 的 i128 精确通道（decimal_field）失效、ORDER BY 落入 (Str,Str)
    /// 字典序（"9.99" > "10.00"）、canonical 输出补零缺位。
    ///
    /// 归一语义与 `PaxTable::normalize_decimal_row` / `normalize_f64_string_row`
    /// 逐字相同（按行内字段名对齐 schema——热区行可能是投影裁剪后的子集）；
    /// 无 schema 的表 / 无 Decimal+F64 列的表零开销跳过；幂等（已是
    /// Decimal128 的值原样保留，脏字符串保持原样——写入侧已置 null 位）。
    pub(crate) fn normalize_hot_rows(&self, table: &str, rows: &mut [Row]) {
        if rows.is_empty() {
            return;
        }
        let Some(entity) = self.entity_graph.read().get(table).map(|e| e.value().clone()) else {
            return;
        };
        let has_decimal_or_f64 = entity
            .fields
            .iter()
            .any(|f| matches!(f.field_type, pks_common::entity::FieldType::Decimal { .. } | pks_common::entity::FieldType::F64));
        if !has_decimal_or_f64 {
            return;
        }
        for row in rows.iter_mut() {
            let mut dec: Vec<(usize, u8)> = Vec::new();
            let mut f64s: Vec<usize> = Vec::new();
            for (i, name) in row.field_names.iter().enumerate() {
                match entity
                    .fields
                    .iter()
                    .find(|f| &f.name == name)
                    .map(|f| &f.field_type)
                {
                    Some(pks_common::entity::FieldType::Decimal { scale, .. }) => {
                        dec.push((i, *scale));
                    }
                    Some(pks_common::entity::FieldType::F64) => f64s.push(i),
                    _ => {}
                }
            }
            if dec.is_empty() && f64s.is_empty() {
                continue;
            }
            PaxTable::normalize_decimal_row(&dec, row);
            PaxTable::normalize_f64_string_row(&f64s, row);
        }
    }

    /// 全表扫描
    pub(crate) fn do_scan(&self, table: &str) -> PksResult<Vec<Row>> {
        self.promote_warm_blocks(table);
        let Some(table_arc) = self.tables.get(table) else {
            return Err(PksError::StorageError(format!("table {} not found", table)));
        };
        let t = table_arc.lock();
        let mut rows = t.scan_all();
        t.attach_system_values_batch(&mut rows);
        Ok(rows)
    }
    /// 投影扫描
    pub(crate) fn do_scan_projected(&self, table: &str, fields: &[String]) -> PksResult<Vec<Row>> {
        self.promote_warm_blocks(table);
        let Some(table_arc) = self.tables.get(table) else {
            return Err(PksError::StorageError(format!("table {} not found", table)));
        };
        let t = table_arc.lock();
        let mut rows = t.scan_projected(fields);
        t.attach_system_values_batch(&mut rows);
        Ok(rows)
    }
    /// 过滤扫描（支持 GPU 加速）
    pub(crate) fn do_scan_filtered(
        &self,
        table: &str,
        filters: &HashMap<String, Value>,
    ) -> PksResult<Vec<Row>> {
        self.promote_warm_blocks(table);
        let Some(table_arc) = self.tables.get(table) else {
            return Err(PksError::StorageError(format!("table {} not found", table)));
        };
        let t = table_arc.lock();
        // GPU 路径只扫列存 blocks（build_rows_from_gpu_indices 以块内行号为
        // 索引域），buffer/buffer_compact 未旋转行不在其输入——命中后必须
        // 补扫行缓冲区再返回，否则未满 BLOCK_SIZE 的最新行全部漏掉
        // （SLT index/delete 实锤：块内行 ≥5000 触发 GPU 后，DELETE 的
        // scan_filtered 漏 buffer 行 → 漏删 → 后续查询读到"复活"行）。
        if let Some(mut gpu_rows) = self.gpu_scan_filtered(&t, filters) {
            gpu_rows.extend(t.scan_buffer_filtered(filters));
            t.attach_system_values_batch(&mut gpu_rows);
            return Ok(gpu_rows);
        }
        let mut rows = t.scan_filtered(filters);
        t.attach_system_values_batch(&mut rows);
        Ok(rows)
    }
    /// 过滤+投影组合扫描（命中行只组装投影列）
    pub(crate) fn do_scan_filtered_projected(
        &self,
        table: &str,
        filters: &HashMap<String, Value>,
        fields: &[String],
    ) -> PksResult<Vec<Row>> {
        self.promote_warm_blocks(table);
        let Some(table_arc) = self.tables.get(table) else {
            return Err(PksError::StorageError(format!("table {} not found", table)));
        };
        let t = table_arc.lock();
        // 🔴 57-🔴-9 根修（2026-10-11，sqlite index/view 族 50 条投影丢失实锤）：
        // GPU 快路径（≥5000 行激活）不接投影参数，build_rows_from_gpu_indices
        // 恒整行组装——带投影调用时此处抢先 return 直接丢弃 fields，SELECT pk
        // 返回整行（v6 账本 index/view/10000 的 45,780 vs 6,540 值数错）。
        // 修法：fields 非空时绕过 GPU 交回 CPU 投影扫描（语义等价，裁列在
        // scan_single_block 的 ProjectionSpec 完成）；GPU 投影下推留待后续
        // （把 proj 传进 build_rows_from_gpu_indices 裁列）。
        if fields.is_empty()
            && let Some(mut gpu_rows) = self.gpu_scan_filtered(&t, filters)
        {
            gpu_rows.extend(t.scan_buffer_filtered(filters));
            t.attach_system_values_batch(&mut gpu_rows);
            return Ok(gpu_rows);
        }
        let mut rows = t.scan_filtered_projected(filters, fields);
        t.attach_system_values_batch(&mut rows);
        Ok(rows)
    }
    /// 原始二进制扫描
    pub(crate) fn do_scan_raw(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        let Some(table_arc) = self.tables.get(table) else {
            return Err(PksError::StorageError(format!("table {} not found", table)));
        };
        let t = table_arc.lock();
        let rows = t.scan_all();
        Ok(rows
            .into_iter()
            .map(|row| {
                let key = row.key;
                let mut buf = Vec::with_capacity(row.values.len() * 16);
                for val in row.values.iter() {
                    pks_common::binary_codec::encode_value_to_bytes(val, &mut buf);
                }
                (key, buf)
            })
            .collect())
    }
    /// 范围扫描（利用 key_index 避免全表扫描）
    pub(crate) fn do_scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
        self.promote_warm_blocks(table);
        let Some(table_arc) = self.tables.get(table) else {
            return Err(PksError::StorageError(format!("table {} not found", table)));
        };
        let t = table_arc.lock();
        let matched_keys: Vec<i64> = t.key_index.collect_keys(|k| k >= start && k <= end);
        let mut rows = Vec::with_capacity(matched_keys.len());
        for key in matched_keys {
            if let Some(row) = t.get(key) {
                rows.push(row);
            }
        }
        Ok(rows)
    }
    /// 全表扫描 bitcask 热区
    pub(crate) fn scan_bitcask(&self, table: &str) -> PksResult<Vec<Row>> {
        let mut rows = StorageBackend::scan(&self.bitcask, table)?;
        self.normalize_hot_rows(table, &mut rows);
        Ok(rows)
    }
    /// 投影扫描 bitcask 热区
    pub(crate) fn scan_projected_bitcask(
        &self,
        table: &str,
        fields: &[String],
    ) -> PksResult<Vec<Row>> {
        let mut rows = StorageBackend::scan_projected(&self.bitcask, table, fields)?;
        self.normalize_hot_rows(table, &mut rows);
        Ok(rows)
    }
    /// 过滤扫描 bitcask 热区
    pub(crate) fn scan_filtered_bitcask(
        &self,
        table: &str,
        filters: &HashMap<String, Value>,
    ) -> PksResult<Vec<Row>> {
        let mut rows = StorageBackend::scan_filtered(&self.bitcask, table, filters)?;
        self.normalize_hot_rows(table, &mut rows);
        Ok(rows)
    }
    /// 过滤+投影扫描 bitcask 热区（P0 修复：scan_filtered_projected 合并时
    /// 热区返回全列导致投影错位——SELECT name 返回整行。修复：热区结果
    /// 按投影列裁剪后再 merge）。
    pub(crate) fn scan_filtered_projected_bitcask(
        &self,
        table: &str,
        filters: &HashMap<String, Value>,
        fields: &[String],
    ) -> PksResult<Vec<Row>> {
        let full_rows = StorageBackend::scan_filtered(&self.bitcask, table, filters)?;
        if full_rows.is_empty() {
            return Ok(full_rows);
        }
        // 按 fields 裁剪列：只保留目标列，顺序按 fields
        let projected_fn: Arc<Vec<String>> = Arc::new(fields.iter().cloned().collect());
        let mut projected = Vec::with_capacity(full_rows.len());
        for row in full_rows {
            let full_fn = &row.field_names;
            let mut values = SmallVec::<[CompactValue; 8]>::new();
            for fname in fields.iter() {
                if let Some(idx) = full_fn.iter().position(|n| n == fname) {
                    if let Some(v) = row.values.get(idx).cloned() {
                        values.push(v);
                    } else {
                        values.push(CompactValue::Null);
                    }
                } else {
                    values.push(CompactValue::Null);
                }
            }
            projected.push(Row {
                key: row.key,
                field_names: projected_fn.clone(),
                values,

             system_values: std::collections::HashMap::new(),

             });
        }
        self.normalize_hot_rows(table, &mut projected);
        Ok(projected)
    }
    /// 原始二进制扫描 bitcask 热区
    pub(crate) fn scan_raw_bitcask(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        StorageBackend::scan_raw(&self.bitcask, table)
    }
    /// 带格式字节的原始扫描 bitcask 热区
    pub(crate) fn scan_raw_fmt_bitcask(&self, table: &str) -> PksResult<Vec<(i64, u8, Vec<u8>)>> {
        self.bitcask.scan_raw_fmt_impl(table)
    }
    /// ptr 感知变体（P1-S1）：额外返回每行扫描时刻的 record_ptr（版本号），
    /// 供 rotate 清理做 offset re-check（版本已变的 key 不删，防丢并发新写）。
    pub(crate) fn scan_raw_fmt_bitcask_with_ptr(
        &self,
        table: &str,
    ) -> PksResult<Vec<(i64, u8, Vec<u8>, u64)>> {
        self.bitcask.scan_raw_fmt_with_ptr_impl(table)
    }
    /// 范围扫描 bitcask 热区
    pub(crate) fn scan_range_bitcask(
        &self,
        table: &str,
        start: i64,
        end: i64,
    ) -> PksResult<Vec<Row>> {
        let mut rows = StorageBackend::scan_range(&self.bitcask, table, start, end)?;
        self.normalize_hot_rows(table, &mut rows);
        Ok(rows)
    }
    /// 合并 pax 和 bitcask 的行，bitcask 数据优先（更新更及时）。
    ///
    /// P0 修复（原 T2/A2）：原实现把全部行 drain 进 HashMap 再倒出——
    /// 60 万行两次全量移动 + N 次 hash，且 `into_values` 顺序未指定导致
    /// 无 ORDER BY 的查询行序不稳定、LIMIT 结果集抖动。
    /// 改为：热区 key 集合原地 retain 剔除 base 旧行 + 热区行追加尾部。
    /// base 原序保持，热区行（新写）追加——确定性行序，O(N) 单遍。
    pub(crate) fn merge_rows_by_key(base: &mut Vec<Row>, hot: Vec<Row>) {
        if hot.is_empty() {
            return;
        }
        if base.is_empty() {
            *base = hot;
            return;
        }
        // AI 原生系统列：热区行（bitcask）在二进制写入路径下可能不带系统段，
        // 若它按 key 覆盖了 pax 行（带 sidecar 系统列），会以空段遮蔽 → 向量
        // 回读丢失。行级 LWW 合并以热区为准（位置列语义不变），但系统列属独立
        // 通道，取二者中的有值者（热区空则由 base 补）。
        let base_sys: std::collections::HashMap<i64, std::collections::HashMap<String, pks_common::value::CompactValue>> =
            base.iter()
                .filter(|r| !r.system_values.is_empty())
                .map(|r| (r.key, r.system_values.clone()))
                .collect();
        let mut hot = hot;
        if !base_sys.is_empty() {
            for r in hot.iter_mut() {
                if r.system_values.is_empty()
                    && let Some(sys) = base_sys.get(&r.key)
                {
                    r.system_values = sys.clone();
                }
            }
        }
        let hot_keys: std::collections::HashSet<i64> = hot.iter().map(|r| r.key).collect();
        base.retain(|r| !hot_keys.contains(&r.key));
        base.extend(hot);
    }
    /// 合并 pax 和 bitcask 的原始行，bitcask 优先
    pub(crate) fn merge_raw_by_key(base: &mut Vec<(i64, Vec<u8>)>, hot: Vec<(i64, Vec<u8>)>) {
        let mut map: HashMap<i64, Vec<u8>> = base.drain(..).collect();
        for (k, v) in hot {
            map.insert(k, v);
        }
        base.extend(map);
    }
}
