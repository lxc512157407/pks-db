# 审计报告 16 — bitcask_backend（KV→行 适配层）

**范围**：`src/storage/bitcask_backend/` 全部 21 个生产文件，3480 行。
**基线**：master @ 14e094de。
**审查方法**：子代理逐行全读 + 主代理亲自核验全部 🔴/🟠（file:line + 精确符号名）。

文件清单（全部已读）：
```
backend_helpers.rs, backend_impl.rs, delete.rs, get.rs, insert.rs, mod.rs, open.rs,
scan/{basic_scan,filtered_scan,range_scan,mod}.rs, secure.rs,
serialize/{fast_scan,field_match,mod,row_codec(types),types}.rs,
txn_journal.rs, update.rs, update_helpers.rs, utils.rs
```

---

## 保留勿动（已验证正确）

| 项 | 位置 | 说明 |
|---|---|---|
| 解码路径长度校验 | `types.rs:55-61,68-78,88-99,135-145,187-198` | `MAX_FIELDS=1<<20` + 容量上界防 OOM；所有 u16/u32 长度字段先校验再切片 |
| create_table TOCTOU 修复 | `backend_impl.rs:29-37` | 已用写锁闭环 |
| key_locks 固定分片 | `open.rs:71` | `1<<16` 固定表，避免旧的 per-key 无界增长 |
| serialize_row_v2 64 字段限制 | `row_codec.rs:70` | 写入端拒绝 >64 字段 |
| 错误行不污染存储 | `get.rs:32`, `basic_scan.rs:36-38` | 解码失败返回 None，engine 原值不被触碰 |
| 无 unsafe | 全模块 | `grep unsafe` = 0 命中 |
| 无生产可达 panic | 全模块 | 所有 `unwrap`/`expect`/`[0]` 均在 `#[cfg(test)]` 内或前置长度检查 |

---

## 🔴-1 — txn_journal 持久化无 fsync，崩溃恢复的原子性/持久性保证被架空

**位置**：`txn_journal.rs:229-237` `TxnJournal::persist()`

```rust
fn persist(&self) -> std::io::Result<()> {
    let tmp = self.path.with_extension("dat.tmp");
    let content = serde_json::to_string(&self.records)?;   // 全量序列化
    std::fs::write(&tmp, content)?;                         // ← 仅写入 OS 页缓存
    std::fs::rename(&tmp, &self.path)                       // ← 原子换名，但数据可能未落盘
}
```

**缺陷链**：
1. `std::fs::write` → `File::write_all` + `flush`。对裸 `File`，`flush` 是空操作，不调用 `sync_data`/`sync_all`。
2. `std::fs::rename` 在 POSIX 上原子（不撕裂），但 **rename 的原子性 ≠ 数据的持久性**。tmp 文件的数据字节可能仍在页缓存中未刷盘。
3. 无父目录 fsync：rename 的目录项更新也未持久化。

**正确模式**：`File::create(tmp)` → `write_all` → `sync_all()`(tmp) → drop → `rename` → `open(parent).sync_all()`。

**崩溃后果**（两种均真实）：
- **幻影行存活**：`append_undo` 的 rename 在缓存中完成，但对应 `engine.insert` 的数据被引擎自己的 flush 路径刷盘。崩溃后 journal 丢失/为空 → `recover_pending_txns` 看不到 undo → 未提交的行持久存活（违反原子性）。
- **已提交数据被回滚**（更严重）：`commit_impl` 先 `engine.flush()` 再 `mark_committed`（删除 txn 记录）再 `persist()`。若最终 `persist()` 未持久化但引擎数据已落盘，重启后 journal 仍显示该 txn 为 `Active` 且带 undo 记录。`recover_pending_txns`（`crash_recovery.rs:81-160`）会对**已提交**的数据重放 undo → 删除已提交的插入或恢复为旧值。**已提交工作丢失**——与设计的保证完全相反。

