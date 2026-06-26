# emdb 嵌入式 KV 存储引擎技术文档

## 1. 概述

emdb 是一个高性能、嵌入式的键值存储库，用 Rust 编写。它遵循 **Bitcask** 模型：一个追加写的日志文件加上一个内存中的哈希索引。emdb 构建在 `fsys` 文件系统抽象层之上，利用内存映射（mmap）实现零拷贝读取，通过 fsys 的 lock-free LSN 预留实现无锁并发写入，并通过组提交实现高效耐久性。

**主要特性：**
- **Append-only 日志 + 内存哈希索引**：写入追加到日志，索引指向文件偏移。
- **零拷贝读取**：未加密时直接读取 mmap 区域，无分配无复制。
- **Lock-free 写入**：fsys journal 的 LSN 预留机制使热追加路径无需 mutex。
- **可选排序扫描**：通过 `crossbeam_skiplist::SkipMap` 提供无锁并发有序范围查询。
- **可配置耐久性**：`OnEachFlush` / `Group` / `WriteThrough` 三种刷新策略。
- **硬件感知持久化**：fsys `Method::Auto` 在 Linux 上使用 io_uring / NVMe passthrough flush，Windows 上使用 `WRITE_THROUGH`。
- **可选 io_uring SQPOLL**：Linux 上可启用内核侧提交轮询，消除每提交的 `io_uring_enter` 系统调用。
- **命名空间**：支持逻辑隔离的多组键值对，默认命名空间 id=0。
- **TTL**：可选记录级过期时间（`ttl` feature），支持 `insert_with_ttl` 和 `ttl()` 查询。
- **嵌套键**：可选点分隔前缀分组操作，提供 `Focus` 作用域句柄（`nested` feature）。
- **透明 AES-256-GCM / ChaCha20-Poly1305 加密**：支持 raw key 和 Argon2id passphrase 派生（`encrypt` feature）。
- **异步包装**：基于 `tokio::task::spawn_blocking` 的异步接口，含流式迭代器变体（`async` feature）。
- **在线压缩**：`compact()` 重写仅存活记录并原子交换文件。
- **原子备份**：`backup_to()` 生成自包含的可打开数据库文件。
- **快速重开**：`checkpoint()` 持久化 `tail_hint` 避免下次启动时全量扫描。
- **跨线程安全**：`Emdb` 基于 `Arc<Inner>`，clone 极廉价，可直接跨线程传递。
- **严格编译 profile**：`#![deny(warnings, missing_docs, unsafe_op_in_unsafe_fn, clippy::unwrap_used, ...)]`，生产级质量保证。

## 2. 架构概览

```
┌─────────────┐      ┌─────────────┐      ┌─────────────────┐
│   Emdb      │─────▶│   Engine    │─────▶│     Store       │
│ Arc<Inner>  │      │ (存储引擎)   │      │ (fsys 封装)     │
└─────────────┘      └─────────────┘      └─────────────────┘
       │                    │                       │
       │                    │                       ├─ JournalHandle (lock-free LSN 预留)
       │                    │                       ├─ Arc<Mmap> (零拷贝读，原子交换)
       │                    │                       ├─ .meta 侧写 (112 bytes)
       │                    │                       └─ .lock / .lock-meta
       │                    │
       │                    ├─ NamespaceRuntime (per namespace)
       │                    │   ├─ Index (64-shard seqlock 哈希)
       │                    │   ├─ CachePadded<AtomicU64> (record_count)
       │                    │   └─ Option<Arc<SkipMap>> (可选排序索引)
       │                    │
       │                    ├─ namespaces: RwLock<HashMap<u32, Arc<NamespaceRuntime>>>
       │                    ├─ namespace_names: RwLock<HashMap<String, u32>>
       │                    └─ next_namespace_id: AtomicU64 (从 1 起始)
       │
       ├─ Namespace (作用域句柄)
       ├─ Transaction (BTreeMap overlay + insert_many commit)
       ├─ Focus (点前缀作用域, nested feature)
       └─ AsyncEmdb / AsyncNamespace (spawn_blocking 封装)
```

### 2.1 核心组件

| 模块 | 文件 | 职责 |
|------|------|------|
| `Emdb` | `db.rs` | 公开数据库句柄（`Arc<Inner>`），提供 insert/get/remove/iter/range/namespace/transaction/compact/backup/checkpoint 等 API。clone 廉价，可跨线程传递。 |
| `Inner` | `db.rs` | 共享状态：`Engine` + `path` + `default_ttl`（ttl feature）+ `LockFile` + `ephemeral` 标志。`Drop` 时清理临时文件。 |
| `Engine` | `storage/engine.rs` | 存储引擎核心（~1628 行），管理命名空间运行时、索引、记录编码/解码、恢复扫描、压缩、备份。 |
| `Store` | `storage/store.rs` | fsys journal 写 + mmap 读封装（~563 行）。追加写入、lazy mmap 刷新、原子交换（压缩时）。 |
| `Index` | `storage/index.rs` | 64 分片 seqlock 开放寻址哈希索引（~1000 行），8-12ns/get。支持溢出 map 处理真实 64-bit 碰撞。 |
| `NamespaceRuntime` | `storage/engine.rs` | 每命名空间运行时：`Index` + `CachePadded<AtomicU64>` record_count + 可选 `SkipMap` 范围索引。 |
| `Namespace` | `namespace.rs` | 命名空间作用域句柄，镜像 Emdb 的 insert/get/remove/iter/range API。 |
| `Transaction` | `transaction.rs` | `BTreeMap<Vec<u8>, Staged>` overlay，read-your-writes 语义。commit 时 insert 走 `insert_many`，remove 走单个 remove。**非全有或全无原子**。 |
| `EmdbBuilder` | `builder.rs` | 构建器：path/ttl/range_scans/flush_policy/encryption/io_uring 配置。支持 OS 感知路径解析。 |
| `LockFile` | `lockfile.rs` | 跨进程文件锁（`fs4`），`.lock` + `.lock-meta` 侧写（PID/时间/版本）。支持 `lock_holder` 诊断和 `break_lock` 强制释放。 |
| `Format` | `storage/format.rs` | 记录体编码/解码：`RecordView`（借用）/ `OwnedRecord`（加密路径）。小端字节序。 |
| `Meta` | `storage/meta.rs` | `.meta` 侧写文件（固定 112 bytes）：魔数、版本、标志、加密盐/验证块、CRC32。 |
| `ValueRef` | `value_ref.rs` | 零拷贝值引用：mmap-backed 切片（未加密）或 owned `Vec<u8>`（加密路径）。 |
| `EmdbStats` | `stats.rs` | `#[non_exhaustive]` 统计快照：live_records / namespace_count / logical_size_bytes / file_size_bytes / preallocated_bytes / range_scans_enabled / encrypted。 |
| `Focus` | `nested.rs` | 点前缀作用域句柄（nested feature），自动为所有键添加 `prefix.` 前缀。 |

## 3. 关键设计

### 3.1 写入路径

1. 调用 `Engine::insert`。
2. 准备记录体（tag + 编码后的 key/value/expires_at）。若加密，先加密体。
3. 通过 `Store::append` 调用 `fsys::JournalHandle::append`，使用 lock-free LSN 预留获得 payload 起始偏移。**热追加路径无需 mutex**。
4. 更新 `Index`：用哈希 + key 查找旧条目并替换偏移。
   - 使用 **seqlock + 原子槽（32 bytes）** 实现无锁读取和条件写入。
   - 处理真实哈希碰撞（64-bit 冲突）→ 迁移到每个分片的 overflow map。
5. 若启用了 range_scans，同步更新 `SkipMap` 范围索引（无锁并发安全）。

**批量写入**：`insert_many` 使用 fsys 的 `append_batch`——一次 LSN 预留、一次 `pwrite`、一次堆分配，写入多个记录。比逐条 insert 快得多，尤其在需要 fsync 的 flush policy 下。

### 3.2 读取路径

- **普通读取**：`Engine::get` → 哈希查找 → 得到偏移 → 从 mmap 解码记录体 → 返回 `Vec<u8>`。
- **零拷贝读取**：`get_zerocopy` → 返回 `ValueRef`，包含 `Arc<Mmap>` + 切片范围，无需复制。加密路径退化为 owned `Vec<u8>`（需解密）。
- **mmap 刷新**：写入后 journal 可能扩展超过当前映射长度。Store 使用 `RwLock<Arc<Mmap>>` 保护映射交换；旧读者持有的旧 `Arc<Mmap>` 继续有效直到释放。

### 3.3 内存索引

