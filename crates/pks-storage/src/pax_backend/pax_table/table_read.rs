use super::*;
impl PaxTable {
    /// 把 per-key 系统列 sidecar（`$vector*`）挂到读出的行上。
    ///
    /// 与 bitcask 行值 envelope 的 system section 解码（`row_codec::parse_system_section`）
    /// 语义对称，是 PAX 侧的读路径还原点（docs/design/vector-durability.md §6.3 #7）。
    /// 空表 / 非向量行为零开销（查不到 sidecar 即原样返回）。
    pub(crate) fn attach_system_values(&self, mut row: Row) -> Row {
        if let Some(sys) = self.system_values.get(&row.key)
            && !sys.is_empty()
        {
            row.system_values = sys.clone();
        }
        row
    }

    /// 批量为扫描结果挂载 per-key 系统列（scan 路径收口；空表零开销）。
    ///
    /// 扫描行由 `PaxBlock::scan_rows*` / 缓冲区装配而成，这些装配点无表级
    /// sidecar 访问权，故在 backend 扫描收口处统一挂载（与点查 `get` 的
    /// `attach_system_values` 互补，共同覆盖读路径 #7）。
    pub(crate) fn attach_system_values_batch(&self, rows: &mut [Row]) {
        if self.system_values.is_empty() {
            return;
        }
        for row in rows.iter_mut() {
            if let Some(sys) = self.system_values.get(&row.key)
                && !sys.is_empty()
            {
                row.system_values = sys.clone();
            }
        }
    }

    /// 点查
    /// 审计 AUDIT-2026-08-10-BATCH5-2.1：buffer_compact/buffer 查询顺序
    /// 状态：❌ 审计误报
    /// 原因：方法注释（121-123 行）已明确 buffer_compact > buffer > blocks 顺序。
    ///       DSQP 二进制路径是主路径，写入晚于 JSON 路径，先查 buffer_compact 保证返回最新值。
    ///       若 JSON 路径后写，update_row 会先 flush_buffer_compact 再 flush_buffer，
    ///       保证 key_index 指向最新块。
    /// 修复方向：无需修复。
    pub fn get(&self, key: i64) -> Option<Row> {
        // 查询顺序反映数据新鲜度：buffer_compact（二进制路径）> buffer（JSON 路径）> blocks（已旋转列存）。
        // 二进制路径是 DSQP 协议主路径，写入晚于 JSON 路径，必须先查以保证返回最新值。
        // 逆序遍历（.rev()）取同 key 的最新写入，符合"后写覆盖先写"语义。
        for (k, cvs) in self.buffer_compact.iter().rev() {
            if *k == key {
                return Some(self.attach_system_values(super::utils::compact_slice_to_row(
                    key,
                    cvs,
                    &self.field_names_arc,
                )));
            }
        }

        // JSON 缓冲区：Vec<Value> 按 schema 字段顺序，零 hash 直接 index。
        for (k, values) in self.buffer.iter().rev() {
            if *k == key {
                let mut row_values: smallvec::SmallVec<[_; 8]> = values
                    .iter()
                    .map(|v| CompactValue::from_json_value(v.clone()))
                    .collect();
                // F64 列字符串归一（含 ±inf，2026-09-13；与 scan_all 同规则）：
                // 'INF' 字符串在 JSON buffer 无法数值化（serde_json 限制），
                // 读回时按列类型直转 F64。
                let f64_cols = self.f64_col_indexes();
                let mut row = Row {
                    key: *k,
                    field_names: Arc::clone(&self.field_names_arc),
                    values: row_values,
                 system_values: std::collections::HashMap::new()};
                Self::normalize_f64_string_row(&f64_cols, &mut row);
                row_values = row.values;
                return Some(self.attach_system_values(Row {
                    key: *k,
                    field_names: Arc::clone(&self.field_names_arc),
                    values: row_values,
                 system_values: std::collections::HashMap::new()}));
            }
        }

        // 已旋转的列式块：key_index 定位 (block_idx, offset)，O(1) 索引 + 单行旋转。
        // evicted 空壳块防御：块被降级 Warm 后数据已 take，get_row 读空数据。
        // 点查路径的回提由调用方（backend get）负责——本方法 &self 无力回天，
        // 此处至少返回 None 并响亮暴露（跳过=该行"不存在"，比 panic 好定位）。
        if let Some((block_idx, offset)) = self.key_index.get(key)
            && let Some(block) = self.blocks.get(block_idx)
        {
            if block.evicted {
                tracing::error!(
                    table = %self.table_name, key, block_idx,
                    "get hit an evicted shell block (point-lookup path lacks forced re-fetch) — the row is temporarily invisible, data incomplete!"
                );
                return None;
            }
            return block
                .get_row(offset, &self.field_names_arc)
                .map(|r| self.attach_system_values(r));
        }

        None
    }

    /// 点查（含单块 force 回提）：key 所在块若被降级 Warm，先回提再读。
    ///
    /// 与 `get` 的分工：`get` 是 &self（扫描内层/只读遍历用）；
    /// 本方法供 backend 点查入口用（拿 &mut 先回提，读路径正确性优先）。
    pub fn get_with_promote(&mut self, key: i64) -> Option<Row> {
        if let Some((block_idx, _)) = self.key_index.get(key)
            && self.blocks.get(block_idx).is_some_and(|b| b.evicted)
        {
            self.ensure_block_hot_force(block_idx);
        }
        self.get(key)
    }
}
