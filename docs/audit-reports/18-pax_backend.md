# 审计报告 18 — pax_backend + pax_compress + pax_incremental（列式 PAX 存储）

**范围**：`src/storage/pax_backend/`（21 文件）+ `pax_compress/`（4 文件）+ `pax_incremental/`（6 文件），共 31 文件 ~7000 行。
**基线**：master @ 14e094de。
**审查方法**：子代理逐行全读 + 主代理亲自核验全部 🔴。

文件清单（全部已读）：见子代理报告；关键文件：`mod.rs`、`backend_impl.rs`、`backend_helpers.rs`、`pax_table_write.rs`、`pax_table_tiered.rs`、`utils/{pax_io,pax_io_table,pax_io_read,pax_io_column}.rs`、`zone_map.rs`、`sharded_key_index.rs`；`pax_compress/{compress,codec,types}.rs`；`pax_incremental/{incremental_checkpoint,delta,double_buffer,block_dirty_map}.rs`。

---

## 保留勿动（已验证正确）

| 项 | 位置 | 说明 |
|---|---|---|
| WAL 先写后改 | `backend_impl.rs:175,187,270,294,322,342` | 所有变更先 wal_append 再改内存，顺序正确 |
| bulk_insert 批量同步 | `backend_helpers.rs:492,581` | wal_append_batch + wal_sync 先于 register_blocks_batch |
| 解码长度校验 | `pax_io_column.rs:61-67` | MAX_COL_DATA=1<<20；`pax_io_column.rs:89-98,116-123` raw_size≤256MiB |
| LZ4 安全 | `pax_io_column.rs:104` | lz4_flex::decompress(compressed, raw_size)，raw_size 有上界 |
| zstd zip-bomb 防御 | `pax_compress/compress.rs:57-82` | decompress_column_with_limit 校验 original_size≤MAX_DECOMPRESS_SIZE(256MiB) 后再解压 |
| SIMD unsafe 健全 | `block.rs:929-984` | AVX2 运行时检测 + `i+4<=len` 守卫 |
| commit snapshot 有界 | `backend_helpers.rs:91` | MAX_TXN_SNAPSHOTS=100000 |
| checkpoint 委托后台 | `manager.rs:255-271` | 旧的主线程 rename bug 已修复 |

---

## 🔴-1 — .pax 检查点文件不 fsync，崩溃后撕裂 .pax + WAL 已轮转 = 数据丢失

**位置**：`pax_backend/utils/pax_io.rs:106-117` `flush_table_to_file_with`

```rust
let file = File::create(path)?;
let mut w = BufWriter::new(file);
write_header(&mut w, ...)?;
write_field_names(&mut w, ...)?;
for block in &table.blocks { write_pax_block_with(&mut w, block, algo)?; }
w.flush()?;    // ← 仅刷新 BufWriter 内部缓冲到 File handle，不 sync_data/sync_all
Ok(())
```

grep 全 pax_backend/pax_compress/pax_incremental：`sync_all`/`sync_data`/`fsync`/`fdatasync` **零命中**（仅注释中出现）。

**缺陷链**（与 17-wal 🔴-2 是兄弟 bug）：
1. `save`（mod.rs:414）/ `save_incremental`（mod.rs:324）调用 `flush_table_to_file` → `.pax` 仅写入 OS 页缓存。
2. 然后 `mod.rs:422`/`:350` 调用 `self.wal.checkpoint()` → WAL 被 fsync 并轮转（rename 为 .wal.old）。
3. 崩溃发生在步骤 1（页缓存未落盘）和步骤 2 完成之间。
4. 重启时 `open_path` → `load_table_from_file` 读取**撕裂的 .pax**，而 WAL 已轮转不再重放（17-wal 🔴-1 wal_replay 只读 pax.wal）。
5. → **检查点数据丢失 / 列式文件损坏**。

`.pax_delta` 文件同样无 fsync（`incremental_checkpoint.rs:144-156` `write_delta`）。