| 反证尝试 | 结论 |
|---|---|
| rename 是原子的，不会撕裂文件 | 原子性仅保证文件名指向新或旧，**不保证新文件的字节已落盘**。POSIX rename(2) 手册明确未同步文件数据 |
| engine.flush() 会 fsync 实际数据，journal 丢了也能从引擎恢复 | 引擎恢复看到的是最终字节，但**不知道哪些是未提交的**。journal 是唯一记录 undo/commit 状态的地方；丢了 journal 就丢了事务边界 |
| Windows 上 fsync 语义不同 | Windows 上 `File::sync_all` → `FlushFileBuffers`，语义更明确；但当前代码**两个平台都没调** |
| 事务是低频/短窗口，崩溃概率低 | 数据库的崩溃恢复保证是 **"即使崩溃也不丢已提交数据"**，不能用概率论回避 |

**无法反证**。此为第 6 个 fsync 盲区实例（前 5 个：txn_journal 🔴 in 05 / CommitLog 🟠 / entity_persist 🟠 / config save 🟠 / journal swap_file 🟡），是仓库级系统性缺陷。

---

## 🟠-1 — V2 bitmap 移位越界：debug panic / release 静默读错 bit

**位置**：
- `serialize/field_match.rs:54` — `if (bitmap >> field_idx) & 1 == 0`
- `serialize/field_match.rs:58-59` — `for i in 0..field_idx { if (bitmap >> i) & 1 == 1 }`
- `serialize/fast_scan.rs:164-165` — `fast_scan_values_v2_projected` 内 `for i in 0..num_fields { if (bitmap >> i) & 1 == 1 }`

**根因**：`field_idx` 来自 `shared_fn.iter().position(...)`（field_match.rs:50）或 `full_fn.len()`（fast_scan.rs:155），**均无 `< 64` 检查**。当表 schema 演化到 >64 字段、且磁盘上仍有旧 V2 行时，触发该路径。

**铁证**：同一文件的姊妹函数 `fast_scan.rs:51` **正确加了守卫**：
```rust
// V2 bitmap 是 u64，最多 64 位。i >= 64 时无法表达，字段按 Null 处理。
// 这同时防御畸形/恶意数据：旧实现对 i>=64 执行 (bitmap >> i) 会
// debug panic / release 读错 bit，构成 DoS 与数据损坏风险。
let present = i < 64 && (bitmap >> i) & 1 == 1;
```
注释证明作者**知道这个危险**，但 field_match.rs 和 fast_scan.rs:164 的三处遗漏了。

**后果**：
- debug 构建：`bitmap >> 64` → panic（DoS）
- release 构建：移位量被掩码为 `n % 64` → 高位字段静默读到 bit 0 → **过滤结果错误 / 投影值错位**（数据损坏）

| 反证尝试 | 结论 |
|---|---|
| 写入端 row_codec.rs:70 拒绝 >64 字段的 V2 行 | 当前 schema ≤64 时不触发。但 V2 行**可能由旧版本写入并留在磁盘上**，schema 后续演化到 >64 字段后读取旧行即触发 |
| 代码路径不可达（filtered_scan 已死代码） | `fast_scan_values_v2_projected`（fast_scan.rs:164）在生产路径 `basic_scan` 中被调用；field_match.rs 的 `raw_field_matches_binary_opt` 被 `filtered_scan` 调用。路径可达 |
| 运行时 schema 演化不常见 | 数据湖产品宽表 >64 列是现实场景（特征存储、宽事实表）；不能用"不常见"回避正确性 |

**无法反证**。修复：三处补 `i < 64` 守卫，镜像 fast_scan.rs:51 的写法。

---

## 🟠-2 — V3 格式无类型标签，运行时类型与 schema 类型不一致时静默损坏

**位置**：`row_codec.rs:111-140`（V3 写） vs `fast_scan.rs:67-140`（V3 读）

**缺陷**：V3 写入端按运行时 `CompactValue` 类型落字节；读取端按 `entity_graph` 的 `FieldType` 解读字节。两者**无任何交叉校验**。V3 不含 per-value 类型标签（V2 有）。

