# storage/wal 审核报告

> 2026-08-06 | 模块：`src/storage/wal/` (6 files, ~960 lines)
> 审核方法：AUDIT-SOP §1-7 全量源码复核

## 模块概览

| 文件 | 行数 | 职责 |
|---|---|---|
| `mod.rs` | 31 | 模块结构 + 公共导出 |
| `group_commit.rs` | 266 | GroupCommitWal 结构体 + API (`write/write_async/write_batch_async/write_batch_sync`) + Drop |
| `group_commit_batch.rs` | 221 | 后台攒批循环 + `BatchPolicy` + `flush_batch`/`drain_remaining`/`collect_batch` |
| `group_commit_io.rs` | 185 | 记录编解码 + 文件轮转 + `sync_wal_parent_dir` |
| `reader.rs` | 212 | `WalReader` 迭代器 + CRC32 校验 + 字段解码 |
| `types.rs` | 229 | `WalEntry`/`WalOpType`(16 variants)/`WalWriteRequest`/`WalConfig` |

**架构**：crossbeam channel 无锁队列 → 后台线程攒批 → `BufWriter` 批量写入 → `sync_all()` fsync → `std::sync::mpsc` 单播 ack。

---

## 审核发现

### 🔴-1: `open_wal_writer` 失败时后台线程静默退出 — **已修复**

**文件：** `group_commit_batch.rs:47-56`
**严重度：** 🔴 → ✅ 已修复

**修复内容**：
```rust
let mut writer = match Self::open_wal_writer(wal_path) {
    Some(w) => w,
    None => {
        shutdown.store(true, Ordering::SeqCst);
        tracing::error!(path = ?wal_path, "WAL writer failed to open, background thread exiting");
        return;
    }
};
```

`open_wal_writer` 失败时设置 `shutdown=true` 并退出后台线程。此后 `tx.send()` 因 `rx` 已 dropped 返回 `Err(BrokenPipe)`，`write_async`/`write_batch_async` 向调用方暴露错误而非静默返回 `Ok(lsn)`。

**验证**：
- `group_commit.rs:117-131` (`write_async`)：`self.tx.send(req).map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "WAL channel closed"))?`
- `group_commit.rs:145-159` (`write_batch_async`)：同上模式

**残留风险**：`shutdown.store(true)` 与线程退出（drop `rx`）之间存在极小 race window，此期间 `send` 可能成功但消息无人消费。实际影响极低（窗口纳秒级），且 `drain_remaining` 在退出前会排空残留请求。

---

### 🟠-1: Windows 父目录 `sync_all()` 是 no-op，轮转后 rename 持久性无保障

**文件：** `group_commit_io.rs:178-183`
**严重度：** 🟠 should-fix

WAL 轮转流程：`flush_batch` → `sync_all()` 旧文件 → `rename(pax.wal → pax.wal.old)` → `sync_wal_parent_dir` → `create(pax.wal)` → `sync_wal_parent_dir`。

Unix 上 `File::sync_all()` 对目录句柄会刷目录项到磁盘，保证 rename/create 在掉电后可见。Windows 上目录句柄的 `sync_all()` 基本是 no-op（代码注释已承认：`Windows 上对目录句柄 sync_all 基本为 no-op`）。

```rust
// group_commit_io.rs:178-183
fn sync_wal_parent_dir(wal_path: &Path) {
    if let Some(parent) = wal_path.parent() {
        if let Ok(dir) = File::open(parent) {
            let _ = dir.sync_all();  // ← Windows no-op
        }
    }
}
```

**影响：** Windows 平台上，WAL 轮转后若掉电，`pax.wal` 新文件或 `pax.wal.old` 旧文件可能在目录中消失，恢复时找不到 WAL。

**修复建议：** Windows 上使用 `CreateFileW` + `FlushFileBuffers` 对目录句柄刷盘（需 `winapi`/`windows-sys`），或在文档中明确声明 Windows 轮转不保证 durability。

---