**修复**：`w.flush()?` 后加 `w.get_ref().sync_all()?`，rename 前加父目录 fsync。必须在 `wal.checkpoint()` **之前**完成。

| 反证尝试 | 结论 |
|---|---|
| BufWriter flush 后 drop 会关闭文件，OS 会自动刷盘 | close/drop 不保证 fsync；POSIX 不要求 close 前数据落盘。内核可在任意时间回收页缓存写回 |
| WAL 重放会补上丢失的数据 | WAL 已被 checkpoint 轮转走（步骤 2），重启时 wal_replay 只读 pax.wal，不读 .wal.old（17-wal 🟠-1）|
| 崩溃窗口极小 | 数据库的耐久性保证不能用窗口大小论证。这是 checkpoint 的核心正确性要求 |

**无法反证**。这是第 8 个 fsync 盲区实例。

---

## 🔴-2 — .pax_delta 增量检查点文件写入但恢复时从不应用 → 首次重启即永久丢失增量数据

**位置**：
- 写入：`mod.rs:330-346` `save_incremental` 调用 `write_delta`（incremental_checkpoint.rs:144-156）
- 应该读取但**从不调用**：`incremental_checkpoint.rs:213` `read_delta`、`:122` `has_delta_file`

**证据**：grep 全树 `read_delta` / `has_delta_file` —— **仅定义处，零生产调用方**。`open_path`（mod.rs:484-585）、`load_table_from_file`（pax_io_table.rs:14-53）、`StorageBackend::open`（backend_impl.rs:21-95）**从不调用** read_delta/has_delta_file。grep `pax_delta` / `delta_file` 在 mod.rs 中**零命中**。

**缺陷链**：
1. `save_incremental` 写 `.pax_delta`（含脏块），不重写 `.pax`（mod.rs:330-346）。
2. `wal.checkpoint()` 轮转 WAL。
3. 重启时 `open_path` 只加载 `.pax`（**过时**，缺少脏块），重放 WAL（已轮转/为空）。
4. → 增量保存的脏块**永久丢失**。模块自身文档（pax_incremental/mod.rs:8-9）承诺 "block_dirty → 只写脏块到 .pax_delta"，但**读回半截功能未实现在生产路径**。

`read_delta` 是伪装成活代码的死代码——它的存在让 🔴-2 的 bug 不可见，直到崩溃发生。

| 反证尝试 | 结论 |
|---|---|
| 也许 open_path 有其他路径加载 delta | grep `pax_delta`/`delta_file`/`read_delta`/`has_delta_file` 在 mod.rs / backend_impl.rs / pax_io_table.rs 中零命中。生产不读 delta |
| 增量检查点未在生产中使用 | `save_incremental`（mod.rs:291）是 pub 方法，被 backend_impl.rs 的 checkpoint 路径调用（需确认确切条件，但代码路径存在） |

**无法反证**。

---

## 🔴-3 — read_delta_blocks 无界 with_capacity + payload_len==0 传整个文件尾给回调

**位置**：`pax_incremental/incremental_checkpoint.rs:254,284-287`

```rust
let mut blocks = Vec::with_capacity(header.num_dirty_blocks as usize);  // :254  u32 无上界 → 最多 4GiB 预留
// ...
} else {
    let consumed = read_block_fn(block_idx, &data[pos..])?;  // :285  payload_len==0 时传整个文件尾
    pos += consumed;
}
```

**缺陷**：`num_dirty_blocks` 是攻击者可控的 u32（4 字节），无上界校验。`Vec::with_capacity(4_000_000_000)` → OOM。`payload_len == 0` 时回调收到 `&data[pos..]`（从当前位置到 EOF），信任回调返回的 consumed 前进。

当前 read_delta 是死代码（🔴-2），所以这个 bug 暂不可达。**但一旦修复 🔴-2（接通 delta 重放），这成为活的对不可信 .pax_delta 文件的攻击面**。

| 反证尝试 | 结论 |
|---|---|
| read_delta 当前是死代码，不可达 | 正确——但它是 🔴-2 修复的前置依赖。两个 🔴 必须一起修 |
| .pax_delta 是自写文件，不受攻击 | 文件系统损坏/磁盘错误/运维误操作均可产生畸形文件。数据库恢复路径必须防御性 |