- **分片数量**：64（固定，2 的幂，用位掩码选择分片）。
- **初始容量**：每分片 1024 个槽位。64 x 1024 = 64K 槽位 ≈ 2 MB 驻留内存（32-byte 槽位）。
- **负载因子**：`(occupied + tombstones) / capacity > 0.75` 时扩容翻倍。
- **每分片结构**：
  - 开地址哈希表，seqlock 保护。
  - 每个槽位（32 字节，`#[repr(C)]`）：`seq: AtomicU64`（seqlock 计数器）、`state: AtomicU8`（Empty/Occupied/Tombstone/Overflow）、`hash: AtomicU64`、`offset: AtomicU64`。
  - 两个槽位共享一个 64 字节缓存行（x86-64）。
  - 读路径：获取分片 `parking_lot::RwLock` 读锁 → 探测槽位 → seqlock 读（3 次原子 load + acquire fence）→ 得到偏移。
  - 写路径：分片读锁（扩容时写锁）→ 探测并执行 `try_claim` / `try_update`（seqlock 内）→ 更新槽。
- **探测策略**：从 `hash & mask` 线性探测。Tombstone 不终止探测（保留删除后的探测链）。replace 时记住首个 tombstone 作为复用候选。
- **哈希函数**：
  - **v0.9.0 ~ v0.9.5**：FxHash——在结构化输入（如 `"stress-key-{idx:08}"`）上产生 36% 碰撞率。
  - **v0.9.6+**：wyhash-style 双质数混合（`PRIME_1 = 0xa0761d6478bd642f`, `PRIME_2 = 0xe7037ed1a0b428db`），每 16 字节块独立混合 + rotate + 乘法 + 最终avalanche。碰撞率回归生日界限（1/2^64）。
- **哈希冲突处理**：当不同 key 产生相同 64-bit hash 时，将相关条目放入 `Mutex<HashMap<u64, Vec<(key, offset)>>>`，主槽标记为 `Overflow`。快速路径仅在 `state == Overflow` 时查询溢出表。

### 3.4 排序范围查询

- 可选构建 `crossbeam_skiplist::SkipMap<Vec<u8>, u64>` 作为二级索引。SkipMap 是**无锁并发安全**的，插入和范围迭代可同时进行，无需全局锁。
- 创建时通过 `EmdbBuilder::enable_range_scans(true)` 开启。**代价**：每次 insert 克隆一个 `Vec<u8>` key + skiplist 节点开销，大约将索引内存翻倍。
- 支持 API：`range` / `range_prefix` / `iter_from` / `iter_after`（同步）+ 对应 `_stream` 变体（异步）。
- 迭代器基于 SkipMap 的天然有序性，无需额外排序步骤。

### 3.5 耐久性

- **fsys journal**：lock-free LSN 预留 + 并发 `pwrite`。fsys 的 `Method::Auto` 选择最优平台原语：
  - Linux：io_uring（>= 5.1）/ NVMe passthrough flush
  - Windows：`WRITE_THROUGH`
  - 其他：`fdatasync`
- **组提交**：并发 `sync_through` 调用合并成一次 `fdatasync`（或 NVMe passthrough flush）。
- **WriteLifetimeHint**：Linux 上 journal 使用 `F_SET_RW_HINT = Long`，引导 SSD 将日志数据归入长寿命 NAND 块，减少 GC 写放大。
- **三种 FlushPolicy**：
  - `OnEachFlush`（默认）：insert 只到页缓存，显式 flush 才 fsync。WAL 标准模式。
  - `Group`：与 OnEachFlush 相同行为。v0.8.x 的 `max_wait/max_batch` 参数已移除（fsys coordinator 形状不同），保留仅为源码兼容。
  - `WriteThrough`：每次 insert 后自动 fsync，保证返回时已持久化。此模式下 `flush()` 近似空操作。

### 3.6 恢复扫描

- 启动时用 `fsys::JournalReader` 遍历所有日志帧。
- 对每条记录，解码 tag+body，重建内存索引。
- 遇到 CRC 错误或截断尾部停止，前面的记录有效。fsys 的 `JournalTailState` 区分干净关闭和撕裂写入。
- 扫描前调用 `reader.advise_sequential()` 提示内核顺序访问模式（最佳努力，部分平台忽略）。

### 3.7 Checkpoint（快速重开）

- `flush()` 只同步记录字节，不重写 header（避免在 Windows 上每个 fsync 都额外付出 header 写延迟）。
- `checkpoint()` 重写文件 header 的 `tail_hint` 字段并 `fdatasync`。
- 下次 `open` 时，恢复扫描从 `tail_hint` 位置开始而非文件开头，跳过大量历史日志。
- `Inner::Drop` 尝试 checkpoint 作为兜底，但 `Drop` 不能返回错误，因此依赖快速重开的调用者应显式调用 `checkpoint()`。

### 3.8 Compaction（在线压缩）

- `compact_in_place()` 流程：
  1. 快照每个命名空间的存活记录（遍历内存索引 + mmap 读取）。
  2. 写入临时文件 `<path>.compact.tmp`，只包含存活记录。
  3. `fdatasync` 临时文件。
  4. 原子交换：`Store::swap_underlying` 将临时文件 rename 为正式路径。旧 `Arc<Mmap>` 读者继续有效直到释放。
  5. 清空并重建所有命名空间的索引（recovery_scan）。
- 失败时原始文件不受影响，临时文件被清理。

### 3.9 Backup（原子备份）

- `backup_to(target)` 流程：
  1. 快照所有命名空间的存活记录。
  2. 写入 `<target>.backup.tmp`。
  3. `fdatasync`。
  4. 原子 rename 到 `target`（跨平台：同文件系统 `std::fs::rename` 是原子的）。
  5. 结果是一个自包含的可打开数据库文件（非 dump 格式）。
- 拒绝备份到自身路径（canonical path 校验 + symlink 安全检查）。

### 3.10 加密

- 支持 AES-256-GCM 或 ChaCha20-Poly1305。
- 密钥来源：raw 32-byte key（`encryption_key`）或 Argon2id passphrase 派生（`encryption_passphrase`），**互斥**。
- 每个记录独立随机 nonce（12 bytes），AEAD 加密后写入日志。
- 元数据侧写 `.meta` 存储盐（passphrase 模式）和验证块（加密的固定字符串，60 bytes = 12 nonce + 32 密文 + 16 tag）。
- 打开时验证块解密比对，错误返回 `EncryptionKeyMismatch`。
- 离线工具：`enable_encryption`、`disable_encryption`、`rotate_encryption_key`，通过流式复制重写整个文件。
- 密钥用 `zeroize::Zeroizing<[u8; 32]>` 包装，drop 时自动清零。

### 3.11 异步接口

- 所有 I/O 操作通过 `tokio::task::spawn_blocking` 提交到阻塞线程池。每次调用 clone `Arc<Emdb>` 和 key/value bytes 到闭包中。
- 提供 `AsyncEmdb` 和 `AsyncNamespace`，方法签名返回 `Future`。
- `AsyncEmdb::sync_handle()` 可获取底层同步句柄，用于延迟敏感的热路径（避免 spawn_blocking 开销）。
- 迭代器有两种变体：
  - 急切版本（`iter`、`keys`、`range` …）收集全部结果到 `Vec`。
  - 流式版本（`iter_stream`、`range_stream` …）使用 `tokio_stream::ReceiverStream` + 有界 mpsc 通道（容量 64）在阻塞任务和异步任务间传递记录，支持背压。飞行中内存受通道深度限制，不随命名空间大小增长。
- `EmdbBuilder::build_async()` 通过 `spawn_blocking` 执行文件打开和恢复扫描，避免阻塞 async 调度器。

### 3.12 跨进程锁

- 每个数据库路径有一个 `<path>.lock` 侧写文件，通过 `fs4` 获得独占锁。
- 另有一个 `<path>.lock-meta` 文件存储持有者 PID、获取时间、版本。
- 提供 `Emdb::lock_holder` 读取元数据，`Emdb::break_lock` 强制删除锁文件（需人工确认持有进程已死）。

### 3.13 事务

- `Transaction` 使用 `BTreeMap<Vec<u8>, Staged>` overlay。
- `Staged` 枚举：`Insert { value: Vec<u8>, expires_at: u64 }` / `Remove`。
- **Read-your-writes**：事务内 `get` 先查 overlay，未命中则查底层 Engine。
- **Commit**：insert 聚合为 `Vec<(key, value, expires_at)>` 走 `engine.insert_many()`，remove 走单个 `engine.remove()`。
- **非全有或全无原子**：单条记录原子（per-record CRC），但崩溃在 commit 中间会留下部分记录可见。需要真正原子性的调用者须自行安排。

### 3.14 Focus（嵌套键操作）

