/// 全表扫描和投影扫描实现
use pks_common::error::PksResult;
use crate::bitcask_backend::open::BitcaskBackend;
use crate::bitcask_backend::serialize::{
    deserialize_row_prepared, deserialize_row_projected_opt,
};
use pks_common::value::Row;
use std::sync::Arc;

#[allow(dead_code)]
impl BitcaskBackend {
    pub(crate) fn scan_impl(&self, table: &str) -> PksResult<Vec<Row>> {
        // 注意：drop_table 后底层 namespace 数据仍存在（由 GC 回收）。
        // 表存在性校验由 executor 层（execute_select/execute_drop_table 维护的 entity_graph）负责，
        // 此处不在 storage 层重复检查，避免与 storage 层 entity_graph 同步时序冲突引发回归。
        // 注意：此处不提前走 record_cache 短路返回。record_cache 仅由 get/insert/update 维护，
        // 对 scan 场景不完整（scan 本身不写 cache），短路会丢行。
        //
        // T4 修复：schema（字段名+field_types）在此处取一次，行循环内复用。
        // 原实现每行调 deserialize_row_with_graph → 每行 get_field_names（Arc 新建
        // + N 个 String 克隆）+ field_types 全量克隆，60 万行 = 60 万次 schema 重建。
        // plan51 §5.2：缓存版 schema 快照（一次 Arc 复用，DDL 失效）
        let snap = self.cached_schema(table);
        let shared_fn = snap.field_names.clone();
        let field_types: Vec<pks_common::entity::FieldType> = snap.field_types.as_ref().clone();
        drop(snap);
        let capacity = self.engine.count(table).unwrap_or(0) as usize;
        if capacity == 0 {
            return Ok(Vec::new());
        }
        // Bug修复：并发场景下 record_count 可能虚高（并发 insert 同 key 多线程都走 Inserted 分支），
        // 导致 with_capacity 收到超过 isize::MAX 的值而 panic（capacity overflow）。
        // 此处预分配仅为性能优化，用真实值或保守上限的较小者，避免 panic。
        let safe_capacity = capacity.min(1_048_576);
        let mut rows: Vec<Row> = Vec::with_capacity(safe_capacity);

        // 正确性优先：顺序扫描 live value 视图，避免 direct index 残留旧 offset 导致漏读。
        // deserialize_row_prepared 统一处理 V2/V3/自描述格式（与原
        // deserialize_row_with_graph 语义一致），避免 fast_scan_row 遗漏 V3
        // （schema-aware 无 tag）数据。
        let sf = &shared_fn;
        let ft = &field_types;
        self.engine
            .for_each_value(table, |value_bytes| {
                if let Ok(plain) = self.open_value_bytes(value_bytes)
                    && let Some(row) = deserialize_row_prepared(&plain, sf, ft)
                {
                    rows.push(row);
                }
            })?;
        rows.sort_unstable_by_key(|r| r.key);
        Ok(rows)
    }