---

## 🟠 级

| ID | 位置 | 说明 |
|---|---|---|
| 🟠-1 | `pax_io_read.rs:21,54` | `row_count`（u32）无上界校验即 `Vec::with_capacity(row_count)`（:54）和 `row_count*8`（:50）。畸形 .pax 块头宣称 row_count=4_000_000_000 → ~32GiB 分配 / OOM。应加 MAX_ROWS 上界（对标 MAX_COL_DATA=1<<20）。 |
| 🟠-2 | `pax_table_write.rs:456-460` | U64→I64 静默截断（`u64 as i64` 损失高位），对异构列 `[I64(1), U64(u64::MAX)]` 静默存为 -1。非 panic 但数据损坏。 |
| 🟠-3 | `pax_table_write.rs:134,150` | Str→I64/F64 强转用 `parse().unwrap_or(0)` —— 不可解析的字符串静默变 0。 |
| 🟠-4 | `incremental_checkpoint.rs:169-198`、`pax_io.rs:129-165` | `usize as u32` 静默截断（num_blocks/num_columns/block_size/row_count/data_count）。超 4G 时头损坏，读取时静默提前停止。 |
| 🟠-5 | `pax_compress/compress.rs:61` | max_decompress_size 只限字节流，不限结果 `Vec<ColumnValue>` 基数。每个 ColumnValue 是重枚举 → 反序列化 Vec 可远超 256MiB。 |
| 🟠-6 | `pax_table_write.rs:708,777,805,862,921,951` | `unreachable!()` 在快速路径中。当前由 `all_fixed_type` 标志守卫（逻辑不可达），但标志与 match 臂独立维护——未来重构破坏不变量即瞬间 panic。脆弱。 |

---

## 🟡 级

| ID | 位置 | 说明 |
|---|---|---|
| 🟡-1 | `backend_helpers.rs:416-421` | `fallback_keys.contains(&r.key)` 在 filter().map() 内对 Vec<i64> 做 O(n) → O(n·m)。仅 fallback 路径，但该路径增长则二次方。 |
| 🟡-2 | `zone_map.rs:17,27` | `compute_zone_map` 每元素 `format!("{:?}", v)` 分配字符串 + HashSet insert。rotate 热路径重分配。 |
| 🟡-3 | `pax_blocks.rs:193-209` | `rotate_from_rows` 嵌套 `for col { for row }` + HashMap lookup per cell → O(rows·cols) with hash per cell。仅 JSON 路径。 |
| 🟡-4 | `mod.rs:362-371` `promote_warm_blocks` | 持 per-table Mutex 期间调 `ensure_block_hot` → 可能触发磁盘 I/O → 阻塞该表所有读写。锁内 I/O。 |
| 🟡-5 | `backend_impl.rs:446-449` | commit 两次获取 `transactions.write()`（get + remove），中间窗口允许同 txn_id 的并发 commit/rollback 竞争。 |

---

## ⚪ 级（死代码）

| ID | 位置 | 说明 |
|---|---|---|
| ⚪-1 | `incremental_checkpoint.rs:213` `read_delta`、`:122` `has_delta_file` | **零生产调用方**——🔴-2 的根源。接通或删除。 |
| ⚪-2 | `pax_incremental/double_buffer.rs` 整个 `DoubleBuffer<T>` | 仅测试引用。PaxTable 不持有它。文档承诺的"读见一致检查点快照"基础设施是死的。 |
| ⚪-3 | `pax_incremental/delta.rs` `BitPatch` | diff/apply 无生产调用方。 |
| ⚪-4 | `pax_table_write.rs:87` `build_block_only` | pub，仅 bench 调用。 |

---

## 系统性观察

