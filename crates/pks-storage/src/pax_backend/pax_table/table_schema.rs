use super::*;
impl PaxTable {
    /// 列重命名（Plan52 RENAME COLUMN）：仅改 field_names + field_index，不动数据块。
    /// PaxTable 内部调用，需 Mutex 保护。
    pub fn rename_column(&mut self, old: &str, new: &str) -> PksResult<()> {
        let idx = self
            .field_names
            .iter()
            .position(|n| n == old)
            .ok_or_else(|| PksError::FieldNotFound(old.to_string()))?;

        // 重建 field_names + field_index（Arc 不可变，需替换）
        let mut new_names = self.field_names.clone();
        new_names[idx] = new.to_string();
        self.field_names = new_names;
        self.field_names_arc = Arc::new(self.field_names.clone());

        // 重建 field_index
        self.field_index.clear();
        for (i, name) in self.field_names.iter().enumerate() {
            self.field_index.insert(name.clone(), i);
        }

        Ok(())
    }

    /// 尾追加列（Plan52 ADD COLUMN）：仅改 field_names/types/index，不动数据块。
    /// 旧行该列值为 Null（V3 短行补 Null 语义）。PaxTable 内部调用，需 Mutex 保护。
    pub fn add_column(&mut self, field: &FieldDef) -> PksResult<()> {
        // 尾追加到 field_names（V3 只加不插中）
        self.field_names.push(field.name.clone());
        self.field_names_arc = Arc::new(self.field_names.clone());
        self.field_types.push(field.field_type.clone());
        self.gin_flags.push(field.json_gin);
        self.field_index
            .insert(field.name.clone(), self.field_names.len() - 1);

        // DirtyBitmap 按新列数扩（旧块缺该列位，读取时按 col_idx 越界自动补 Null）
        self.dirty.push();

        Ok(())
    }

    /// 摘列（ALTER TABLE DROP COLUMN）：物理级列移除 + schema 收缩。
    ///
    /// PAX 是列存——块内每列一个独立列数组（`PaxBlock.columns`），写缓冲区按
    /// schema 位置存元组，故摘中间列 = 删掉那一个位置上的列数组/位置槽，
    /// **不需要重写行数据**（与 `add_column` 的尾追加严格对称）。
    ///
    /// **必须做物理移除**：只改 `field_names` 会让被删列之后所有列的下标整体
    /// 前移 1，而既有数据仍按旧位排列 → 全表读错位（列 b 的值被读成列 c）。
    /// 这是本方法存在的唯一理由，删掉物理移除即数据静默损坏。
    ///
    /// 位置契约：块第 j 列 == 该块生成时刻 schema 的第 j 列。schema 只会尾追加
    /// （`add_column`），故旧块（add 之前旋转出来的）对应**新 schema 的前缀**——
    /// `idx >= block.columns.len()` 即该块本就没有这一列，跳过即可。
    ///
    /// 淘汰块（evicted）与 tiered store：数据副本留在 Warm/冷层且仍是旧列数，
    /// 淘汰块的数据副本留在 Warm/冷层且仍是旧列数，后续回填会把 N 列数据装进
    /// N-1 列 schema → 与上面同款错位。故检测到任何块被淘汰时诚实拒绝，
    /// 不做「假装成功」。
    pub fn drop_column(&mut self, column: &str) -> PksResult<()> {
        let idx = self
            .field_names
            .iter()
            .position(|n| n == column)
            .ok_or_else(|| PksError::FieldNotFound(column.to_string()))?;
        if self.field_names.len() <= 1 {
            return Err(PksError::ValidationError(format!(
                "cannot drop column '{}': table '{}' must keep at least one column",
                column, self.table_name
            )));
        }
        if self.blocks.iter().any(|b| b.evicted) {
            return Err(PksError::NotImplemented(format!(
                "DROP COLUMN on '{}' is not supported while blocks are evicted to the tiered store",
                self.table_name
            )));
        }

        // 1. 物理层：每块摘掉该位置的列数组（旧短块无此列 → 跳过）
        for block in &mut self.blocks {
            if idx < block.columns.len() {
                block.columns.remove(idx);
            }
        }
        // 2. 写缓冲区：按位置摘槽（短行同理跳过）
        for (_, vals) in &mut self.buffer {
            if idx < vals.len() {
                vals.remove(idx);
            }
        }
        for (_, vals) in &mut self.buffer_compact {
            if idx < vals.len() {
                vals.remove(idx);
            }
        }

        // 3. schema 收缩 + 索引重建
        self.field_names.remove(idx);
        self.field_types.remove(idx);
        self.gin_flags.remove(idx);
        self.field_names_arc = Arc::new(self.field_names.clone());
        self.field_index.clear();
        for (i, name) in self.field_names.iter().enumerate() {
            self.field_index.insert(name.clone(), i);
        }

        // 4. 脏标记：列位图按新宽度重建并全脏 + 块级全脏。
        //    已落盘/已 checkpoint 的旧块仍是 N 列，必须在下一次 checkpoint 被
        //    N-1 列版本整体覆盖——否则崩溃重放会把 N 列数据装进 N-1 列 schema
        //    （与上方错位同源）。add_column 无此风险（缺尾列补 Null 即正确答案）。
        let dirty = crate::pax_double_buffer::DirtyBitmap::new(self.field_names.len());
        dirty.mark_all_dirty();
        self.dirty = dirty;
        self.block_dirty.mark_all_dirty(self.blocks.len());

        Ok(())
    }
}