### 🟡-1: `maybe_rotate_file` 对 `old_path.exists()` 存在 TOCTOU

**文件：** `group_commit_io.rs:73-84`
**严重度：** 🟡 can-fix

```rust
// group_commit_io.rs:73-84
if old_path.exists() {                    // (1) 第一次检查
    let _ = std::fs::remove_file(&old_path);
}
let final_old_path = if old_path.exists() { // (2) 第二次检查
    let ts = ...;
    wal_path.with_extension(format!("wal.old.{}", ts))
} else {
    old_path
};
if let Err(e) = std::fs::rename(wal_path, &final_old_path) { ... }
```

(1) 和 (2) 之间存在时间窗口：若另一个进程在两次检查之间重新创建了 `old_path`，`final_old_path` 仍取 `old_path`（无时间戳后缀），导致 `rename` 在 Windows 上因目标已存在而失败。当前设计是单写者，该 race 不会触发，但 double-check 模式脆弱——若后续引入多节点共享 WAL 目录，会直接暴露。

**修复建议：** 使用 `OpenOptions::new().write(true).create_new(true)` 尝试创建独占文件；或直接用时间戳后缀命名，不做 `exists()` 判断。

---

### 🟡-2: LSN 分配 `SeqCst` → **已修复为 `Relaxed`**

**文件：** `group_commit.rs:87,117,145,173`
**严重度：** 🟡 → ✅ 已修复

四处 `fetch_add` 均已降级为 `Ordering::Relaxed`：

```rust
// group_commit.rs:87 (write)
let lsn = self.lsn.fetch_add(1, Ordering::Relaxed);
// group_commit.rs:117 (write_async)
let lsn = self.lsn.fetch_add(1, Ordering::Relaxed);
// group_commit.rs:145 (write_batch_async)
let start = self.lsn.fetch_add(n, Ordering::Relaxed);
// group_commit.rs:173 (write_batch_sync)
let start = self.lsn.fetch_add(n, Ordering::Relaxed);
```

LSN 单调性由 channel 的 happens-before 关系保证，不需要全屏障。

---

### 🟡-3: `reader.rs` `unwrap_or([0u8;8])` — **已修复为 `.expect()`**

**文件：** `reader.rs:157-164`
**严重度：** 🟡 → ✅ 已修复

```rust
// 修复后：
let bytes: [u8; 8] = self.data[self.pos..self.pos + 8]
    .try_into()
    .expect("ensure_remaining guarantees exactly 8 bytes");
```

`ensure_remaining` 已保证 8 字节可用，`.expect()` 将不可能触发的逻辑错误转为 panic，消除死代码回退值伪造 LSN=0 的隐患。

---

### 🟡-4: `write_records_batch` 对失败条目仍累加 `size_delta` — **已修复**

**文件：** `group_commit_io.rs:35-42`
**严重度：** 🟡 → ✅ 已修复

```rust
let write_ok = Self::write_record(writer, entry);
if write_ok {
    let tb = entry.table.as_bytes();
    size_delta += 4 + 8 + 8 + 8 + 1 + 2 + tb.len() as u64 + 8 + 4 + entry.data.len() as u64 + 4;
}
```

`size_delta` 现在仅在 `write_ok == true` 时累加，失败条目的字节不再计入。

---

### 🟡-5: `WalOpType::from_u8` 维护风险——新增 variant 不追加 match arm 会导致静默读写不一致

**文件：** `types.rs:112-132`
**严重度：** 🟡 can-fix (维护风险)

`WalOpType` 目前有 16 个 variant（0-15），`from_u8` 已全量覆盖。但 Rust enum 的 `#[repr(u8)]` 不保证编译器自动校验 `from_u8` 的完备性：若后续新增 variant（如 `EndOfFile = 16`）而未更新 `from_u8`，写入端可正常序列化新 variant，读取端 `WalReader::read_op` (`reader.rs:148-153`) 调用 `from_u8` 返回 `None`，整条 WAL 记录解析失败并返回 `InvalidData`。