若某个值以与当前 schema 不一致的类型存入（NULL 后重设、schema 迁移、JSON 值强转进数值字段），读取端会按错误类型解读字节——例如把 8 字节字符串当 `i64` 读。bitmap presence mask 一致，但字节语义错位 → **不可恢复的静默损坏**。

| 反证尝试 | 结论 |
|---|---|
| 写入端总是按 schema 序列化，不会类型不一致 | `update_with_txn_impl`（update.rs:68-70）用 `CompactValue::from_json_value(v)` 构造，若 v 是 JSON number 而 schema 是 string（或反之），CompactValue 类型与 schema 类型即不一致。代码无校验 |
| V3 在生产中不使用 | `serialize_row_for_table` 在满足条件时选择 V3（需核实确切条件，但 fast_scan_values_v3 被 doc(hidden) pub 导出且被 basic_scan 调用）|

**修复**：V3 序列化前增加 `CompactValue↔FieldType` 兼容性检查；或弃用 V3 改用带标签的 V2。

---

## 🟠-3 — 非原子更新路径无 per-key 锁，并发更新同一 key 丢更新

**位置**：`update.rs:27-85` `update_with_txn_impl`、`update.rs:204-242` `update_binary_with_txn_impl`

**缺陷**：两条路径执行 read-modify-write（`engine.get` → save_to_snapshot → 反序列化 → 改 → `engine.insert`），**无 per-(table,key) 锁**。而原子路径 `update_atomic_with_txn_impl`（`update.rs:269-272`）**正确持有分片锁**。锁修复只覆盖了原子路径。

**丢更新场景**：事务 T1、T2 并发更新同一 key：
1. T1 读到 old_v，保存 undo=old_v
2. T2 读到 old_v（T1 尚未写回），保存 undo=old_v
3. T1 写回 new_v1
4. T2 写回 new_v2（覆盖 new_v1）
5. T1 提交；T2 回滚 → T2 的 undo 恢复为 old_v → **T1 的 new_v1 丢失**

每个写者保存的"旧值"可能是另一个事务的**未提交值**，回滚恢复到错误版本。

| 反证尝试 | 结论 |
|---|---|
| engine.insert 单 key 写入是原子的，不会撕裂 | 单次写入原子，但 **read-modify-write 三步不原子**。丢更新发生在两步之间，非撕裂 |
| 上层有表级锁串行化所有更新 | `ensure_namespace` 只做 namespace 检查，无表锁；`key_locks`（open.rs:71）只在 `update_atomic_with_txn_impl` 路径获取。非原子路径不获取 |
| update_impl 是单行更新，调用方通常串行 | `update_with_txn_impl` 被 `update_impl`（update.rs:23）调用，后者是 StorageBackend trait 的通用更新入口，任何并发调用者共享同一实例 |

**无法反证**。修复：非原子路径也获取 per-key 锁，或在文档中明确声明"非原子路径不提供并发隔离，仅供已知串行的调用方使用"。

---

## 🟠-4 — Snapshot Isolation 声称与实现不符

**位置**：`backend_helpers.rs:27`（声称 "W7: 分配 begin_ts（Snapshot Isolation 时间戳）"）vs `get.rs:12-42`（实现）

**缺陷**：`get_impl` 直接读取引擎最新值，**无 begin_ts/commit_ts 可见性检查**。代码注释 `get.rs:11` 反而坦承：
> 事务快照只用于 rollback 恢复，不覆盖当前实例的 read-your-writes 可见性。

即实际语义是 **read-your-writes / read-committed-at-best**，非 Snapshot Isolation。begin_ts 被分配但从不用于可见性过滤。

| 反证尝试 | 结论 |
|---|---|
| begin_ts 可能用于其他地方做可见性检查 | grep `begin_ts` 在本模块仅 `backend_helpers.rs:27` 分配 + 注释，无消费点。`get_impl` 无任何时间戳参数 |
| read-your-writes 是有意设计 | 代码注释（get.rs:11）确实这么说——那 backend_helpers.rs:27 的 "Snapshot Isolation" 注释就是**误导性文档**，应修正 |