- `nested` feature 提供 `Focus` 作用域句柄和 `group`/`delete_group` 方法。
- `Emdb::focus("prefix")` 返回 `Focus`，自动为所有键添加 `prefix.` 前缀。
- `Emdb::group("prefix")` 返回所有 `prefix.*` 键值对。
- `Emdb::delete_group("prefix")` 删除所有 `prefix.*` 键并返回删除数量。
- 内部使用点分隔前缀 + 全命名空间扫描过滤（无独立索引）。

### 3.15 TTL

- `Ttl` 枚举：`Default`（使用 builder 的 `default_ttl`）/ `Never` / `After(Duration)`。
- `insert_with_ttl(key, value, ttl)` 显式设置过期时间。
- `ttl(key)` 查询剩余 TTL。
- 打开时执行 `sweep_expired()` 清理过期记录。
- 过期检查在读取时惰性执行（`is_expired` 检查 `expires_at`）。

## 4. 磁盘布局

### 4.1 日志文件（<path>）

采用 fsys 帧格式：
```
[magic:4][length:4][payload:length][crc:4]
```
- magic = `0x46535901`（`fsys` 魔数，大端序）。
- payload 是 emdb 记录体：`[tag:1][body:?]`。
- 记录 tag 字节：
  - bit 0..6：kind（0=Insert, 1=Remove, 2=NamespaceName）
  - bit 7：encrypted flag（`0x80`）
- 记录体（未加密）：
  - Insert: `ns_id(u32) key_len(u32) key value_len(u32) value expires_at(u64)`
  - Remove: `ns_id(u32) key_len(u32) key`
  - NamespaceName: `ns_id(u32) name_len(u32) name`
- 所有多字节字段为小端序（`to_le_bytes`）。
- 加密时 body 变为 `[nonce:12][ciphertext+tag:16]`，ciphertext 是上述 plaintext 的 AEAD 结果。
- fsys 帧开销固定 12 bytes（4 magic + 4 length + 4 CRC）。

### 4.2 元数据侧写（<path>.meta）

固定 112 字节：
| 偏移 | 字段 | 说明 |
|------|------|------|
| 0 | magic (16) | `b"EMDB-META\0\0\0\0\0\0\0"` |
| 16 | format_ver (4) | 当前为 1 |
| 20 | flags (4) | 加密标志（bit 0）、密码选择标志（ChaCha20 bit） |
| 24 | created_at_ms (8) | 创建时间（Unix 毫秒） |
| 32 | encryption_salt (16) | Argon2id 盐（非 passphrase 模式全零） |
| 48 | encryption_verify (60) | 验证块密文（12 nonce + 32 密文 + 16 tag） |
| 108 | body_crc (4) | 前 108 字节的 CRC32 |

### 4.3 锁文件及元信息

- `<path>.lock`：空文件，持有 flock/LockFileEx 锁。
- `<path>.lock-meta`：文本文件，内容：
  ```
  emdb-lock v1
  pid=<pid>
  acquired_at=<unix-ms>
  crate_version=<semver>
  ```

### 4.4 临时文件

- `<path>.compact.tmp`：compaction 过程中的临时文件，成功后 rename 为正式路径。
- `<target>.backup.tmp`：backup 过程中的临时文件，成功后 rename 为目标路径。
- `emdb-mem-{pid}-{counter}-{nanos}-{tid}.emdb`：`open_in_memory()` 生成的临时文件，最后一个 handle drop 时删除。

## 5. 重要 API 示例

### 5.1 基本使用

```rust
use emdb::Emdb;

let db = Emdb::open_in_memory();
db.insert("key", "value")?;
assert_eq!(db.get("key")?, Some(b"value".to_vec()));
```

### 5.2 范围扫描（需开启）

```rust
let db = Emdb::builder()
    .enable_range_scans(true)
    .build()?;
db.insert("user:001", "alice")?;
db.insert("user:002", "bob")?;
let users: Vec<_> = db.range("user:".."user;")?;
```

### 5.3 命名空间

```rust
let ns = db.namespace("sessions")?;
ns.insert("token123", "data")?;
assert_eq!(ns.len()?, 1);
```

### 5.4 事务（非原子批量）

```rust
db.transaction(|tx| {
    tx.insert("a", "1")?;
    tx.insert("b", "2")?;
    tx.remove("c")?;
    let val = tx.get("a")?; // read-your-writes
    assert_eq!(val, Some(b"1".to_vec()));
    Ok(())
})?;
```

### 5.5 加密（启用 `encrypt` 特征）

```rust
use emdb::{Emdb, EncryptionInput};
// Raw key 模式
let db = Emdb::builder()
    .encryption_key([0u8; 32])
    .build()?;
// Passphrase 模式（Argon2id 派生）
let db = Emdb::builder()
    .encryption_passphrase("my-secret")
    .build()?;
```

### 5.6 异步

```rust
use emdb::AsyncEmdb;
let db = AsyncEmdb::open("/path/to/db").await?;
db.insert("key", "value").await?;
let value = db.get("key").await?;
// 延迟敏感路径可使用同步句柄
let sync = db.sync_handle();
sync.insert("hot-key", "hot-value")?;
```

### 5.7 流式迭代（异步）

```rust
let mut stream = db.range_stream("a".."z").await?;
while let Some((k, v)) = stream.next().await {
    // 每条记录到达时立即处理
}
```

### 5.8 TTL

```rust
use std::time::Duration;
use emdb::Ttl;

let db = Emdb::builder()
    .default_ttl(Duration::from_secs(60))
    .build()?;
db.insert_with_ttl("session", "token", Ttl::After(Duration::from_secs(300)))?;
let remaining = db.ttl("session")?; // Option<Duration>
```

### 5.9 Checkpoint / Compact / Backup

```rust
db.flush()?;
db.checkpoint()?;                   // 持久化 tail_hint，加速下次 open
db.compact()?;                      // 重写仅存活记录，回收空间
db.backup_to(Path::new("backup.emdb"))?;
```

### 5.10 OS 感知路径解析

```rust
let db = Emdb::builder()
    .app_name("myapp")
    .database_name("sessions.emdb")
    .build()?;
// Linux:   $XDG_DATA_HOME/myapp/sessions.emdb
// macOS:   ~/Library/Application Support/myapp/sessions.emdb
// Windows: %LOCALAPPDATA%\myapp\sessions.emdb
```

### 5.11 Focus（嵌套键）

```rust
let focus = db.focus("user:123");
focus.insert("name", "Alice")?;  // 实际键 = "user:123.name"
focus.insert("age", "30")?;
```

## 6. 性能特性

- 未加密，单线程随机 get：80-200 ns。seqlock 读路径仅 3 次原子 load + acquire fence。
- 未加密，单线程随机 insert（`OnEachFlush`）：250-400 ns（一次 `pwrite` + 索引更新）。
- 加密后每个操作增加约 200-400 ns 的 AEAD 计算（AES-NI 下）。
- 组提交将多个并发 flush 合并成一个 fsync。
- `insert_many` 使用 fsys `append_batch`：一次 LSN 预留、一次 `pwrite`、一个堆分配。
- 流式范围迭代内存与通道容量（默认 64 条记录）成比例，不随数据集大小增长。
- Linux io_uring SQPOLL 模式消除每提交的 `io_uring_enter` 系统调用。
- NVMe `F_SET_RW_HINT = Long` 减少 SSD GC 写放大。
- 范围查询（SkipMap）无锁并发安全，insert + range_scan 可同时进行。

## 7. 配置与特征

| Cargo feature | 默认 | 说明 |
|---------------|------|------|
| `ttl`         | 是   | 记录级 TTL 支持。`insert_with_ttl`、`ttl()` 查询、打开时 `sweep_expired`。 |
| `nested`      | 否   | 点分隔前缀分组操作。`Focus` 句柄、`group()`、`delete_group()`。 |
| `encrypt`     | 否   | AES-256-GCM / ChaCha20-Poly1305 加密。raw key 或 Argon2id passphrase。 |
| `async`       | 否   | `AsyncEmdb` / `AsyncNamespace` + 流式迭代器（依赖 tokio rt-multi-thread + tokio-stream）。 |
| `bench-*`     | 否   | 基准测试对比（dev-only，如 bench-rocksdb, bench-redis）。 |

### 7.1 EmdbBuilder 配置项