    pub(crate) fn scan_projected_impl(
        &self,
        table: &str,
        fields: &[String],
    ) -> PksResult<Vec<Row>> {
        if fields.is_empty() {
            return self.scan_impl(table);
        }
        let shared_fn = self.cached_field_names(table);
        let field_indices: Vec<usize> = fields
            .iter()
            .filter_map(|f| shared_fn.iter().position(|s| s == f))
            .collect();
        if field_indices.is_empty() {
            return Ok(Vec::new());
        }
        // 🔴 列值互换修复（select1.test:4593 实锤，2026-10-11）：V2/V3/BINCODE
        // 三个投影解码分支的 values 都按 schema 位序（bitmap/流序 i 升）产出，
        // projected_fn 此前按 field_indices（请求序）构建——投影序 ≠ schema 序
        // 时名值错配（SELECT d,c → {d:102,c:101}，c/d 值互换）。投影序=字母序
        // 时两者恰好重合，故长期潜伏。修复：名表与值序同源，按 shared_fn（schema）
        // 序过滤构建。上游 translate_select 已拒重复投影列，按集合过滤安全。
        let requested: std::collections::HashSet<&str> =
            fields.iter().map(|s| s.as_str()).collect();
        let projected_fn: Arc<Vec<String>> = Arc::new(
            shared_fn
                .iter()
                .filter(|s| requested.contains(s.as_str()))
                .cloned()
                .collect(),
        );
        // P2: V3 格式 typeless 编码需要 field_types 才能投影解码（与
        // deserialize_row_with_graph 的 V3 路径一致）。无 schema 时传空，
        // V3 行会因 field_types 缺项按 String 解码（与全扫 V3 同样的兜底语义）。
        let graph = self.entity_graph_arc();
        let field_types: Vec<pks_common::entity::FieldType> =
            pks_common::entity::registry::get_entity(&graph, table)
                .map(|e| e.fields.iter().map(|f| f.field_type.clone()).collect())
                .unwrap_or_default();
        drop(graph);
        let capacity = self.engine.count(table).unwrap_or(0) as usize;
        if capacity == 0 {
            return Ok(Vec::new());
        }
        // Bug修复：同 scan_impl，并发下 record_count 虚高可能触发 capacity overflow。
        let safe_capacity = capacity.min(1_048_576);
        let mut rows: Vec<Row> = Vec::with_capacity(safe_capacity);
        let pf = &projected_fn;
        let fi = &field_indices;
        let sf = &shared_fn;
        let ft = &field_types;

        // 与 scan_impl 保持一致，基于 live value 视图投影，避免 direct index 旧 offset 漏读。
        self.engine
            .for_each_value(table, |value_bytes| {
                if let Ok(plain) = self.open_value_bytes(value_bytes)
                    && let Some(row) = deserialize_row_projected_opt(&plain, sf, ft, fi, pf)
                {
                    rows.push(row);
                }
            })?;
        rows.sort_unstable_by_key(|r| r.key);
        Ok(rows)
    }

    pub(crate) fn scan_raw_impl(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        if self.secure_provider.read().is_none()
            && let Ok(result) = self.engine.scan_raw_direct(table)
        {
            return Ok(result);
        }
        let mut result: Vec<(i64, Vec<u8>)> = Vec::new();
        self.engine
            .for_each_value(table, |value_bytes| {
                // BATCH14-🟡-3.6 排除备注：第 102-103 行 `opened.as_deref().unwrap_or(value_bytes)` 在
                // 解密失败时回退到密文原文。后续格式检查（第 110-113 行）对密文首字节
                // 不匹配 FORMAT_BINCODE/FORMAT_V2/FORMAT_V3，落入 JSON fallback（第 122 行），
                // serde_json 解析密文必失败 → 行被静默丢弃。
                // 这是正确行为：解密失败的行不应返回给调用方（数据损坏证据），
                // 但缺少日志记录。应在生产路径加 `tracing::warn!` 记录解密失败行数。
                let opened = self.open_value_bytes(value_bytes);
                let value_bytes = opened.as_deref().unwrap_or(value_bytes);
                // 铁律 9 修复：必须同时识别 FORMAT_BINCODE 与 FORMAT_V2。
                // 两种格式的物理布局一致：[format 1B][key 8B][payload]，因此 key/raw
                // 提取逻辑相同。此前仅检查 FORMAT_BINCODE，导致所有 schema-aware 写入
                // （serialize_row_safe 在 schema 已注册时产出 FORMAT_V2）被静默丢弃，
                // scan_raw 对含数据表恒返回空。与 scan_direct_foreach 的快路径
                // （process_inline_insert/process_vlog_insert）保持格式覆盖一致。
                if !value_bytes.is_empty()
                    && (value_bytes[0] == crate::bitcask::format::FORMAT_BINCODE
                        || value_bytes[0] == crate::bitcask::format::FORMAT_V2
                        || value_bytes[0] == pks_common::binary_codec::FORMAT_V3)
                    && value_bytes.len() > 9
                {
                    if let Ok(key_bytes) = value_bytes[1..9].try_into() {
                        let key = i64::from_le_bytes(key_bytes);
                        let raw = value_bytes[9..].to_vec();
                        result.push((key, raw));
                    }
                } else if !value_bytes.is_empty()
                    && let Ok(val) = serde_json::from_slice::<serde_json::Value>(value_bytes)
                    && let Some(key) = val.get("key").and_then(|k| k.as_i64())
                {
                    result.push((key, value_bytes.to_vec()));
                }
            })?;
        result.sort_unstable_by_key(|(k, _)| *k);
        Ok(result)
    }

