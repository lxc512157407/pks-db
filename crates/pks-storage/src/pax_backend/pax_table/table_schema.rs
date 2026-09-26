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
}
