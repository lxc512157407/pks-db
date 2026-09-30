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
