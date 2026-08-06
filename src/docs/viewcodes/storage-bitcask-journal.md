# 审核报告：storage-bitcask-journal

- **审核日期**: 2026-08-07
- **审核范围**:
  - `src/storage/bitcask/journal/{mod,core,reader,types}.rs`
- **审核方法**: AUDIT-SOP grep 交叉验证 + 反证尝试

## 总览

| 等级 | 数量 | 说明 |
|------|------|------|
| 🔴   | 0    | — |
| 🟠   | 0    | — |
| 🟡   | 3    | 见下方详细说明 |

---

## 模块接线状态（grep 验证）

| 接线点 | 状态 | 生产调用方 |
|--------|------|------------|
| `Journal::swap_file` | ✅ wired | `bitcask/engine/mod.rs:340` / `bitcask/region/manager/ops.rs:126` |
| `Journal::recovery_scan` | ✅ wired | `bitcask/engine/mod.rs:269` / `bitcask/engine/open.rs:44` / `bitcask/region/manager/core.rs:126` / `bitcask/region/helpers.rs:172` / `bitcask/region/manager/ops.rs:86` |
| `Journal::sync` | ✅ wired | `bitcask/engine/mod.rs:247`(flush) / `bitcask/engine/mod.rs:267`(compact) / `bitcask/region/manager/ops.rs:94` |
| `Journal::append/append_batch` | ✅ wired | `bitcask/engine/` / `bitcask/region/` 写入路径 |
| `Journal::read_zero_copy/read_at` | ✅ wired | `bitcask/engine/` / `bitcask_backend/` 读取路径 |
| `Journal::ensure_mmap` | ✅ wired | `read_zero_copy` 慢路径 + `bitcask_backend/` 扫描路径 |

> **100% 源码核验订正**：原报告称 `sync` 和 `recovery_scan` 为"test-only"，实际 grep 全仓生产代码确认两者均有多个生产调用方（见上方表格）。原 🟡-1/🟡-2 结论事实错误，已删除。

---

## 🟡-1 `Journal::sync` 有生产调用方 — **原报告事实错误**

- **位置**: `src/storage/bitcask/journal/core.rs:372`
- **原报告声称**: `sync()` 全仓零生产引用点。
- **实际核查**: 生产调用方共 3 处：
  1. `bitcask/engine/mod.rs:247` — `self.regions.sync()?;`（在 `BitcaskEngine::flush()` 内）
  2. `bitcask/engine/mod.rs:267` — `self.regions.sync()?;`（在 `BitcaskEngine::compact()` 内）
  3. `bitcask/region/manager/ops.rs:94-96` — `RegionManager::sync()` 遍历所有 journal 调用 `journal.sync()?`
- **调用链**: `PksDb::flush()` → `BitcaskEngine::flush()` → `regions.sync()` → `journal.sync()`，是生产持久化路径。
- **结论**: 🟡-1 事实错误，应删除。

---

## 🟡-2 `Journal::recovery_scan` 有 5 个生产调用方 — **原报告事实错误**

- **位置**: `src/storage/bitcask/journal/reader.rs:137`
- **原报告声称**: `recovery_scan()` 全仓零生产引用点（仅测试）。
- **实际核查**: 生产调用方共 5 处：
  1. `bitcask/engine/mod.rs:269` — `self.regions.recovery_scan()?`（`compact()` 方法内）
  2. `bitcask/engine/open.rs:44` — `self.regions.recovery_scan()?`（`recover_runtime_state()` 启动恢复）
  3. `bitcask/region/manager/core.rs:126` — `journal.recovery_scan()`（`build_meta_from_journal()` 构建 RegionMeta）
  4. `bitcask/region/helpers.rs:172` — `journal.recovery_scan()`（region 重建辅助函数）
  5. `bitcask/region/manager/ops.rs:86` — `journal.recovery_scan()?`（`RegionManager::recovery_scan()` 委托）