**修复**：要么真正实现 SI（MVCC + begin_ts 过滤），要么修正注释，不要声称 SI。

---

## 🟡 级

| ID | 位置 | 说明 |
|---|---|---|
| 🟡-1 | `update_helpers.rs:25-52` `save_to_snapshot` | 持全局 `transactions.write()` 锁期间，在 per-txn 循环内调用 `journal.append_undo` → `persist()`（全文件重写+rename）。N 个活跃事务 → 每次更新/delete 做 N 次全文件重写，且磁盘延迟期间锁住所有 begin/commit/rollback。吞吐瓶颈。 |
| 🟡-2 | `open.rs:35` `record_cache` | `PLRwLock<HashMap<String, HashMap<i64, Arc<Row>>>>`。get/insert/update 每次写入，**无 LRU / 无容量上限 / 无 TTL**，仅在单 key delete 和 drop_table 时删除。长跑实例内存无界增长 → OOM。 |
| 🟡-3 | `backend_helpers.rs:119-155`, `crash_recovery.rs:71-160` | snapshot key 格式 `format!("{}\x00{}", table, key)`，回滚/恢复按 `\x00` split 取 `parts[0]`/`parts[1]`。表名含 `\x00` 时 split 错位 → `parts[1].parse::<i64>()` 失败 → 该条 undo **被静默跳过**。trait 边界不校验表名。 |
| 🟡-4 | `backend_impl.rs:315-317` `get_region_size_mb` | `max_region_bytes() / (1024*1024)` 整除截断；而写入端 `set_region_size_mb`（:294-308）用 `checked_mul`。set/get 不对称，round-trip 丢字节。 |
| 🟡-5 | `update_helpers.rs:34,85`、`backend_helpers.rs:43,85,169`、`crash_recovery.rs:38,167` | `txn_journal.lock().ok()` / `if let Ok(mut journal)` 静默吞掉锁中毒。任何 panic 后，**所有后续 commit/rollback/begin 持久化静默变成 no-op** → 崩溃恢复失去 undo 记录。应改为返回 Err 或至少 tracing::error。 |
| 🟡-6 | `basic_scan.rs:103` | `scan_raw_impl` 中 `open_value_bytes` 解密失败时回退到**用密封原文当明文用**（`unwrap_or(value_bytes)`）。FORMAT 检查无害（密封字节不匹配格式标签），但解密失败被静默忽略而非上报。 |

---

## ⚪ 级（死代码 / 可删除）

| ID | 位置 | 说明 |
|---|---|---|
| ⚪-1 | `row_codec.rs:253-281` `serialize_row_v2` | 全树零引用，完全死代码。应删。 |
| ⚪-2 | `scan/range_scan.rs:47-59` `clear_table_impl` | 全树零调用。应删。 |
| ⚪-3 | `insert.rs:287-324` `insert_many_binary_raw_impl` | 零调用，已 `#[allow(dead_code)]`。 |
| ⚪-4 | `fast_scan.rs:16-33` `fast_scan_row` | re-export 但无真实调用方。 |
| ⚪-5 | `filtered_scan.rs:16-31,49-80` | 仅 bughunt 测试引用；trait `scan_filtered` 实际路由到 `scan_filtered_hashmap_impl`（backend_impl.rs:247）。 |

---

## 系统性观察

1. **fsync 盲区是仓库级系统缺陷**（第 6 例）。`persist()` 的 write→rename 无 fsync 模式在 txn_journal/CommitLog/entity_persist/config save/journal swap_file 重复出现。应建立统一 `durable_write(tmp→content→sync_all→rename→dir_sync)` 工具函数并全仓库替换。见 [[plan-gaps-audit-20260802]]、[[security-hardening-20260802]]。

2. **锁中毒处理不一致**：`transactions` RwLock 中毒 → 返回 Err（正确）；`txn_journal` Mutex 中毒 → `.ok()` 吞掉（🟡-5）。同一模块两种策略。

