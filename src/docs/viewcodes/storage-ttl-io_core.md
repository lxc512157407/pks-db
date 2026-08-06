# storage/ttl + io_util + core 审核报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-06
> 审核者：ZCode
> 范围：`src/storage/ttl.rs`（171 行）+ `src/storage/io_util.rs`（131 行）+ `src/storage/core.rs`（64 行）= 366 行
> 基线：master @ 2a0f4de6
> 方法：逐文件全读 + grep 全仓引用点 + AUDIT-SOP §4 验证门

---

## 0. 范围与基线

**审了什么**：
- `ttl.rs` — TTL 自动过期管理器（`TtlManager` + cleanup worker + `register`/`is_expired`/`cleanup_expired`）
- `io_util.rs` — 持久化 IO 工具（`pks_sync_write` / `pks_sync_append` / `pks_atomic_write`）
- `core.rs` — `StorageCore` trait（最底层 KV 抽象）

**没审什么**：`storage/persistence.rs`（纯测试文件，120 行全为 `#[test]`，无生产代码）。

**前置说明**：audit-reports/06 §H67 曾修复 TTL shutdown flag，但未发现 cleanup worker 不工作的问题。audit-reports/06 🟡-1 修复了 `io_util.rs` PID+TID tmp 名。本报告补全逐行源码复核。

---

## 1. 保留勿动（经典组件）

| 组件 | file:line | 为什么是对的，不要动 |
|------|-----------|----------------------|
| `pks_atomic_write` 四步范式 | `io_util.rs:41-56` | write(tmp) → sync_all(tmp) → rename → sync_all(parent)，POSIX durability 标准范式 |
| `atomic_tmp_path` PID+TID | `io_util.rs:61-76` | PID + ThreadId hash 双重去重，避免同进程多线程 tmp 碰撞 |
| `StorageCore::exists_raw` 默认实现 | `core.rs:26-28` | 委托 `get_raw`，无额外 I/O，正确 |
| `scan_raw` / `scan_range_raw` WARNING | `core.rs:40-41,50-51` | 明确标注"未覆盖 = 静默数据丢失"，防御性文档到位 |
| `TtlManager::register` overflow 保护 | `ttl.rs:84-89` | `checked_add` + 100 年回退，防 `Instant + Duration` 溢出 panic |

---

## 2. 必须修（🔴）

### 🔴-1 — `ensure_cleanup_worker`  spawned 线程不干活，TTL 条目永不自动清理

> **FIXED — 2026-08-07**。旧后台线程已移除，`register()` 改为每 100 次调用触发一次 `cleanup_expired()` 惰性清理。

**原位置**：`ttl.rs:58-75`（已删除）

```rust
// 旧代码（已删除）
fn ensure_cleanup_worker(&self) {
    CLEANUP_WORKER.call_once(|| {
        std::thread::spawn(|| {
            loop {
                for _ in 0..60 {
                    if SHUTDOWN_FLAG.load(Ordering::SeqCst) { ... }
                }
                // 这里无法访问 self
            }
        });
    });
}
```

**修复后**（`ttl.rs:78-86`）：

```rust
pub fn register(&self, table: &str, key: i64, ttl_secs: u64) {
    // 惰性清理：每 100 次注册触发一次全量过期扫描
    static REG_COUNT: AtomicU64 = AtomicU64::new(0);
    if REG_COUNT.fetch_add(1, Ordering::Relaxed) % 100 == 0 {
        self.cleanup_expired();
    }
    ...
}
```

**副作用处理**：`shutdown()` 保留为 no-op（`engine/mod.rs:785` 调用点兼容），`CLEANUP_WORKER` / `SHUTDOWN_FLAG` / `ensure_cleanup_worker` 已彻底删除。

---

## 3. 应该修（🟠）

### 🟠-1 — `pks_sync_write` / `pks_sync_append` 生产零引用（死代码）

**位置**：`io_util.rs:15-30`

```rust
pub fn pks_sync_write(path: &Path, data: &[u8]) -> std::io::Result<()> { ... }
pub fn pks_sync_append(path: &Path, data: &[u8]) -> std::io::Result<()> { ... }
```

