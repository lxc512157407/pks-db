# Zone Map 统计索引

列级 min/max 统计索引，用于快速跳过不相关数据块。

**源码**: `crates/pks-storage/src/zone_map.rs`

## 工作原理

对每列维护 min/max 统计信息。查询时如果过滤条件的值不在 [min, max] 范围内，直接跳过该数据块。

## 适用场景

- 范围查询（`$gt`, `$lt`）
- 大数据集的全表扫描加速
- AI Agent 统计分析