| 方法 | 说明 |
|------|------|
| `.path(p)` | 显式路径。与 OS 解析方法互斥。 |
| `.app_name(name)` | OS 数据根下的子文件夹名。默认 `"emdb"`。 |
| `.database_name(name)` | 数据库文件名。默认 `"emdb-default.emdb"`。 |
| `.data_root(root)` | 覆盖 OS 数据根。主要用于测试/容器。 |
| `.default_ttl(duration)` | 全局默认 TTL（ttl feature）。 |
| `.enable_range_scans(bool)` | 启用 SkipMap 二级索引。 |
| `.flush_policy(policy)` | `OnEachFlush` / `Group` / `WriteThrough`。 |
| `.iouring_sqpoll(idle_ms)` | Linux io_uring SQPOLL 空闲窗口（毫秒）。 |
| `.encryption_key([u8;32])` | Raw AES-256 密钥（encrypt feature）。 |
| `.encryption_passphrase(s)` | Argon2id passphrase（encrypt feature）。 |
| `.cipher(cipher)` | 选择 AEAD 密码（encrypt feature）。 |

## 8. 错误处理

所有可能失败的操作返回 `Result<T, Error>`。`Error` 为 `#[non_exhaustive]` 枚举，包含：
- `Io` -- 底层文件系统错误。
- `Corrupted { offset, reason }` -- 日志损坏，带偏移和原因描述。
- `InvalidConfig` -- 配置错误（如未开启范围扫描却调用 range、加密密钥互斥）。
- `EncryptionKeyMismatch` -- 加密数据库密钥错误。
- `LockBusy` -- 另一个进程持有锁。
- `VersionMismatch` / `MagicMismatch` -- 文件格式不兼容。
- `InvalidPath` -- 路径为空（nested 模块）。

## 9. 限制与注意事项

- **单写入者模型**：fsys journal 的 lock-free LSN 预留允许多线程并发 append，但外部不应有多个进程同时打开同一个数据库文件（依赖锁文件阻止，崩溃残留可用 `break_lock` 处理）。
- **无原子批量**：事务只是批处理写入，崩溃可能使部分记录可见。单条记录本身是原子的（per-record CRC）。
- **加密开销**：每个记录独立随机 nonce，写入额外 28 字节（12 nonce + 16 tag），增加一次加密/解密。密钥通过 `zeroize::Zeroizing` 保护。
- **异步模式开销**：每个操作为 `spawn_blocking` + key/value clone，不适合极短延迟的读取。可使用 `sync_handle()` 回退到同步路径。
- **内存索引大小**：每个键约需 40-60 字节（32-byte 槽位 + 开销）；启用 range_scans 大约翻倍（SkipMap 节点）。千万级键可能需要几百 MB RAM。
- **Windows 支持**：完整支持，但 mmap 重命名限制需要谨慎处理（compaction 通过原子交换解决）。
- **Ephemeral 模式**：`open_in_memory()` 实际创建临时文件（非纯内存），最后一个 handle drop 时删除。
- **Group FlushPolicy**：v0.9 中 `Group` 与 `OnEachFlush` 行为相同，仅保留源码兼容。之前的 `max_wait/max_batch` 参数已移除。

## 10. 代码结构索引

| 文件路径 | 主要类型 / 功能 | 行数 |
|----------|----------------|------|
| `lib.rs` | 入口，公共 API 导出，严格 lint profile | ~300 |
| `db.rs` | `Emdb`, `Inner`, `EmdbIter`, `EmdbKeyIter`, `EmdbRangeIter` | ~850 |
| `builder.rs` | `EmdbBuilder`，path/ttl/encryption/io_uring 配置 | ~240 |
| `namespace.rs` | `Namespace`, `NamespaceIter`, `NamespaceKeyIter`, `NamespaceRangeIter` | ~300 |
| `transaction.rs` | `Transaction`, `Staged` 枚举，BTreeMap overlay | ~130 |
| `ttl.rs` | `Ttl` 枚举（Default/Never/After），过期计算辅助 | ~100 |
| `value_ref.rs` | `ValueRef`（mmap slice 或 owned Vec） | ~80 |
| `lockfile.rs` | `LockFile`, `LockHolder`，跨进程文件锁 | ~200 |
| `error.rs` | `Error`（`#[non_exhaustive]`），`Result` | ~80 |
| `data_dir.rs` | 平台默认路径解析（Linux/macOS/Windows） | ~80 |
| `stats.rs` | `EmdbStats`（`#[non_exhaustive]` Copy 结构体） | ~65 |
| `nested.rs` | `Focus`（仅 `nested` feature），`group`/`delete_group` | ~200 |
| `encryption.rs` | AES-256-GCM / ChaCha20-Poly1305 加密上下文 | ~200 |
| `encryption_admin.rs` | `enable_encryption`/`disable_encryption`/`rotate_encryption_key` | ~300 |
| `storage/mod.rs` | 导出 `Engine`, `EngineConfig`, `FlushPolicy` 等 | ~30 |
| `storage/engine.rs` | `Engine`, `NamespaceRuntime`, 恢复/压缩/备份 | ~1628 |
| `storage/store.rs` | `Store`，fsys journal + mmap 封装 | ~563 |
| `storage/index.rs` | `Index`，64-shard seqlock 开放寻址哈希表 | ~1000 |
| `storage/format.rs` | `RecordView`/`OwnedRecord`，记录编解码 | ~470 |
| `storage/meta.rs` | `.meta` 侧写文件读写（112 bytes） | ~150 |
| `storage/flush.rs` | `FlushPolicy` 枚举 | ~60 |
| `async_impl.rs` | `AsyncEmdb`, `AsyncNamespace`，流式迭代器 | ~600 |

---

*本文档对应 emdb 代码版本：v0.9.6+（2026，基于 `crates/emdb/src/` 全部 23 个文件逐行审校）。*

---

# PKS-DB 底座增强设计

> 基于 12 篇论文/技术方案的验证结果，结合 PKS-DB 的定位（嵌入式 AI-Agent 原生存储引擎），制定完整的增强路径。
>
> 核心思想：**Bitcask 不变，Region 分区增强，封印时优化，协议层智能。**
>
> Tidehunter (arXiv 2602, 2026) 论文证实 Bitcask 的"永续 WAL"架构（append-only log 即永久存储 + 内存索引指向日志偏移）在大值场景下达到 830K writes/s，是 RocksDB 的 8.4 倍。emdb 已实现了这个架构。

## 11. 架构总览：十层底座

```
 ┌──────────────────────────────────────────────────────────────┐
 │                    DSQP v0.5 Protocol                         │
 │  多表 filters / 聚合 / 事务 / 扁平前缀响应                      │
 └───────────────────────────┬──────────────────────────────────┘
                             │
 ┌───────────────────────────▼──────────────────────────────────┐
 │                  查询引擎层                                     │
 │  Planner（计划缓存） → Fast/Slow Path → DsqpExecutor           │
 └───────────────────────────┬──────────────────────────────────┘
                             │
 ┌───────────────────────────▼──────────────────────────────────┐
 │                  Schema + 关系图层                              │
 │  EntitySchema / EntityRegistry / Floyd-Warshall               │
 └───────────────────────────┬──────────────────────────────────┘
                             │
 ┌───────────────────────────▼──────────────────────────────────┐
 │                  索引增强层                                     │
 │  Zone Map（Stripe 级剪枝）+ Field Index（Roaring Bitmap）       │
 │  + Dead Map（位图废弃标记）+ Plan Cache（模式指纹）              │
 └───────────────────────────┬──────────────────────────────────┘
                             │
 ┌───────────────────────────▼──────────────────────────────────┐
 │                  Region 管理层                                 │
 │  Namespace → [R0(sealed)][R1(sealed)][R2(active)]             │
 │  封印时优化：Zone Map 构建 / Field Index 构建 / KV 按需分离     │
 └───────────────────────────┬──────────────────────────────────┘
                             │
 ┌───────────────────────────▼──────────────────────────────────┐
 │                  KV 分离层（可选）                              │
 │  大 value → 独立 vLog segment                                  │
 │  小 value → 内联保持不变                                       │
 │  封印时按需搬移，写入零开销                                     │
 └───────────────────────────┬──────────────────────────────────┘
                             │
 ┌───────────────────────────▼──────────────────────────────────┐
 │                  变更推送层                                     │
 │  observe/subscribe：WAL tail 追踪 + broadcast 通道             │
 └───────────────────────────┬──────────────────────────────────┘
                             │
 ┌───────────────────────────▼──────────────────────────────────┐
 │                  安全层                                        │
 │  AES-256-GCM / ChaCha20-Poly1305 / SM4-GCM（信创）            │
 └───────────────────────────┬──────────────────────────────────┘
                             │
 ┌───────────────────────────▼──────────────────────────────────┐
 │                  emdb 核心（完全不变）                           │
 │  64-shard seqlock 哈希 / mmap 零拷贝 / fsys lock-free LSN     │
 │  SkipMap 范围查询 / append-only journal / compact / backup    │
 └──────────────────────────────────────────────────────────────┘
```

