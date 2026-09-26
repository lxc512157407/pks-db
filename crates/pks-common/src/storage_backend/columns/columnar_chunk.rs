use super::*;
/// 列式扫描结果块 — 存储层到 SQL 执行层的列直出载体（P0 改造）。
///
/// 设计目标：消除「列存 → Vec<Row> 行物化 → 再转列」的双重旋转税。
/// PAX 后端直接把列块按投影字段输出（零行组装）；行存后端（bitcask 等）
/// 走 trait 默认实现（行扫描后按列重排，行数少，代价可忽略）。
///
/// 列值用 `ChunkColumn` typed 载体（见其文档）；Arrow 转换只发生在
/// datafusion 适配层（`arrow_conv`），存储层不依赖 Arrow。
pub struct ColumnarChunk {
    /// 主键列（与各行一一对应，升序由实现保证；SQL 语义无序但保序可稳定 LIMIT）
    pub keys: Vec<i64>,
    /// 每列一个 typed 列载体，与 `field_names` 一一对应
    pub columns: Vec<ChunkColumn>,
    /// 本块的列名（投影子集，顺序即输出列顺序）
    pub field_names: Vec<String>,
}

impl ColumnarChunk {
    /// 行数（以 keys 为准；columns 应与 keys 等长，由构造方保证）
    pub fn num_rows(&self) -> usize {
        self.keys.len()
    }

    /// 从行列表按投影字段重排成列块（trait 默认实现使用；行存后端小数据量路径）
    pub fn from_rows(rows: Vec<Row>, fields: &[String]) -> Self {
        let n = rows.len();
        let mut keys = Vec::with_capacity(n);
        let mut columns: Vec<ChunkColumn> = fields
            .iter()
            .map(|_| ChunkColumn::Compact(Vec::with_capacity(n)))
            .collect();
        for row in rows {
            // 与 Row.field_names 对齐（同表共享 Arc，首行建映射即可；此处逐行 map 开销可接受，
            // 因为默认路径仅行存小热区使用；PAX 主路径不走这里）
            for (ci, fname) in fields.iter().enumerate() {
                let v = row
                    .field_names
                    .iter()
                    .position(|n| n == fname)
                    .and_then(|i| row.values.get(i).cloned())
                    .unwrap_or(CompactValue::Null);
                // columns 与 fields 等长（同源构建），get_mut 双保险消除 panic 家族索引
                if let Some(ChunkColumn::Compact(col)) = columns.get_mut(ci) {
                    col.push(v);
                }
            }
            keys.push(row.key);
        }
        Self {
            keys,
            columns,
            field_names: fields.to_vec(),
        }
    }

    /// 校验内部一致性（columns 与 keys 等长）——测试与 debug_assert 用
    pub fn is_consistent(&self) -> bool {
        self.columns.len() == self.field_names.len()
            && self.columns.iter().all(|c| c.len() == self.keys.len())
    }
}