- **结论**: 🟡-2 事实错误，应删除。

---

## 🟡-3 `swap_file` 旧文件句柄 `dummy` 未 fsync 即 rename

- **位置**: `src/storage/bitcask/journal/core.rs:416-430`
- **现状**:
  ```rust
  let dummy = OpenOptions::new()
      .read(true)
      .write(true)
      .create(true)
      .truncate(true)
      .open(self.path.with_extension("tmp_swap"))?;
  writer.file = dummy;
  writer.write_pos = 0;
  fs::rename(replacement_path, &self.path)?;
  ```
  旧文件句柄被 `dummy`（截断的 tmp_swap）替换，但旧文件本身未 fsync 其 metadata（如文件大小）。
  随后 `rename` 覆盖旧文件——若旧文件有 pending metadata 在 OS page cache，掉电后旧文件大小可能回退。
- **验证**: `swap_file` 仅在 compact 时调用（bitcask/engine/mod.rs:340 / region/manager/ops.rs:126），
  compact 前已 `sync()` 排空后台队列（core.rs:406-408），但 `sync()` 刷的是 `writer.file`（即 dummy），
  不是旧文件本身。
- **影响**: compact 后掉电，旧 journal 文件（已被 rename 覆盖）的 metadata 不一致可能导致
  恢复时读到截断/错误大小。
- **反证**: compact 前 `auto_flush`/`sync()` 已确保所有 pending chunk 通过旧句柄落盘；
  旧句柄被替换前未显式 fsync 旧文件 metadata。实际触发需旧文件有未 fsync 的 metadata 变更
  （如扩展大小），compact 前最后一次 `write_all` 已 `sync_data` 但未 `sync_all`（metadata）。
- **修复建议**: 替换句柄前对旧文件调用 `sync_all()`，或至少 `sync_data()` + `sync_all()` 确保
  metadata 与 data 一致。

---

## 其他观察

| 项目 | 位置 | 说明 |
|------|------|------|
| `JournalWriter::flush_interval_ms` | types.rs:49 | 字段声明但未使用（无定时 flush 逻辑） |
| `JournalWriter::last_flush` | types.rs:47 / core.rs:334 | 赋值但未读取（无定时 flush 逻辑） |
| `Journal::open_memory` | core.rs:117-130 | 用 `SystemTime::now().duration_since(UNIX_EPOCH)` 生成临时文件名，在嵌入式/无系统时间场景可能 panic |
| `AsyncIoWorker::io_loop` `Shutdown` 后 `sync_all` | core.rs:67-69 | 线程退出前最后一次 `sync_all` 确保 pending chunk 落盘，但 `Shutdown` 前未排空 pending Write（仅 `tx.send(Shutdown)` 不等待 ack） |

---

## 模块状态摘要

| 文件 | 结论 |
|------|------|
| `journal/mod.rs` | 薄封装，职责清晰 |
| `journal/types.rs` | `SyncPolicy` 4 变体完整；`JournalWriter` 字段齐备 |
| `journal/core.rs` | `append`/`append_batch`/`sync`/`swap_file` 完整；`flush_interval_ms`/`last_flush` 未使用 |
| `journal/reader.rs` | `read_zero_copy` 深度守卫完整；`recovery_scan` 有 5 个生产调用方（engine/region） |

---

**100% 源码核验章**：
- **核验日期**: 2026-08-07
- **核验方式**: 逐行阅读 `src/storage/bitcask/journal/{mod,core,reader,types}.rs` + grep 全仓 `sync`/`recovery_scan` 调用点
- **结论**: 原报告 🟡-1/🟡-2 事实错误（声称 sync/recovery_scan 无生产调用方，实际各有 3/5 处生产调用方）。🟡-3（swap_file 旧句柄未 fsync）行号与代码吻合，保留为唯一有效发现。模块接线状态表已更正。

**报告结束。**