## 12. 核心决策矩阵

| 设计维度 | emdb 现状 | PKS-DB 增强 | 论文依据 |
|----------|----------|-------------|----------|
| 主键点查 | 64-shard seqlock 哈希，8-12ns | **不变** | 无需改进，已是最优 |
| 零拷贝读 | mmap 直达 offset | **不变** | Bitcask 模型核心优势 |
| 写入路径 | fsys lock-free LSN 预留 | **不变** | 无 mutex，已是最优 |
| 数据分区 | 单一 journal 持续增长 | **新增** Region 分区 + 容量封印 | HashKV (ATC'18) 分区 GC |
| 大值 Compaction | 重写全部 value | **新增** KV 分离，封印时按需搬移 | WiscKey (FAST'16) + BVLSM (2025) |
| 查询剪枝 | 不存在 | **新增** Stripe 级 Zone Map | Iceberg/Delta Lake 验证 |
| 废弃管理 | 全量 compact | **新增** Dead Map 位图 + Stripe 级 GC | ByteStore Discard-Based GC (FAST'26) |
| 二级字段索引 | 不存在 | **新增** Roaring Bitmap（封印时构建） | ARCADE (SIGMOD'25) |
| 多表 JOIN | 不存在 | **新增** BFS/Floyd-Warshall + Hash Join | DSQP v0.5 |
| 查询计划缓存 | 不存在 | **新增** 模式指纹 → Arc\<QueryPlan\> | HIRE (ACM 2024) 模式缓存 |
| 变更推送 | 不存在 | **新增** WAL tail 追踪 + broadcast | ARCADE Continuous ASYNC |
| Agent 记忆演化 | 不存在 | **预留** GEM 四算子接口 | GEM (arXiv 2605, 2026) |
| 向量检索 | 不存在 | **不内置**，MCP 工具层对接 | Google HTAP+V |
| MVCC | 不存在 | **不引入** | 嵌入式场景无需求 |
| 学习型索引 | 不存在 | **不引入** | EDBT'26：大内存下收益递减 |
| 加密 | AES/ChaCha | **新增** SM4（信创） | 国密算法要求 |

## 13. Region 分区 + 封印时优化

> 核心洞察：利用 PKS-DB 独有的信息（Schema 已知、表=Namespace、查询走 DSQP），将优化从热路径（写入）移到冷路径（封印时异步执行）。

### 13.1 Region 生命周期

```
Active（写入中）
  │  保持 emdb 原有行为：append-only、O(1) 点查、mmap 零拷贝
  │  容量达到阈值（record_count 或 size）时触发封印
  ▼
Closed（瞬时关闭，<1ms）
  │  journal 设为只读，新写入路由到新的 Active Region
  │  查询正常处理（回退到全扫描）
  ▼
Optimizing（后台异步）
  │  遍历记录构建 Zone Map（按 Stripe）
  │  构建 Field Index（仅 indexed 字段）
  │  初始化 Dead Map（空）
  │  如果 value 平均大小 > 阈值：异步搬移 value 到 vLog
  ▼
Sealed（优化完成）
     查询使用 Zone Map 剪枝 + Field Index 精确定位
     Dead Map 持续跟踪废弃记录
```

**关键**：写入路径零额外开销。所有优化在封印时异步完成，不阻塞在线写入。

### 13.2 Stripe 级 Zone Map（来自 Iceberg/Delta Lake）

Region 内部按固定间隔（如每 4096 条记录）切分为 Stripe。封印时遍历一次，为每个 Stripe 计算统计信息：

```
Region (64MB)
├── Stripe 0 (4MB): {"age": [18, 45], "city": ["Beijing","Shanghai"], "status": ["active"]}
├── Stripe 1 (4MB): {"age": [22, 65], "city": ["Guangzhou","Shenzhen"], "status": ["active","inactive"]}
├── Stripe 2 (4MB): {"age": [30, 55], "city": ["Beijing","Hangzhou"], "status": ["active"]}
└── Stripe 3 (4MB): {"age": [20, 70], "city": ["Shanghai","Chengdu"], "status": ["inactive"]}

DSQP: { "users": { "age": { "$gt": 60 } } }
→ Stripe 0: max=45 → 跳过
→ Stripe 1: max=65 → 可能命中 → 检查
→ Stripe 2: max=55 → 跳过
→ Stripe 3: max=70 → 可能命中 → 检查
→ 只扫描 50% Stripe，而非整个 Region
```

**选择性构建**：在 EntitySchema 中用 `zone_map: bool` 标记。只有有序字段（时间戳、自增 ID、枚举状态）建 Zone Map。UUID 等随机分布字段不建（min/max 覆盖全范围，剪枝无效）。

**论文验证**：Apache Iceberg 在生产环境证明文件级 Zone Map 可剪掉 60-90% 的数据文件。PKS-DB 在 Stripe 级别做同样的事。

### 13.3 Dead Map + Stripe 级 GC（来自 ByteStore FAST'26）

**核心设计**：

```
Key Index（内存哈希）:
  key → IndexEntry { region_id: u16, offset: u64, epoch: u32 }

更新 key 时:
  1. 新记录写入 Active Region（epoch++）
  2. 更新 Key Index 指向新位置
  3. 旧 Region 的 dead_map 标记旧 offset
```

**Dead Map 的消费者不是点查**（Key Index 总是指向最新位置），而是：
- **字段索引查询**：Field Index 返回一批 row_id → 用 dead_map 过滤已废弃的
- **GC 决策**：统计 Stripe 的废弃率决定是否重写

**GC 粒度：Stripe 级（参考 ByteStore FAST'26）**

ByteStore（字节跳动）的 Discard-Based GC 核心思想：不需要扫描整个 Region 判断存活，通过 discard 通知追踪废弃记录，只重写废弃率高的 Stripe。

```
Region 0 (sealed):
  Stripe 0: 废弃率 80% → 重写（仅存活记录）
  Stripe 1: 废弃率 5%  → 不动
  Stripe 2: 废弃率 60% → 重写
  Stripe 3: 废弃率 2%  → 不动
```

**收益**：避免全量 Compaction，只压缩"脏"Stripe。低废弃率的 Stripe 零 I/O。

**阈值策略**：
- 废弃率 < 30%：不压缩（Dead Map 标记即可）
- 废弃率 30-70%：标记为"待压缩"，后台异步处理
- 废弃率 > 70%：优先压缩

### 13.4 双模式 Namespace

```
EntitySchema:
  table_name: "users"
  mode: "region"          ← Region 模式，支持 Zone Map + Field Index + Dead Map
  range_scan: false       ← 不启用 SkipMap

EntitySchema:
  table_name: "events"
  mode: "legacy"          ← emdb 原始模式
  range_scan: true        ← 启用 SkipMap，支持范围查询
```

二选一，不冲突。需要范围查询的表走 legacy 模式，需要 AI Agent 高效过滤的表走 region 模式。

### 13.5 多 Region 查询合并

```
DSQP 查询涉及 "users" 表:
  Region 0 (sealed): Zone Map 命中 → Field Index 返回 50 个 key
  Region 1 (sealed): Zone Map 命中 → Field Index 返回 30 个 key
  Region 2 (active): 全扫描 → 10 个 key

合并策略:
  1. Sealed Region 结果集已去重（每个 Region 内 key 唯一）
  2. Active Region 结果通过 Key Index 版本号去重
  3. 最终合并 = Sealed 结果 ∪ Active 结果
```

Region 数量通常 < 50（64MB × 50 = 3.2GB），归并成本可忽略。

## 14. KV 分离（封印时按需执行）

> 来自 WiscKey (FAST'16)、BVLSM (2025)、Tidehunter (arXiv 2602, 2026)。
>
> Bitcask 模型天然实现 KV 分离（key 在内存哈希，value 在 append-only log）。PKS-DB 的改进是**大 value 进一步分离到独立 vLog**，封印时按需执行。

### 14.1 分离策略

```
写入时（Active Region）:
  所有 value 内联存储，保持 emdb 原有性能
  → 小 value（<4KB）：永久内联
  → 大 value（≥4KB）：写入时内联，封印时考虑分离

封印时（Optimizing 阶段）:
  统计 value 平均大小:
    如果 avg_value_size > SEPARATION_THRESHOLD（如 4KB）:
      异步搬移 value 到 vLog segment
      Region 的 journal 只保留 key + vlog_ref = (segment_id, offset, len)
      Region 大小缩小 10-60x
    如果 avg_value_size < SEPARATION_THRESHOLD:
      不动，保持内联
```

**好处**：写入路径零开销。分离决策在封印时基于实际数据特征做出，不是写入时的静态判断。

### 14.2 vLog 管理

```
vLog segment 结构:
  [value_len: u32][value: bytes][padding]
  每个 segment 固定大小（如 256MB）
  Append-only，永不重写

vLog GC:
  当 Region 被压缩或废弃时，关联的 vLog segment 中的无引用 value 成为垃圾
  基于 reference counting + epoch 回收
  不阻塞读写
```

### 14.3 性能影响

| 操作 | 内联（小 value） | 分离后（大 value） |
|------|-----------------|-------------------|
| 写入 | 250-400ns（不变） | 250-400ns（写入时内联） |
| 点查 | 8-12ns（不变） | 8-12ns + 1 次额外 mmap 读 |
| Compaction | 重写 key + value | **只重写 key 部分** |
| 恢复扫描 | 遍历全文件 | **只遍历 key_index**（小 10-60x） |

## 15. 字段索引：Roaring Bitmap（封印时构建）

**论文验证**：ARCADE (SIGMOD'25) 统一磁盘二级索引，读性能提升 7.4x。

**PKS-DB 适配**：
- Active Region 不建字段索引（频繁写入，建了也得不停更新）
- 封印时构建，Sealed Region 不可变，索引一次构建永不过期
- 仅对 EntitySchema 中 `indexed: true` 的字段构建（默认 2-3 个字段）
- `field_value → RoaringBitmap<row_id>` 映射
- DSQP 的 `$and` / `$or` / `$not` 直接映射为 Bitmap 的 `intersection` / `union` / `difference`
- **不修改 emdb 存储格式**，字段解析在索引层完成

**修改点**：`NamespaceRuntime` 新增 `field_indexes: HashMap<String, FieldIndex>`

## 16. 查询计划缓存：模式指纹

**论文验证**：HIRE (ACM 2024) 证明混合负载下缓存查询模式可大幅减少重复计算。

**PKS-DB 适配**：
- 指纹维度：`operation + tables + filter_schema + fields_projection + order_by_keys`
- 缓存内容：`Arc<QueryPlan>`（JOIN 路径、索引访问方式、过滤器树）
- 淘汰策略：LRU + 命中率反馈
- **不缓存值**：值缓存是 Redis 的职责
- EntitySchema 变更时通过 observe 机制主动失效

## 17. EntitySchema + 关系图

**DSQP v0.5 原生设计**：
- 引擎启动时注册 `EntitySchema`（表名、字段定义、`indexed` 标记、`zone_map` 标记、`mode` 标记、`RelationDef`）
- 根据 `RelationDef` 构建关系图，Floyd-Warshall 预计算所有表对最短路径
- DSQP 请求只需指定表名 + 条件，引擎自动推导 JOIN 路径
- `via` 字段消歧：当两表间存在多条关系路径时由 AI 指定

## 18. observe/subscribe：变更流推送

**论文验证**：ARCADE 的 ASYNC Query 在数据变更时自动重新执行。

**PKS-DB 适配**：
- 利用 WAL tail 追踪：subscribe 线程监控 journal 的 LSN 推进
- 新增记录时检查是否匹配已注册的 observe 过滤条件
- 匹配时通过 `tokio::sync::broadcast` 推送变更事件
- 推送内容为 `(table, key, operation, ValueRef)` — 扁平前缀格式
- EntitySchema 变更时触发计划缓存失效

## 19. 舍弃的糟糠（逐项驳斥）

### 19.1 舍弃：LSM 替代 Bitcask

**驳斥依据**：
1. Tidehunter (2026) 证实 Bitcask 的"永续 WAL"架构在大值场景下吞吐量是 RocksDB 的 8.4 倍
2. emdb 已有 `compact_in_place` + `checkpoint`，原子交换而非 LSM 的层层合并
3. LSM 的三大放大（写放大 10-30x、读放大、空间放大）对嵌入式场景致命
4. RocksDB 的 C++ 依赖链与信创合规冲突

### 19.2 舍弃：学习型索引（PGM/RMI）

**驳斥依据**：
1. emdb 哈希索引 O(1)（8-12ns），PGM 的 O(log log N) 无法超越
2. EDBT'26 论文结论：学习型索引在大内存预算下收益递减

### 19.3 舍弃：向量索引原生集成

**驳斥依据**：
1. Google HTAP+V (2025) 明确：向量处理应是独立 workload
2. 嵌入式场景正确做法：MCP 工具层桥接外部向量库

### 19.4 舍弃：MVCC + NeurCC

**驳斥依据**：
1. NeurCC 需要 RL 训练，不适合嵌入式引擎
2. emdb 的 seqlock + RwLock 已满足 Agent 并发模式

### 19.5 舍弃：StoredRecord 结构化字段

**驳斥依据**：
1. 修改磁盘格式破坏 mmap 零拷贝路径
2. 字段解析应在索引层完成，存储层保持 opaque bytes

### 19.6 舍弃："移山计划"（用 Bitcask 替换 Bitcask）

**驳斥依据**：
1. DeepSeek 的 q1/q2 提议的"永续 WAL"架构正是 emdb 已有的 Bitcask 模型
2. q2 的 WAL Segment、Record 格式、mmap 读取、GC 等与 emdb 一一对应，但每项都略逊于 emdb
3. q2 的哈希索引（DashMap/BTreeMap）比 emdb 的 64-shard seqlock 更差
4. "830K writes/s" 的对比对象是 RocksDB，不是 Bitcask/emdb

## 20. 增强实施路径

### Phase 1：Schema 注册层

**新增**：`storage/schema.rs`

```
EntitySchema
├── table_name: String
├── fields: Vec<FieldDef>           // name, type, indexed, zone_map
├── mode: NamespaceMode             // "region" | "legacy"
├── relations: Vec<RelationDef>
└── primary_key_field: String

EntityRegistry
├── schemas: HashMap<String, Arc<EntitySchema>>
├── relation_graph: FloydWarshall
└── register(schema) / get(table) / join_path(from, to)
```

### Phase 2：Region 管理层

**新增**：`storage/region.rs`

```
RegionManager
├── regions: Vec<RegionMeta>
├── active_region: u32
├── region_capacity: u32            // 每个 Region 的 key 上限
│
├── seal_active()                   → 封印当前 Region，开新 Region
│   ├── Phase 1: Close（瞬时）
│   └── Phase 2: Optimize（后台异步）
│
└── query_regions(filter) → Vec<(region_id, matching_keys)>
    ├── Sealed Region: Zone Map 剪枝 → Field Index → Dead Map 过滤
    └── Active/Closed Region: 全扫描

RegionMeta
├── id: u32
├── state: RegionState              // Active | Closed | Optimizing | Sealed
├── stripe_count: u32
├── zone_maps: Vec<StripeZoneMap>   // 封印时构建
├── dead_map: RoaringBitmap         // 持续更新
├── field_indexes: HashMap<String, FieldIndex>  // 封印时构建
└── vlog_refs: Option<Vec<VlogRef>> // 封印时按需构建
```

### Phase 3：字段索引 + Zone Map

**新增**：`storage/field_index.rs` + `storage/zone_map.rs` + `storage/dead_map.rs`

```
FieldIndex
├── index: HashMap<Vec<u8>, RoaringBitmap>
└── update(key, value) / query(values) → RoaringBitmap

StripeZoneMap
├── stripe_offset: u64
├── stats: HashMap<String, ColumnStats>  // min, max, null_count
└── can_prune(filter) → bool

DeadMap
├── bitmap: RoaringBitmap
├── mark_dead(offset: u64)
├── stripe_dead_ratio(stripe_id: u32) → f64
└── stripe_gc_candidates(threshold: f64) → Vec<u32>
```

### Phase 4：DSQP 执行引擎

**新增**：`storage/planner.rs` + `storage/dsqp.rs`

```
Planner
├── plan_cache: Arc<PlanCache>
├── registry: Arc<EntityRegistry>
├── resolve(request: DsqpRequest) → QueryPlan
│   ├── 1. Zone Map 剪枝 → 跳过不相关的 Stripe/Region
│   ├── 2. Field Index → Roaring Bitmap 交并集
│   ├── 3. Dead Map 过滤 → 排除已废弃记录
│   ├── 4. BFS/Floyd-Warshall 推导 JOIN 路径
│   └── 5. 生成 QueryPlan（含缓存检查）

DsqpExecutor
├── execute(plan: QueryPlan, engine: &Engine) → DsqpResponse
│   ├── Fast Path：单表 + 主键等值 → 哈希索引直达
│   └── Slow Path：多表 → Zone Map 剪枝 + Field Index + Hash Join
```

### Phase 5：KV 分离（可选，封印时执行）

**新增**：`storage/vlog.rs` + `storage/kv_separation.rs`

- 封印时检测 value 平均大小
- 超阈值时异步搬移 value 到 vLog segment
- vLog 基于 epoch + reference counting 回收

### Phase 6：observe/subscribe

**新增**：`storage/observe.rs`

- WAL tail 追踪 + `tokio::sync::broadcast` 推送
- EntitySchema 变更时触发计划缓存失效

### Phase 7：信创安全增强

**修改**：`encryption.rs`

- 新增 `Cipher::Sm4Gcm` + SM4 实现

### 修改汇总

| 文件 | 修改类型 | 内容 |
|------|----------|------|
| `storage/engine.rs` | 修改 | NamespaceRuntime 增加 regions / field_indexes / mode |
| `storage/region.rs` | 新增 | RegionManager / RegionMeta / RegionState 状态机 |
| `storage/schema.rs` | 新增 | EntitySchema / EntityRegistry / RelationGraph |
| `storage/field_index.rs` | 新增 | FieldIndex（Roaring Bitmap） |
| `storage/zone_map.rs` | 新增 | StripeZoneMap（Stripe 级 min/max/null_count） |
| `storage/dead_map.rs` | 新增 | DeadMap（位图废弃标记 + Stripe 级 GC 决策） |
| `storage/planner.rs` | 新增 | Planner / PlanCache / QueryPlan |
| `storage/dsqp.rs` | 新增 | DsqpExecutor（Fast/Slow Path） |
| `storage/observe.rs` | 新增 | ObserveManager / Subscription |
| `storage/vlog.rs` | 新增 | vLog segment 管理（可选 Phase 5） |
| `storage/kv_separation.rs` | 新增 | 封印时 KV 分离逻辑（可选 Phase 5） |
| `encryption.rs` | 修改 | 新增 SM4-GCM |
| `storage/mod.rs` | 修改 | 导出新模块 |

**不变的核心**（6 个文件完全不碰）：

| 文件 | 原因 |
|------|------|
| `storage/index.rs` | 64-shard seqlock 哈希已是最优 |
| `storage/format.rs` | 记录格式不变，保持 opaque bytes |
| `storage/store.rs` | fsys + mmap 零拷贝不变 |
| `storage/flush.rs` | 三种 FlushPolicy 不变 |
| `storage/meta.rs` | 元数据格式不变 |
| `db.rs` | 公共 API 向后兼容扩展 |

## 21. 性能预期

| 操作 | emdb 原始 | PKS-DB 增强 | 说明 |
|------|----------|-------------|------|
| 主键点查 | 8-12ns | 8-12ns | **不变** |
| 零拷贝读 | ~50ns | ~50ns | **不变** |
| 写入 | 250-400ns | 250-400ns | **不变**（优化在封印时） |
| 大 value Compaction | 重写全部 value | **只重写 key 部分** | 10-60x 加速 |
| 大数据集恢复 | 遍历全文件 | **只遍历 key_index** | 10-60x 加速 |
| Zone Map 剪枝 | N/A | 剪掉 60-90% Stripe | Iceberg 验证 |
| 字段条件查询（有索引） | 全表扫描 | ~1-5us | Roaring Bitmap 查询 |
| 多表 JOIN（3表） | N/A | ~10-50us | Zone Map + Field Index + Hash Join |
| 计划缓存命中 | N/A | ~100-200ns | 直接执行缓存计划 |
| Stripe 级 GC | 全量 compact | **仅压缩高废弃 Stripe** | ByteStore FAST'26 验证 |
| observe 推送延迟 | N/A | <1ms | WAL tail + broadcast |

## 22. 与竞品的差异化定位

| 维度 | SQLite | RocksDB | SurrealDB | **PKS-DB** |
|------|--------|---------|-----------|------------|
| 模型 | 关系型 B+Tree | LSM-Tree KV | 多模型文档 | **Bitcask KV + DSQP** |
| AI-Agent 原生 | 否 | 否 | 部分 | **是（MCP + DSQP）** |
| 查询协议 | SQL | Get/Put | SurrealQL | **DSQP（AI 友好扁平前缀）** |
| 数据分区 | 无 | SSTable Level | 无 | **Region + Stripe + 封印优化** |
| 查询剪枝 | B+Tree 范围 | Bloom Filter | 无 | **Stripe Zone Map** |
| 字段索引 | B+Tree | Block-based | 无 | **Roaring Bitmap（封印时构建）** |
| GC 策略 | WAL checkpoint | LSM Compaction | 无 | **Dead Map + Stripe 级按需压缩** |
| 大值优化 | 无 | BlobDB | 无 | **封印时 KV 分离** |
| 多表关联 | JOIN | 手动 | Links | **自动推导（EntitySchema）** |
| 计划缓存 | 有 | 无 | 无 | **模式指纹缓存** |
| 加密 | SQLCipher | 无 | 无 | **AES/ChaCha/SM4** |
| 信创合规 | 部分 | 否 | 否 | **100% 可控** |

## 23. 论文引用汇总

### 正面使用（提取精华）

| 论文 | 来源 | 提取内容 | PKS-DB 应用 |
|------|------|----------|-------------|
| **WiscKey** | FAST'16 | KV 分离核心思想 | Phase 5 封印时按需分离大 value |
| **BVLSM** | 2025 | WAL 阶段分离 | 封印时分离而非写入时 |
| **Tidehunter** | arXiv 2602, 2026 | 验证 Bitcask = 永续 WAL | 架构正确性验证 |
| **HashKV** | ATC'18 | 哈希分区 GC | Region 分区 + Stripe 级 GC |
| **ARCADE** | SIGMOD'25 | 统一二级索引 + Continuous ASYNC | Roaring Bitmap 字段索引 + observe |
| **HIRE** | ACM 2024 | 模式缓存 | 查询计划缓存（模式指纹） |
| **Iceberg/Delta Lake** | Apache/Linux Foundation | Zone Map 剪枝 | Stripe 级 min/max/null_count |
| **ByteStore Discard-Based GC** | FAST'26 | 分层 GC | Stripe 级 Dead Map + 按需压缩 |

### 反向验证（确认不引入）

| 论文 | 来源 | 结论 |
|------|------|------|
| **EDBT'26 PGM in LSM** | EDBT'26 | 学习型索引在大内存下收益递减，不引入 |
| **NeurCC** | CIDR'25/SIGMOD'26 | RL 训练复杂度极高，不引入 MVCC |
| **LSM-VEC** | SOSP'25 | 向量索引不应内置，走 MCP 工具层 |
| **Google HTAP+V** | 2025 | 向量为独立 workload，不应与 OLTP 混合 |

### 未来方向（预留接口）

| 论文 | 来源 | 预留内容 |
|------|------|----------|
| **GEM** (Governed Evolving Memory) | arXiv 2605, 2026 | Agent 记忆四算子（ingestion/revision/forgetting/retrieval），EntitySchema.relations 预留 revision 传播接口，TTL 预留衰减接口，observe 预留检索反馈通道 |

---

*增强设计基于 emdb v0.9.6+ 全部 23 个源文件逐行审校 + 12 篇论文/技术方案验证。Tidehunter (2026) 证实 Bitcask 架构的正确性，ByteStore Discard-Based GC (FAST'26) 启发 Stripe 级 GC 设计，GEM (2026) 指明 Agent 记忆演化的未来方向。*

## 24. 实施进度（2026-06-05 更新）

> **核心决策：不直接使用 emdb，而是基于其设计思想自研底层存储引擎 PKS-DB。**
> emdb 源码（`crates/emdb/`）仅为参考，后续会删除。

### 整体进度

| Phase | 内容 | 状态 | 实际文件 | 测试 |
|-------|------|------|---------|------|
| **Phase 1** | Schema 注册层 | ✅ 已完成 | `src/entity.rs` — EntityDef / FieldDef / RelationGraph / BFS JOIN 路径 | 9 |
| **Phase 2** | Region 管理层 | ✅ 已完成 | `src/storage/bitcask/region.rs` — RegionManager / RegionMeta / RegionState | 5 |
| **Phase 3** | 字段索引 + Zone Map | ✅ 已完成 | `src/storage/bitcask/field_index.rs` — PostingList + AND/OR/NOT；Zone Map 在 region.rs | 8 + 4 |
| **Phase 4** | DSQP 执行引擎 | ✅ 已完成 | `src/executor.rs` + `src/protocol.rs` — DSQP v0.5 协议解析 / 事务 / 批量执行 | 7 + 15 |
| **Phase 5** | KV 分离（WiscKey） | ✅ 已完成 | `src/storage/bitcask/vlog.rs` — VLogManager / VLogSegment / VLogRef（>=4KB 自动分离） | 4 + 9 |
| **Phase 6** | observe/subscribe | 📋 未开始 | — | — |
| **Phase 7** | 信创安全增强（SM4-GCM） | 📋 未开始 | — | — |

**5/7 Phase 已完成。**

### 已完成的基础设施

| 模块 | 文件 | 说明 |
|------|------|------|
| Bitcask 引擎核心 | `src/storage/bitcask/engine.rs` | PksEngine — CRUD / iter / compact / recovery / 多命名空间 |
| 记录格式 | `src/storage/bitcask/format.rs` | 紧凑帧格式：PKS 魔数、ns_id u16、key_len u16、4 种 tag（Insert/Remove/Namespace/VLogInsert） |
| 分片哈希索引 | `src/storage/bitcask/index.rs` | 64 shard seqlock 开放寻址哈希 |
| WAL + Group Commit | `src/storage/bitcask/journal.rs` | Journal / SyncPolicy / append_batch |
| StorageBackend trait | `src/storage/bitcask_backend.rs` | 对外统一接口 |
| DSQP 协议 | `src/protocol.rs` | DSQP v0.5 完整解析（多表 filters、$or/$and/$not/$nin/$exists/$regex） |

### 相对 emdb 的改进

| 维度 | emdb 原始 | PKS-DB 改进 |
|------|----------|-------------|
| 命名空间 ID | u32 | **u16**（节省 2 字节/记录） |
| key 长度 | u32 | **u16**（64KB 足够，节省 2 字节/记录） |
| Group Commit | 退化为 OnEachFlush | **真正 group commit**（append_batch + 定时 flush） |
| Region 分区 | 单 journal 文件 | **多 Region 文件**（旋转/封印/独立管理） |
| 记录指针 | u64 offset | **高 16 bit region_id + 低 48 bit offset**（打包） |
| 大 value | 全部内联 | **>= 4KB 自动分离到 vLog segment**（WiscKey） |
| 字段索引 | 无 | **PostingList + AND/OR/NOT 集合查询** |
| Zone Map | 无 | **key 级 + 字段级 min/max 统计剪枝** |
| 命名空间元数据 | 仅 name | **name + indexed_fields（JSON 编码持久化）** |
| 加密预留 | 无 | **tag bit 7 加密标志**（为 SM4-GCM 预留） |

### 测试覆盖

| 测试文件 | 用例数 | 覆盖范围 |
|---------|--------|---------|
| `tests/basic_crud.rs` | 7 | 插入/读取/更新/删除/空值/大值/命名空间 |
| `tests/batch_insert.rs` | 3 | 批量插入/覆盖/大批量 |
| `tests/compact.rs` | 4 | 压缩保留数据/更新后/多命名空间/压缩后继续写入 |
| `tests/field_index.rs` | 8 | 等值/AND/OR 查询、更新/删除索引维护、持久化恢复、压缩重建 |
| `tests/kv_separation.rs` | 9 | 大值分离/小值内联/混合/批量大值/更新/删除/持久化/压缩/迭代 |
| `tests/namespaces.rs` | 5 | 隔离/查找/计数/删除隔离/ID 分配 |
| `tests/persistence.rs` | 5 | 基础/多键/更新后/删除后/多命名空间持久化 |
| `tests/region.rs` | 5 | ptr 打包/追加恢复/批量追加/metas/读取 |
| `tests/scan_range.rs` | 7 | 全表/单键/范围/边界/负数/删除后/空结果 |
| `tests/transaction.rs` | 7 | 开始提交/回滚/A2B 转账/重复开始/不存在操作 |
| `tests/zone_map.rs` | 4 | 构建/剪枝/非数字/恢复 |
| **合计** | **64 集成 + 66 单元 = 130** | **全部通过，0 失败** |

### 性能基准（v0.3.2 vs emdb）

> 测试环境：Windows x86_64, release 模式（opt-level=3, 无 LTO）, 内存引擎

```
┌────────────────────┬──────────────────┬──────────────────┬────────┐
│ 测试项             │ pksdb (µs/op)    │ emdb (µs/op)     │ ratio  │
├────────────────────┼──────────────────┼──────────┬───────┼────────┤
│ insert_small_100b  │            0.6   │            3.6   │  0.16  │
│ insert_8kb         │           20.6   │            9.0   │  2.30  │
│ get_small          │            0.5   │            0.2   │  2.94  │
│ get_8kb            │            0.6   │            0.2   │  2.68  │
│ batch_100          │         1656.1   │        19700.4   │  0.08  │
│ insert_10k         │            0.6   │            4.4   │  0.14  │
└────────────────────┴──────────────────┴──────────────────┴────────┘
ratio = pksdb/emdb, <1.0 表示 pksdb 更快
```

**ops/s 对照：**

| 测试项 | pksdb ops/s | emdb ops/s | 倍率 |
|--------|------------|------------|------|
| insert_small_100b | 1,704,158 | 277,323 | pksdb **6.1x** |
| insert_8kb | 48,430 | 111,470 | emdb **2.3x** |
| get_small | 2,129,109 | 6,254,691 | emdb **2.9x** |
| get_8kb | 1,813,237 | 4,859,086 | emdb **2.7x** |
| batch_100 | 604 | 51 | pksdb **11.8x** |
| insert_10k | 1,655,355 | 228,472 | pksdb **7.2x** |

### 待完成工作

| 优先级 | 内容 | 依赖 | 预期收益 |
|--------|------|------|---------|
| **高** | 清理 `crates/emdb/` 参考目录 | 无 | 代码整洁 |
| **高** | **读取优化：zerocopy get** | engine.rs | get 性能 ~3x 提升，追赶 emdb |
| **高** | **VLog 读取缓存** | vlog.rs | 大 value get 消除 mmap 二次寻址 |
| 中 | **VLog 批量写入** | vlog.rs, engine.rs | 大 value insert ~2x 提升 |
| 中 | observe/subscribe 变更流推送（Phase 6） | WAL tail 追踪 | 实时通知 |
| 中 | SM4-GCM 信创加密（Phase 7） | 加密 tag 已预留 | 安全合规 |
| 中 | **inline cache：热点 value 内存缓存** | moka | 高频读取零拷贝 |
| 低 | 查询计划缓存（Planner / PlanCache） | Phase 4 | 重复查询加速 |
| 低 | Dead Map + Stripe 级 GC | Phase 2 | 空间回收 |
| 低 | Roaring Bitmap 替换 PostingList 的 HashSet | Phase 3 优化 | 内存压缩 |

### 性能优化详细方案

#### Opt-1: zerocopy get（消除 read_value_at 的 memcpy）

**问题**：`get()` 调用 `read_value_at()` 时，先 `regions.read_at()` 分配 Vec 拷贝 header，再 `read_at()` 拷贝 value。每次 get 至少 2 次小分配 + 2 次 memcpy。

**方案**：在 `RegionManager` 上提供 `mmap_slice(offset, len) -> &[u8]` 方法，直接返回 mmap 切片。`get()` 返回 `ValueRef`（零拷贝引用），类似 emdb 的 `get_zerocopy`。

```rust
pub struct ValueRef<'a> {
    inner: &'a [u8],  // 直接指向 mmap 区域
}

impl PksEngine {
    pub fn get_zerocopy(&self, ns: &str, key: &[u8]) -> Option<ValueRef<'_>> { ... }
}
```

**预期**：get 性能从 0.5µs → ~0.2µs，匹配 emdb。

#### Opt-2: VLog 读取缓存

**问题**：8KB 大 value 读取时，`vlog.read()` 需要打开 vLog segment 文件、seek、read。比 emdb 内联 mmap 多一次文件 I/O 路径。

**方案**：
1. vLog segment 也用 mmap 映射（而非 std::fs read）
2. 热点 vLogRef 加 moka 缓存（key → value 直接映射）

#### Opt-3: VLog 批量写入

**问题**：大 value insert 时，每次 `vlog.append()` 独立写一次文件。emdb 内联写入只需一次。

**方案**：vLog 也加 append buffer，攒批写入。与 journal 的 group commit 协同：
- `insert()` 时 value 写入 Vec<u8> buffer
- flush 时一次性 write_all + sync

**预期**：8KB insert 从 20.6µs → ~10µs，接近 emdb。

#### Opt-4: inline cache（热点 value 内存缓存）

**方案**：用已有的 moka 依赖，在 `get()` 层加 LRU 缓存。key = (ns_id, key_bytes)，value = Arc<Vec<u8>>。高频读取直接命中内存，不走 mmap。

适用场景：DSQP 的重复查询、字段索引的等值查询。
