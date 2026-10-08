# Bitcask KV 存储

基于日志结构合并的 Key-Value 存储引擎。

**源码**: `crates/pks-bitcask/src/bitcask`

## 核心特性

- 追加写入（append-only），写性能极高
- WAL 保证崩溃恢复
- 支持 memory 模式（纯内存）和 file 模式（持久化）
- Region 管理，自动 rollover
- 真正的 group commit（区别于 emdb 的 Group 退化为 OnEachFlush）
- Region-ready 分区架构
- ArcSwap 无锁 mmap 读取

## 架构设计

```
┌─────────────────────────────────────────────────────────────┐
│                    PksEngine (引擎入口)                      │
├─────────────┬─────────────┬─────────────┬──────────────────┤
│  Region     │   VLog      │  Namespace  │   Index          │
│  Manager    │  Manager    │  Manager    │  (Hash+Direct)   │
└──────┬──────┴──────┬──────┴──────┬──────┴──────────────────┘
       │             │             │
       ▼             ▼             ▼
┌─────────────┬─────────────┬─────────────┐
│   Journal   │   VLog      │  FieldIdx   │
│  (WAL)      │  (大值存储)  │  (二级索引)  │
└─────────────┴─────────────┴─────────────┘
```

## 模块结构

引擎模块已按功能拆分为多个子模块：

| 模块 | 职责 | 关键方法 |
|------|------|----------|
| `mod.rs` | 核心结构体和通用方法 | `read_kv_at`, `read_value_at`, `key_at_offset` |
| `namespace.rs` | 命名空间运行时状态 | `NamespaceRuntime` |
| `namespace_mgmt.rs` | 命名空间管理 | `create_namespace`, `enable_direct_index` |
| `open.rs` | 数据库打开 | `open`, `open_memory`, `open_with_policy` |
| `insert.rs` | 写入操作 | `insert`, `insert_many`, `insert_many_raw` |
| `get.rs` | 查询操作 | `get`, `get_many`, `get_unchecked` |
| `delete.rs` | 删除操作 | `delete` |
| `scan.rs` | 扫描操作 | `iter`, `iter_values`, `for_each_value`, `query_by_field` |
| `direct_scan.rs` | DirectIndex 扫描 | `scan_direct_foreach`, `for_each_value_direct` |
| `direct_scan_raw.rs` | DirectIndex 原始扫描 | `scan_raw_direct` |
| `fidx_worker.rs` | 字段索引异步工作线程 | `start_fidx_worker` |
| `error.rs` | 错误类型定义 | `EngineError`, `EngineResult` |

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

## 索引类型

### 哈希索引
- 默认启用，基于内存哈希表
- O(1) 随机读取

### DirectIndex
- 可选启用，支持按主键顺序扫描
- 通过 `enable_direct_index` 启用

### 字段索引
- 支持二级索引查询
- 通过 `query_by_field` 查询

## 性能优化

- **零拷贝读取**: 使用 mmap 实现零拷贝数据读取
- **预取优化**: 扫描时使用 CPU 预取指令提升缓存命中率
- **Group Commit**: 批量提交提升写入吞吐量
- **VLog 分离**: 大值数据写入独立的 VLog 文件