/// 数值族归属（类型兼容矩阵判定用）。
fn is_numeric_family(t: &pks_common::entity::FieldType) -> bool {
    matches!(
        t,
        pks_common::entity::FieldType::I64
            | pks_common::entity::FieldType::F64
            | pks_common::entity::FieldType::Decimal { .. }
    )
}

/// 字符族。
fn is_string_family(t: &pks_common::entity::FieldType) -> bool {
    matches!(t, pks_common::entity::FieldType::String)
}

impl PaxTable {
    /// plan60 G-02 storage 钩子（plan61 §六.2 接线，2026-10-08）：
    /// `ALTER COLUMN TYPE` 物理重编码——该列在**所有块 + 写缓冲区**逐值
    /// cast 到新 FieldType，再更新 schema 类型槽。
    ///
    /// 兼容矩阵（fail-closed）：
    /// - 同型重述：no-op（engine 层已短路，此处防御性再判）；
    /// - 数值族内 widening（I64→F64/Decimal）或 F64↔Decimal 互转：放行；
    /// - 数值族内 narrowing（F64→I64）与跨族（数值↔字符串）：**要求**
    ///   `using_cast`（PG USING 子句授权）——值级 cast 可能截断/改语义，
    ///   显式授权才执行；
    /// - 其余（bool/时间族等）：诚实拒绝（防静默错值）。
    ///
    /// 逐值路径：CompactValue → json → 按新类型归一（数值互转 as_i64/as_f64；
    /// 串→数值 parse 失败 = ValidationError 整体拒绝，无半程态）→ 新
    /// ColumnBlock push/finalize（复用既有归一化管线，零手写位操作）。
    /// deleted 位图/keys 不动（行身份不变）；全块标脏（checkpoint 整体覆盖，
    /// 崩溃重放不会把旧类型装进新 schema——drop_column 同款纪律）。
    pub fn alter_column_type(
        &mut self,
        column: &str,
        new_type: &pks_common::entity::FieldType,
        using_cast: bool,
    ) -> PksResult<()> {
        let idx = self
            .field_names
            .iter()
            .position(|n| n == column)
            .ok_or_else(|| PksError::FieldNotFound(column.to_string()))?;
        let old_type = self.field_types[idx].clone();
        if old_type == *new_type {
            return Ok(()); // 同型重述 no-op（engine 层短路的防御性兜底）
        }

        // 兼容矩阵（宽化放行 / 收窄跨族需 USING / 未覆盖族拒绝）
        let numeric_pair = is_numeric_family(&old_type) && is_numeric_family(new_type);
        let widening = numeric_pair
            && matches!(old_type, pks_common::entity::FieldType::I64)
            && !matches!(new_type, pks_common::entity::FieldType::I64);
        if !numeric_pair {
            let cross = (is_numeric_family(&old_type) && is_string_family(new_type))
                || (is_string_family(&old_type) && is_numeric_family(new_type));
            if !(cross && using_cast) {
                return Err(PksError::ValidationError(format!(
                    "ALTER COLUMN {column} TYPE {new_type:?}: cast from {old_type:?} is \
                     not in the supported matrix (numeric-family widening is automatic; \
                     narrowing or cross-family requires USING; other families rejected)"
                )));
            }
        } else if !widening && !using_cast {
            // 数值族内收窄（F64→I64 等）：需 USING 授权
            return Err(PksError::ValidationError(format!(
                "ALTER COLUMN {column} TYPE {new_type:?}: narrowing from {old_type:?} \
                 requires an explicit USING clause (value truncation risk)"
            )));
        }

        // evicted 块防御（与 drop_column 同款）：Warm/冷层副本仍是旧类型，
        // 回提会错型——诚实拒绝而非假装成功。
        if self.blocks.iter().any(|b| b.evicted) {
            return Err(PksError::NotImplemented(format!(
                "ALTER COLUMN TYPE on '{}' is not supported while blocks are evicted to \
                 the tiered store",
                self.table_name
            )));
        }

        // 值级 cast 单元（json 中转；失败 = 整体 ValidationError，零半程态）
        let cast_one =
            |v: &pks_common::value::CompactValue| -> PksResult<pks_common::value::CompactValue> {
            use pks_common::value::CompactValue;
            if matches!(v, CompactValue::Null) {
                return Ok(CompactValue::Null);
            }
            let j = v.to_json_value();
            let cast = match new_type {
                    pks_common::entity::FieldType::I64 => {
                        let i = j
                            .as_i64()
                            .or_else(|| j.as_f64().map(|f| f as i64))
                            .or_else(|| j.as_str().and_then(|s| s.parse::<i64>().ok()))
                            .ok_or_else(|| {
                                PksError::ValidationError(format!(
                                    "ALTER COLUMN TYPE: value {j} cannot be cast to I64"
                                ))
                            })?;
                        serde_json::json!(i)
                    }
                    pks_common::entity::FieldType::F64 => {
                        let f = j
                            .as_f64()
                            .or_else(|| j.as_str().and_then(|s| s.parse::<f64>().ok()))
                            .ok_or_else(|| {
                                PksError::ValidationError(format!(
                                    "ALTER COLUMN TYPE: value {j} cannot be cast to F64"
                                ))
                            })?;
                        serde_json::json!(f)
                    }
                    pks_common::entity::FieldType::String => serde_json::json!(j.to_string()),
                    pks_common::entity::FieldType::Decimal { scale, .. } => {
                        let d = j
                            .as_f64()
                            .or_else(|| j.as_str().and_then(|s| s.parse::<f64>().ok()))
                            .ok_or_else(|| {
                                PksError::ValidationError(format!(
                                    "ALTER COLUMN TYPE: value {j} cannot be cast to Decimal"
                                ))
                            })?;
                        serde_json::json!(format!("{:.*}", *scale as usize, d))
                    }
                    _ => {
                        return Err(PksError::NotImplemented(format!(
                            "ALTER COLUMN TYPE to {new_type:?} not covered by the cast matrix"
                        )))
                    }
                };
                Ok(CompactValue::from_json_value(cast))
            };

        // 1. 块级重编码（🔴 schema 驱动重建，勿用 ColumnBlock::push 直推）：
        //    `TypedColumn::from_values` 的 `detect_target_type` 会把
        //    `ColumnValue::Str("42")` 这类**可 parse 数字串** sniff 成 I64 槽
        //    （conversion.rs Str 臂）——String 列改类型后值会静默变数值型。
        //    既有 build 路径（build_block_generic/ColKind::from_field_type）
        //    才是 schema 权威定型。故每块整体重建：收集该块全部行的
        //    CompactValue（逐列原值 + 目标列 cast 值）→ build_block_generic。
        let new_field_types: Vec<pks_common::entity::FieldType> = {
            let mut ts = self.field_types.clone();
            ts[idx] = new_type.clone();
            ts
        };
        for block in self.blocks.iter_mut() {
            if idx >= block.columns.len() {
                continue; // 旧短块无此列（add 前旋转）：本就没有值，跳过
            }
            // 故障注入（failpoints feature，G-02 崩溃安全验证）：块重编码中途
            // 失败 → 整体拒绝（零半程态——原表未触，内存块随函数 Err 丢弃）。
            // 语义与 pax_flush_write/pax_block_write 对称，命名
            // pax_alter_type_reencode。
            #[cfg(feature = "failpoints")]
            fail::fail_point!("pax_alter_type_reencode", |_| {
                Err(PksError::Io(std::io::Error::new(
                    std::io::ErrorKind::Other,
                    "injected pax_alter_type_reencode failure",
                )))
            });
            // 行值矩阵（n 行 × 全列）：非目标列取旧值，目标列 cast
            let n = block.row_count;
            let mut rows: Vec<Vec<pks_common::value::CompactValue>> = Vec::with_capacity(n);
            let mut ok = true;
            for off in 0..n {
                let mut row_vals: Vec<pks_common::value::CompactValue> =
                    Vec::with_capacity(block.columns.len());
                for (c, col) in block.columns.iter().enumerate() {
                    let old_v = super::super::pax_blocks::column_get_compact(col, off);
                    row_vals.push(if c == idx {
                        match cast_one(&old_v) {
                            Ok(v) => v,
                            Err(_) if block.deleted.get(off).copied().unwrap_or(false) => {
                                pks_common::value::CompactValue::Null // 已删行不强转
                            }
                            Err(_) => {
                                ok = false;
                                pks_common::value::CompactValue::Null
                            }
                        }
                    } else {
                        old_v
                    });
                }
                if !ok {
                    break;
                }
                rows.push(row_vals);
            }
            if !ok {
                // 有活行 cast 失败：整体拒绝（新块丢弃，原表未被修改）
                return Err(PksError::ValidationError(format!(
                    "ALTER COLUMN TYPE: existing value in column '{column}' cannot be cast \
                     to {new_type:?} (add USING with an explicit expression or clean the \
                     data first)"
                )));
            }
            let keyed: Vec<(i64, Vec<pks_common::value::CompactValue>)> = block
                .keys
                .iter()
                .copied()
                .zip(rows.into_iter())
                .collect();
            let deleted = std::mem::take(&mut block.deleted);
            let mut nb = Self::build_block_generic(
                &keyed,
                &self.field_names,
                &new_field_types,
            );
            nb.deleted = deleted;
            // bloom/zone_map 随重建刷新（ColKind 定型）；bloom 只服务字符串
            // 剪枝，重建所产即当前列集合的权威快照。
            *block = nb;
        }

        // 2. 写缓冲区：buffer（Value）/buffer_compact（CompactValue）逐行该槽 cast
        for (_, vals) in &mut self.buffer {
            if idx < vals.len() {
                let old = vals[idx].clone();
                let cv = pks_common::value::CompactValue::from_json_value(old);
                vals[idx] = cast_one(&cv)?.to_json_value();
            }
        }
        for (_, cvs) in &mut self.buffer_compact {
            if idx < cvs.len() {
                let old = cvs[idx].clone();
                cvs[idx] = cast_one(&old)?;
            }
        }

        // 3. schema 收口：类型槽更新（列名/位置/索引不变）
        self.field_types[idx] = new_type.clone();

        // 4. 全脏纪律（drop_column 同款）：已 checkpoint 的旧块仍是旧类型，
        //    下次 checkpoint 必须被新类型版本整体覆盖。
        self.dirty.mark_all_dirty();
        self.block_dirty.mark_all_dirty(self.blocks.len());

        Ok(())
    }
}
