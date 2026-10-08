# 二级索引

字段级 B-Tree 索引，加速精确匹配和范围查询。

**源码**: `crates/pks-executor/src/secondary_index/`

## 特性

- 全局索引管理器
- 字段值 → 行 ID 映射
- 支持内存使用统计
- 自动索引维护
