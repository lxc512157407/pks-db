# Bitcask KV 存储

基于日志结构合并的 Key-Value 存储引擎。

**源码**: `src/storage/bitcask/`

## 核心特性

- 追加写入（append-only），写性能极高
- WAL 保证崩溃恢复
- 支持 memory 模式（纯内存）和 file 模式（持久化）
- Region 管理，自动 rollover

## 使用方式

```rust
// 内存模式
let db = PksDb::open_memory()?;

// 文件模式
let db = PksDb::open_path("./data")?;
```

## Bitcask 记录格式

```
┌──────────┬────────┬──────────┬─────────┬────────┐
│ checksum │ key_len│ value_len│  key    │ value  │
│  4 bytes │ 4 bytes│  4 bytes │ N bytes │ N bytes│
└──────────┴────────┴──────────┴─────────┴────────┘
```