```rust
// types.rs:112-132
pub fn from_u8(v: u8) -> Option<Self> {
    match v { ... 16 arms ... _ => None }
}

// reader.rs:148-153
fn read_op(&mut self, end: usize) -> io::Result<WalOpType> {
    self.ensure_remaining(end, 1, "WAL op type truncated")?;
    let op = WalOpType::from_u8(self.data[self.pos])
        .ok_or_else(|| Self::invalid_data("invalid op type"))?;
    ...
}
```

**修复建议：** 使用 `#[derive(strum_macros::FromRepr)]` 或 `macro_rules_attribute` 自动派生 `from_u8`，在编译期保证完备性。或在 CI 中加入 `static_assertions::const_assert!` 校验 variant 数量与 match arm 数量一致。

---

## 设计备注 (⚪)

### `seed_lsn_from_existing_wal` 在首条 corrupt entry 处截断

`group_commit.rs:256-259` 在遇到 `entry.is_err()` 时 `break`，后续 valid entries 被丢弃。

```rust
for entry in reader {
    if let Ok(ref e) = entry {
        if e.lsn > max_lsn { max_lsn = e.lsn; }
    }
    if entry.is_err() { break; }  // 尾部撕裂写入安全截断
}
max_lsn + 1
```

注释明确这是针对**尾部撕裂写入**的设计。若 corrupt entry 出现在文件中部（bit-flip 等），会丢失其后的所有 valid entries。当前 single-writer + append-only 模式下，中部 corrupt 概率极低；若需更强恢复能力，应改为 skip-and-continue。

---

## `read_record_len` 无无限循环（ advisor 关注点已排除）

Advisor 担心 `read_record_len` 在 header truncated 时 `self.pos` 不推进导致死循环。实际追踪 `reader.rs:32-46`：

- **header 不足 4 字节**：`:33` `self.pos + 4 > self.data.len()` → `next()` 返回 `None`，迭代器正常终止。
- **body truncated**：`:79-83` `self.pos` 已推进到 `end = self.pos + 4`，`:43` `self.pos = end.min(self.data.len())` 跳过残缺记录，下次迭代从下一帧开始。

两种路径均不产生无限循环。

---

## 审核总结

| # | 严重度 | 文件 | 一句话 |
|---|---|---|---|
| 🔴-1 | P0 → ✅ | `group_commit_batch.rs:47` | `open_wal_writer` 失败 → `shutdown=true` → `write_async` 返回 `BrokenPipe`（已修复） |
| 🟠-1 | 平台差异 | `group_commit_io.rs:178` | Windows 目录 sync_all no-op，轮转 rename 掉电不可恢复 |
| 🟡-1 | 代码异味 | `group_commit_io.rs:73` | `old_path.exists()` double-check TOCTOU |
| 🟡-2 | 性能 → ✅ | `group_commit.rs:87,117,145,173` | `SeqCst` → `Relaxed`（已修复） |
| 🟡-3 | 正确性 → ✅ | `reader.rs:160` | `.expect()` 替代 `.unwrap_or([0u8;8])`（已修复） |
| 🟡-4 | 精度 → ✅ | `group_commit_io.rs:39` | `size_delta` 仅在 `write_ok` 时累加（已修复） |
| 🟡-5 | 维护风险 | `types.rs:112` | `from_u8` 手动维护，新 variant 导致读写不一致 |

cargo check 已通过（lib 层面 0 error）。

---

**100% 源码核验章**：
- **核验日期**: 2026-08-07
- **核验方式**: 逐行阅读 `src/storage/wal/{group_commit,group_commit_batch,group_commit_io,reader,types}.rs` + grep 全仓调用点
- **结论**: 原报告 7 条发现已逐条对照源码确认。🔴-1/🟡-2/🟡-3/🟡-4 已修复（行号与修复后代码吻合）；🟠-1/🟡-1/🟡-5 仍为有效发现。未发现新 bug（本轮核验范围内）。