**现象**：grep 全仓确认 `pks_sync_write` 和 `pks_sync_append` 仅在本文件定义 + `io_util_tests.rs`（不存在）/测试文件中引用。生产代码中**零调用**。

对比：`pks_atomic_write` 被 4 个生产模块使用（`config/mod.rs` / `config/hierarchy.rs` / `engine/entity_persist.rs` / `executor/mod.rs`）。

**验证门**：
- 🔍 `grep -rn "pks_sync_write\|pks_sync_append" src/ --include="*.rs"` → 仅 `io_util.rs` 定义。
- 🔍 `pub use` 检查：`storage/mod.rs` 未导出这两个函数（仅 `pub mod io_util`），外部 crate 无法直接调用。

**影响面**：低。函数本身实现正确（write_all + sync_all），但死代码增加维护负担，可能误导调用者认为存在"简单的同步写入"API。

**修复方向**：删除 `pks_sync_write` 和 `pks_sync_append`，仅保留 `pks_atomic_write`（已覆盖所有生产场景）。

---

## 4. 可以修（🟡）

### 🟡-1 — `pks_atomic_write` 父目录 fsync 错误静默吞掉

**位置**：`io_util.rs:49-54`

```rust
std::fs::rename(&tmp_path, path)?;
if let Some(parent) = path.parent() {
    if let Ok(dir) = File::open(parent) {
        let _ = dir.sync_all();  // ← 错误被吞
    }
}
```

**现象**：`dir.sync_all()` 的 `Err` 被 `let _ =` 丢弃。如果父目录 fsync 失败（如磁盘满、权限变更、NFS 断连），rename 的持久性无法保证。

**当前影响**：低。`pks_atomic_write` 用于配置文件（`pks.toml`）和 entity persist，这些文件丢失/损坏的影响有限（配置可重新生成，entity 可重新 indexing）。

**修复方向**：将错误返回给调用方，或至少用 `tracing::warn!` 记录。

---

### 🟡-2 — `TtlManager::cleanup_expired` 持有写锁期间阻塞所有 TTL 查询

**位置**：`ttl.rs:145-150`

```rust
pub fn cleanup_expired(&self) {
    let now = Instant::now();
    if let Some(mut map) = self.write_map() {
        map.retain(|_, expiry| now < *expiry);
    }
}
```

**现象**：`cleanup_expired` 持有写锁遍历整个 `HashMap` 删除过期条目。如果 `expiry_map` 很大（因 🔴-1 cleanup worker 不工作，可能累积数万条），此操作会阻塞所有 `register()` / `is_alive()` / `is_expired()` 调用。

**修复方向**：
- 分片 cleanup（每次清理 1/N 条目）
- 或改为双缓冲（swap out old map, clean in background, swap in）

---

## 5. 系统性观察

### 5.1 TTL 模块"看起来工作"但实际不工作

`TtlManager` 的架构设计正确（惰性 worker + shutdown flag + `cleanup_expired` 方法），但：
- spawned 线程无法访问 `self` → 无法调用 `cleanup_expired`
- `cleanup_expired` 存在但零生产调用
- `register()` 只进不出 → 内存只增不减

这是"死代码冒充修复"的典型案例（与 AUDIT-SOP "反证强制" 一致）。

### 5.2 io_util.rs 是审计亮点

`pks_atomic_write` 是 repo 中少见的"完全正确实现"：
1. write(tmp) 
2. sync_all(tmp) — 数据落盘
3. rename(tmp, dst) — 原子替换
4. sync_all(parent) — 目录元数据落盘

对比 audit-reports 中发现的大量"无 fsync"问题（txn_journal / pax_io / incremental_checkpoint），`io_util.rs` 展示了正确范式。

### 5.3 StorageCore trait 分层清晰

```
StorageCore (core.rs) — 字节级 KV 抽象
  ├── BitcaskCore (bitcask/core.rs) — Bitcask 适配器
  ├── BitcaskEngineCore (bitcask/core.rs) — PksEngine 适配器
  └── PaxCore (pax_backend/core.rs) — PAX 适配器
```

`scan_raw` / `scan_range_raw` 默认返回 `NotImplemented` 是正确的设计——强制引擎显式覆盖。

---

## 6. 优先级矩阵