3. **"加锁只修一半"模式**：per-key 锁只在 `update_atomic_with_txn_impl` 加（🟠-3），非原子路径漏掉。与 15-bitcask-core 的 hash_index_write.rs"只在一处加守卫"（fast_scan.rs:51 加了，:164 没加）是同一类**修复覆盖不全**模式。

4. **record_cache 无界增长**（🟡-2）与 15-bitcask-core 报告的 DirectIndex OOM、hash flooding 同属"无界内存"家族。

---

## 优先级矩阵

| 优先级 | ID | 问题 | 修复成本 |
|---|---|---|---|
| P0 必修 | 🔴-1 | txn_journal 无 fsync | 低（加 4 行 sync_all + dir sync） |
| P1 应修 | 🟠-3 | 非原子更新无 per-key 锁 → 丢更新 | 低（非原子路径也获取 key_locks） |
| P1 应修 | 🟠-1 | V2 bitmap 移位越界 | 极低（3 处补 `< 64` 守卫） |
| P2 可修 | 🟠-2 | V3 无类型标签 | 中（加类型校验或弃用 V3） |
| P2 可修 | 🟠-4 | SI 声称与实现不符 | 低（改注释或实现 MVCC） |
| P3 宜修 | 🟡-1~6 | 锁持有/缓存无界/锁中毒/截断 | 各自低-中 |
| 清理 | ⚪-1~5 | 删死代码 | 极低 |

---

## 反证尝试记录

- 🔴-1：4 条反证全部失败（见上表）。write→rename 无 fsync 是经典耐久性缺口，无法用"rename 原子"反证。
- 🟠-1：3 条反证全部失败。姊妹函数 fast_scan.rs:51 的守卫 + 注释是铁证。
- 🟠-2：2 条反证全部失败。`update_with_txn_impl` 用 `from_json_value` 构造 CompactValue 确实可能类型不一致。
- 🟠-3：3 条反证全部失败。key_locks 只在原子路径获取，已亲自读 update.rs:27-85 确认非原子路径无锁。
- 🟠-4：2 条反证均指向"应改注释"而非"实现是对的"。begin_ts 在本模块无消费点已 grep 确认。

---

## 验证门

- [x] 全部 🔴/🟠 的 file:line 已亲自 Read 核验（txn_journal.rs:229 / field_match.rs:54 / fast_scan.rs:164,51 / get.rs:12 / update.rs:27 / backend_impl.rs:315）
- [x] 反证表无空行
- [x] 死代码用 grep 全树确认零引用
- [x] 无 unsafe（grep 确认）
- [x] 生产可达 panic：仅 🟠-1 的 debug panic（release 为静默损坏）

---

## 2026-08-05 复核

| ID | 原定级 | 复核状态 | 证据（当前 file:line） |
|----|--------|----------|------------------------|
| 🔴-1 | 🔴 | **已修复** | `txn_journal.rs:283-284` `append_frame` 每帧 `file.write_all(&frame)?; file.sync_all()?`；`compact()`（:518-524）同样 `sync_all()` + `dir.sync_all()` |
| 🟠-1 | 🟠 | **已修复** | `serialize/fast_scan.rs:167` + `field_match.rs:57,62` 三处 V2 bitmap 移位均补 `i < 64` / `field_idx >= 64` 守卫 |
| 🟠-3 | 🟠 | **已修复** | `update.rs:37` `update_with_txn_impl` + `update.rs:216` `update_binary_with_txn_impl` 均调 `lock_key_for_update` |
| 🟠-4 | 🟡 | **仍存在（已注明）** | `backend_helpers.rs:28-29` 注释坦承「SI 未完整落地，此时间戳暂不参与 read-your-writes 判定」；`get.rs:12-42` 无 begin_ts 可见性过滤 |
| 🟡-1 | 🟡 | **仍存在** | `journal/core.rs:416` `swap_file` rename 后无 `sync_parent_dir` |

**结论**：🔴-1/🟠-1/🟠-3 已修复；🟠-4 SI 注释不一致、🟡-1 swap_file dir fsync 待处理。修复提交 `fc8ad5ca` / `6ab3c37f`。