    /// ptr 感知变体（P1-S1，codeview 2026-09-27）：返回 (key, fmt, payload, record_ptr)。
    /// record_ptr 为扫描时刻版本号，rotate 清理凭它做 offset re-check——
    /// 版本已变的 key 不删（并发新写原样保留，下轮 rotate 再处理）。
    pub fn scan_raw_fmt_with_ptr_impl(&self, table: &str) -> PksResult<Vec<(i64, u8, Vec<u8>, u64)>> {
        if self.secure_provider.read().is_none()
            && let Ok(result) = self.engine.scan_raw_fmt_direct_with_ptr(table)
        {
            return Ok(result);
        }
        let mut result: Vec<(i64, u8, Vec<u8>, u64)> = Vec::new();
        self.engine
            .for_each_value_with_ptr(table, |_key_bytes, value_bytes, ptr| {
                let opened = self.open_value_bytes(value_bytes);
                let value_bytes = opened.as_deref().unwrap_or(value_bytes);
                // 格式覆盖与 scan_raw_fmt_impl 一致（BINCODE/V2/V3 同布局：
                // [format 1B][key 8B][payload]；key 以解密后内容为准）。
                if !value_bytes.is_empty()
                    && (value_bytes[0] == crate::bitcask::format::FORMAT_BINCODE
                        || value_bytes[0] == crate::bitcask::format::FORMAT_V2
                        || value_bytes[0] == pks_common::binary_codec::FORMAT_V3)
                    && value_bytes.len() > 9
                    && let Ok(key_bytes) = value_bytes[1..9].try_into()
                {
                    let key = i64::from_le_bytes(key_bytes);
                    let fmt = value_bytes[0];
                    let raw = value_bytes[9..].to_vec();
                    result.push((key, fmt, raw, ptr));
                }
            })?;
        Ok(result)
    }

    /// 带格式字节的原始扫描：返回 (key, fmt, payload)
    ///
    /// 用于 rotate_hot_to_cold 直解路径，需要 fmt 区分 V2 / 自描述格式。
    pub fn scan_raw_fmt_impl(&self, table: &str) -> PksResult<Vec<(i64, u8, Vec<u8>)>> {
        // rotate 专用路径：key_index 是 HashMap，block 内 key 不需要排序。
        // 去掉 sort 省 O(N log N)，10 万行约省 15-30ms。
        if self.secure_provider.read().is_none()
            && let Ok(result) = self.engine.scan_raw_fmt_direct(table)
        {
            return Ok(result);
        }
        let mut result: Vec<(i64, u8, Vec<u8>)> = Vec::new();
        self.engine
            .for_each_value(table, |value_bytes| {
                let opened = self.open_value_bytes(value_bytes);
                let value_bytes = opened.as_deref().unwrap_or(value_bytes);
                // 铁律 9 修复：必须同时识别 FORMAT_BINCODE / FORMAT_V2 / FORMAT_V3。
                // 三种格式的物理布局一致：[format 1B][key 8B][payload]，因此 key/raw
                // 提取逻辑相同。此前仅检查 BINCODE/V2，导致 serialize_row_safe 在 schema
                // 已注册时产出的 FORMAT_V3 行被静默跳过——rotate_hot_to_cold 扫不到数据，
                // save 后重启 count/zone_map 等列存只读路径读不到 insert_binary 写入的行。
                // 与 scan_raw_impl 的 fallback 保持格式覆盖一致。
                if !value_bytes.is_empty()
                    && (value_bytes[0] == crate::bitcask::format::FORMAT_BINCODE
                        || value_bytes[0] == crate::bitcask::format::FORMAT_V2
                        || value_bytes[0] == pks_common::binary_codec::FORMAT_V3)
                    && value_bytes.len() > 9
                    && let Ok(key_bytes) = value_bytes[1..9].try_into()
                {
                    let key = i64::from_le_bytes(key_bytes);
                    let fmt = value_bytes[0];
                    let raw = value_bytes[9..].to_vec();
                    result.push((key, fmt, raw));
                }
            })?;
        Ok(result)
    }
}