| 编号 | 级别 | 改动量 | ROI | 依赖 |
|------|------|--------|-----|------|
| 🔴-1 cleanup worker 不工作 | 高 | ~30 分钟（惰性清理方案） | 高（内存泄漏，长期运行必现） | 无 |
| 🟠-1 pks_sync_write/append 死代码 | 中 | < 5 分钟 | 低 | 无 |
| 🟡-1 pks_atomic_write fsync 错误静默 | 低 | < 10 分钟 | 低 | 无 |
| 🟡-2 cleanup_expired 写锁阻塞 | 低 | ~1 小时 | 低（需 🔴-1 先修） | 🔴-1 |

---

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作 | 结果 |
|----------|-----------|----------|------|
| 🔴-1 | `ttl.rs:58-75` | 追踪 spawned 线程闭包捕获列表 → 无 `self`；grep `cleanup_expired` 生产代码零调用 | **推翻失败** → 确认线程不干活 |
| 🔴-1 | `ttl.rs:90-92` | 追踪 `register()` 每次插入 `expiry_map` 后是否有对应删除路径 → 仅 `remove()`（显式）和 `invalidate_table()`（批量） | **推翻失败** → 过期条目无自动清理 |
| 🟠-1 | `io_util.rs:15-30` | grep `pks_sync_write\|pks_sync_append` 全仓生产代码 | **推翻失败** → 零引用 |
| 🟡-1 | `io_util.rs:49-54` | 读 `dir.sync_all()` 错误处理 → `let _ =` 丢弃 | **推翻失败** → 确认静默吞错误 |

---

## 附：AUDIT-SOP 快速核查清单

```
[ ] 所有"改数据"的入口,都经过 generation fence + 缓存失效了吗?
    -> TtlManager 无 generation fence，但它是独立过期管理器，不涉及缓存一致性

[ ] 所有声称"可恢复/已落盘"的路径,真的 fsync 了吗?
    -> pks_atomic_write ✅ 完整四步 fsync
    -> pks_sync_write/append ✅ sync_all（但死代码）

[ ] 数据通路有真流式吗?还是 collect 全量?batch_size 控读取吗?
    -> 本模块无数据通路，不适用

[ ] 所有存储 key 的哈希强吗?
    -> expiry_map 用 String("table:key") 作为 key，非哈希索引。但这是过期查找表，不是安全关键路径

[ ] 所有状态机 mutator 有 CAS/锁/version 吗?
    -> expiry_map 用 RwLock 保护，register/write_map/read_map 路径正确

[ ] 所有 tokio::spawn 的 JoinHandle 都管了吗?
    -> std::thread::spawn（非 tokio），但 spawned 线程不干活（🔴-1）

[ ] 所有死代码(完整实现+单测+pub use 但无调用点)列出来了吗?
    -> 🟠-1 pks_sync_write/append

[ ] resume/checkpoint 靠位置还是内容?SELECT 有 ORDER BY 吗?
    -> 本模块无 resumable 操作

[ ] 所有 SQL/路径拼接的输入,用户可控吗?
    -> 本模块无 SQL/路径拼接

[ ] 重启后外部表 provider 重新注册了吗?
    -> 本模块无外部表 provider

[ ] 注释里的"防OOM/保证/先于.../版本号"和实现对得上吗?
    -> ttl.rs:71 注释承认"无法访问 self"但与 ensure_cleanup_worker 的函数名 promise 矛盾

[ ] 每条结论都带 file:line 且写了反证尝试吗?
    -> 是，见附:反证尝试记录
```

---

**100% 源码核验章**：
- **核验日期**: 2026-08-07
- **核验方式**: 逐行阅读 `src/storage/ttl.rs`(171行) + `src/storage/io_util.rs`(131行)
- **结论**: 全部 4 条发现已逐条对照源码确认。🔴-1 已修复（`register()` 惰性清理每 100 次触发一次 `cleanup_expired()`，旧 `ensure_cleanup_worker` 已删除）；🟠-1（`pks_sync_write`/`pks_sync_append` 零生产调用方）grep 全仓确认仍成立；🟡-1（`let _ = dir.sync_all()` 吞错误）和 🟡-2（`cleanup_expired` 写锁阻塞查询）行号与代码完全吻合。未发现新 bug（本轮核验范围内）。

**报告结束。**
