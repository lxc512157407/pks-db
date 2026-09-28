use super::*;

/// 将全列行投影为只含投影列的新行（用于缓冲区扫描后的裁列）
pub(crate) fn project_row(row: &Row, spec: &ProjectionSpec) -> Row {
    let mut values = SmallVec::with_capacity(spec.col_indices.len());
    // 构建 field_name → index 映射（row.field_names 与 spec.col_indices 索引空间不同）
    let name_to_val_idx: HashMap<&str, usize> = row
        .field_names
        .iter()
        .enumerate()
        .map(|(i, n)| (n.as_str(), i))
        .collect();
    for field in spec.field_names_arc.iter() {
        let cv = name_to_val_idx
            .get(field.as_str())
            .and_then(|&idx| row.values.get(idx).cloned())
            .unwrap_or(CompactValue::Null);
        values.push(cv);
    }
    Row {
        key: row.key,
        field_names: Arc::clone(&spec.field_names_arc),
        values,

     system_values: std::collections::HashMap::new(),

     }
}

/// 检测 filters 中是否包含逻辑算子键（$or/$and/$nor/$not）
///
/// 含逻辑算子时，块级 zone_map 裁剪无法正确处理（AND 语义不适用），
/// 需切换到逐行全表达式求值路径。
pub(crate) fn has_logical_ops(filters: &HashMap<String, Value>) -> bool {
    filters
        .keys()
        .any(|k| matches!(k.as_str(), "$or" | "$and" | "$nor" | "$not"))
}
