# Bloom Filter

概率型数据结构，用于快速判断 key 是否不存在。

**源码**: `crates/pks-bitcask/src/bloom.rs`

## 特性

- 假阳性率 < 3%
- 零假阴性（不存在一定判断为不存在）
- 按表维护独立过滤器
- 支持内存使用统计
