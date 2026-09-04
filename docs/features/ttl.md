# TTL 自动过期

数据自动过期清理机制。

**源码**: `crates/pks-storage/src/ttl.rs` + `crates/pks-datafusion/src/cache.rs`

## 使用方式

任何写入操作都可带 `ttl` 参数：

```json
{"operation": "insert", "table": "sessions", "data": {"user": "agent-1"}, "ttl": 1800}
```

## 实现原理

基于 moka 缓存的 TTL 机制，查询时自动检查过期状态并跳过。