1. **fsync 盲区第 8 例**（🔴-1）。`.pax` 不 fsync + WAL 已轮转 = checkpoint 数据丢失。与 16-bitcask_backend 🔴-1、17-wal 🔴-2 同源。pax 的 checkpoint 路径是 **"先写数据文件（不 fsync）→ 再轮转 WAL"**，恰好把 WAL 的耐久性和数据文件的不可靠性叠加到最坏组合。见 [[security-hardening-20260802]]。

2. **"写了不读"模式**（🔴-2）：`save_incremental` 写 `.pax_delta` 但恢复不读。与 17-wal 的 ARIES 死代码（写了 Begin/Commit/Abort 但恢复不过滤）同类——**持久化了状态但不消费它**，给人"已保护"的错觉。

3. **`unreachable!()` 密集**（🟠-6）：6 处 unreachable! 依赖 `all_fixed_type` 标志与 match 臂的同步。与 15-bitcask-core 的"守卫只加一半"同类——不变量维护脆弱。

4. **异构列静默损坏**（🟠-2/🟠-3）：U64→I64 截断、Str→0。列式存储的类型推断从**首行非空值**决定列类型（pax_table_write.rs:321-331），后续行类型不一致时静默损坏而非报错。

---

## 优先级矩阵

| 优先级 | ID | 问题 | 修复成本 |
|---|---|---|---|
| P0 必修 | 🔴-1 | .pax/.pax_delta 不 fsync | 低（flush 后加 sync_all + dir sync） |
| P0 必修 | 🔴-2 | .pax_delta 写了不读 | 中（open_path 加 read_delta 回放）或低（删除增量功能） |
| P0 必修 | 🔴-3 | read_delta_blocks 无界 + payload_len==0 | 低（加 num_dirty_blocks 上界 + payload_len>0 校验） |
| P1 应修 | 🟠-1 | row_count 无上界 OOM | 极低（加 MAX_ROWS） |
| P2 可修 | 🟠-2~6 | 类型截断/unreachable/压缩基数 | 各自低-中 |
| P3 宜修 | 🟡-1~5 | 性能/锁竞争 | 各自低 |
| 清理 | ⚪-1~4 | 删死代码或接通 | 低 |

---

## 反证尝试记录

- 🔴-1：3 条反证全失败。close/drop 不 fsync；WAL 已轮转不可补；耐久性非概率论。
- 🔴-2：2 条反证全失败。grep 确认 read_delta/has_delta_file/pax_delta 在恢复路径零命中。
- 🔴-3：2 条反证均指向"与 🔴-2 一起修"而非"不存在"。

---

## 验证门

- [x] 全部 🔴 的 file:line 已亲自 Read 核验（pax_io.rs:106-117、incremental_checkpoint.rs:213/254/284、pax_table_tiered.rs:102-109）
- [x] read_delta/has_delta_file 死代码用 grep 全树确认零生产调用
- [x] 反证表无空行
- [x] unsafe 全部健全（AVX2 运行时门控 + 边界守卫；get_unchecked 密度高但有运行时 col_idx<len 守卫）

---

## 2026-08-05 复核

| ID | 原定级 | 复核状态 | 证据（当前 file:line） |
|----|--------|----------|------------------------|
| 🔴-1 .pax 不 fsync | 🔴 | **已修复** | `pax_io.rs:116-122` `w.flush()?` 后 `w.get_ref().sync_all()?` + `sync_parent_dir(path)` |
| 🔴-2 .pax_delta 写了不读 | 🔴 | **已修复** | `mod.rs:790-794` `apply_incremental_delta` 在 open_path 中调用；`:894` 调 `incremental.read_delta(...)` |
| 🔴-3 read_delta_blocks 无界 + payload_len==0 | 🔴 | **已修复** | `incremental_checkpoint.rs:268-275` `MAX_DIRTY_BLOCKS=1<<20`；`:295-300` `payload_len==0` 返回 Err |
| 🟠-1 row_count 无上界 | 🟠 | **已修复** | `pax_io_read.rs:20-30` `MAX_ROWS=1<<20` 超限返回 Err |

**结论**：本报告全部 4 条已修复。修复提交 `b78f59c7` / `97a33fc7` / `3e21add0` / `46164344`。
