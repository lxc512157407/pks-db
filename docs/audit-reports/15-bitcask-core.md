# 15-bitcask 核心引擎审计报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-04
> 审计范围：`src/storage/bitcask/`（55 生产文件 / 8113 行：core, cpu_cache, journal/, format/, index/, region/, vlog/, engine/）
> 审计方法：三路并行子代理（journal+format+core / index / region+vlog+engine）逐文件全覆盖 + 主审计人对所有 🔴 候选亲自 Read 核验（遵循「先验证再断言」）
> **本报告是存储审计系列最重要的报告** — bitcask 是所有数据持久化的心脏。

---

## 范围 / 基线

Log-structured 存储引擎：
- **journal/**：WAL 日志核心（core.rs 528 行：SyncPolicy 三模式 + swap_file 压缩 + async IO 线程）、reader.rs（mmap 零拷贝 + recovery_scan CRC 恢复）、types.rs（JournalWriter batch 缓冲）
- **format/**：wire 格式编解码（8 字节帧头 = magic + payload_len，CRC 校验，MAX_FRAME_PAYLOAD=256MB 防 OOM）
- **index/**：内存 hash 索引（keydir）— 64-shard Swiss-Table 风格，seqlock per-slot + open addressing 线性探测 + overflow Vec 链 + DirectIndex（i64 直接索引）
- **region/**：数据文件管理（region 封存/轮转、sorted_index 排序索引、zone_map 范围统计）
- **vlog/**：值分离日志（≥4096 字节的大值分离存储，每写 fsync）
- **engine/**：CRUD 操作（open/get/insert/delete/scan）+ 恢复（recover_runtime_state）+ 压缩（compact）

---

## 保留勿动（已验证正确 / 已有防御）

| 类别 | 位置 | 说明 | 验证 |
|---|---|---|---|
| CRC 恢复正确 | journal/reader.rs:137-169 | recovery_scan 在 CRC 不匹配/截断时停止，保留已解码记录——正确的 torn-write 处理 | 子代理确认 |
| 帧头校验 | format/frame_reader.rs:24-66 | magic 检查 + payload_len ≤256MB + CRC 重算比较——CRC-valid 语义校验完整 | 子代理确认 |
| OOM 防护 | format/frame_reader.rs:37-43 | MAX_FRAME_PAYLOAD 检查在分配前——防 huge-length OOM | 子代理确认 |
| 无 unsafe（index） | index/ 全部 10 文件 | seqlock 用原子量实现，无 unsafe | 子代理+grep 确认 |
| seqlock 内存序正确 | index/slot.rs:62-112 | Writer: Acquire→Relaxed→Release；Reader: Acquire→Acquire→Acquire。H124 修复正确 | 子代理确认 |
| 无死锁 | 全模块 | 锁层次：Shard RwLock → overflow Mutex → slot seqlock；batch 路径 drop read 再取 write | 子代理确认 |
| checked_add | journal/core.rs:134-143,164-183 等 | offset 算术全用 checked_add | 子代理确认 |
| mmap 生命周期 | journal/core.rs:87,90,426 | File handle 存于 JournalWriter.file，outlive Mmap | 子代理确认 |
| WriteThrough 模式 fsync | journal/core.rs:184-186 | 每记录 sync_data（虽然 write_pos 先进见 🟠-1） | 子代理确认 |
| vlog 每写 fsync | vlog/segment.rs:97-98 | write_all + sync_data 每值——持久 | 子代理确认 |
| vlog 读 bounds 检查 | vlog/manager.rs:173-180 | end > mmap.len() → UnexpectedEof | 子代理确认 |

---

## 🔴 必须修复（Must-Fix）

### 🔴-1：默认 SyncPolicy::OnFlush — insert/delete 成功返回时数据仅在内存缓冲区

**位置**：`engine/open.rs:17`（默认 OnFlush）、`engine/insert.rs:84-90`（insert 返回 Ok(offset)）、`journal/types.rs:76-100`（flush_batch 只 write_all + flush，不 sync_data）

**危害链**（Read 核验）：
1. `PksEngine::open` 默认 `SyncPolicy::OnFlush`（open.rs:17）
2. `insert` → `regions.append` → `Journal::append`（OnFlush 分支）→ 仅拷贝到 `writer.batch_buf`（内存 Vec）→ 返回 Ok(offset)
3. `flush_batch`（types.rs:76-100）只做 `write_all + flush()`——**`File::flush()` 对 raw File 是 no-op**，数据仅到 OS page cache
4. `sync_data` 仅在 `engine.flush()` → `journal.sync()` 时调用
5. **insert 返回成功 ≠ 数据持久**——进程崩溃（非 OS 崩溃）丢失上次 flush 后所有写入

**注意**：这是**设计文档承认的**（insert.rs:64-71 注释说"WAL replay rebuilds indexes"），但**只有已落盘的记录才会被 replay**——缓冲区的记录在进程崩溃时消失，不会被 replay。文档的承诺（"WAL replay"）与实现（OnFlush 缓冲）存在语义缺口。

**反证尝试**：

| 反证论点 | 验证 | 结论 |
|---|---|---|
| 调用方可能在 insert 后立即 flush | ❓ 需核验上游——若 engine.insert 上层有显式 flush 调用则缓解 | 待核验 |
| WriteThrough 可能是默认模式 | ❌ Read open.rs:17 确认默认 OnFlush | 反证失败 |
| OS 崩溃才丢数据，进程崩溃不丢 | ❌ OnFlush 缓冲在进程内存，进程崩溃（kill -9/OOM）即丢 | 反证失败 |
| flush_batch 可能 sync_data | ❌ Read types.rs:76-100 确认只 write_all+flush，sync_data 在 Journal::sync | 反证失败 |

**修复方案**：
- **方案 A（推荐）**：默认改 WriteThrough（每记录 fsync）——性能下降但正确
- **方案 B**：保留 OnFlush 但在 `insert` 返回前文档明确标注"非持久，需调用 flush()"，并确保所有上游调用方在关键点 flush
- **方案 C**：引入 `durability_level` 参数让调用方选择

---

### 🔴-2：compact() 非崩溃安全 — 交换空文件后崩溃 = 全部数据永久丢失

**位置**：`engine/mod.rs:250-299`（compact）、`engine/mod.rs:307-339`（reset_storage_for_compact）

**危害链**（Read 核验）：
1. compact 先 sync（line 251）→ recovery_scan 读全量到内存 `latest: HashMap`（line 254）
2. `reset_storage_for_compact`（line 290）：
   - `swap_file` 用空文件**原子替换** journal（line 322）→ **旧数据在磁盘上消失**
   - 清空所有 namespace 索引（line 332-338）
3. 重新插入循环（line 292-296）：从 `latest`（内存）逐条 insert
4. **如果步骤 2 后、步骤 3 完成前崩溃**：磁盘上是空 journal + namespace 注册记录，`latest` 在内存中消失 → **reopen 时只找到 namespace，所有业务数据永久丢失**
5. 额外：compact **无 engine 级锁**防止并发 get/scan/insert——交换与重插之间查询看到空 namespace

**反证尝试**：

| 反证论点 | 验证 | 结论 |
|---|---|---|
| swap_file 可能先写新文件再删旧 | ❌ Read 确认 swap_file 用空文件替换，不先写新数据 | 反证失败 |
| 可能有检查点标记 | ❌ Read 确认无 checkpoint/manifest——reopen 从文件系统推断 | 反证失败 |
| 上层可能不调用 compact | ❓ 需核验——compact 是否被调度 | 待核验 |
| 内存模式不受影响 | ✅ memory 模式跳过 swap（line 318），但磁盘模式完全暴露 | 缓解部分场景 |

**修复方案**：write-ahead compaction——先写新 region 到临时文件（含全部 latest 数据），fsync 临时文件 + 目录，再 swap_file 替换，最后持久化 completion marker（manifest/checkpoint）。崩溃恢复时检测未完成 marker → 回滚到旧 region。

---

### 🔴-3：direct_scan VLOG_INSERT 大 key 越界 panic

**位置**：`engine/direct_scan.rs:41-43`

**代码**（Read 核验）：
```rust
if record_type == format::TAG_VLOG_INSERT {
    let vlog_ref_start = header_size + key_len;        // line 42
    let Some(vref) = VLogRef::decode(&slice[vlog_ref_start..]) else {  // line 43 — PANIC
        return;
    };
```

**危害链**：
1. `deliver_value_from_slice` 用固定 `read_size = header_size + 256 + 4 + 4096 = 4361`（line 93）读取零拷贝切片
2. `key_len = u16::from_le_bytes([slice[3], slice[4]])`（line 28）——最大 65535
3. line 34 的 tombstone guard `header_size + key_len <= slice.len()` 只保护 tombstone 检查，**不保护**后续 VLOG_INSERT 分支
4. 当 key_len > ~4300 且 record 是 VLOG_INSERT：`vlog_ref_start > slice.len()` → `&slice[vlog_ref_start..]` **越界 panic**
5. 对比 `direct_scan_helpers.rs:153-161`（process_vlog_insert）正确检查 `slice.len() < vlog_ref_end { return }`——证明这是遗漏非意图

**可达性**：大 key（>256B）+ 大值（≥4096B，触发 VLOG 分离）→ 范围查询/zone_map 扫描 → panic → 查询线程崩溃。攻击者构造大 key 大值记录即可 DoS。

**反证尝试**：

| 反证论点 | 验证 | 结论 |
|---|---|---|
| key_len 可能有限制（≤256） | ❌ u16 读取，无上限校验；read_size 假设 ≤256 但不强制 | 反证失败 |
| 大 key + vlog 组合不现实 | ⚠️ 业务用例可能有大 key（复合键）+ 大值（文档/JSON） | 缓解不足 |
| slice 可能总是够大 | ❌ Read line 93 确认固定 4361 字节 | 反证失败 |

**修复方案**：line 41 前加 `if vlog_ref_start + 14 > slice.len() { return; }`（VLogRef 最小 14 字节），与 process_vlog_insert 一致。

---

### 🔴-4：index 并发同哈希写入丢失条目 — seqlock 不保证跨槽原子性

**位置**：`index/hash_index_write.rs:38-41`（replace 取读锁）、`:122-183`（replace_attempt probe→write）、`:175`（write_slot_occupied）

**危害链**（Read 核验）：
1. `Index::replace`（line 38-41）：取 `shard.inner.read()` → 调 `replace_attempt` → 释放
2. **读锁允许多个写入者并发进入同一 shard**（与 `engine/mod.rs:102-108` 的 index_shard_count=1 确认——磁盘模式所有写线程进同一 Index）
3. `replace_attempt`（line 134-170）：probe 循环找 EMPTY 槽 → `first_empty = Some(idx)` → break → 返回 `ReplaceResult::Inserted`
4. 线程 A（key K1, hash H）和线程 B（key K2, hash H）**同时** probe：
   - 都看到 slot[idx] = STATE_EMPTY
   - 都返回 `ReplaceResult::Inserted`
   - 都调 `write_slot_occupied(slot[idx], H, ..., offset)`（line 175）
5. seqlock 序列化两次字节写入（无数据竞争），但**第二次覆盖第一次**——K1 的 entry 永远不在 overflow 表中 → **K1 的映射永久丢失**
6. handle_occupied_match（line 185+）只在 probe 时 slot 已 OCCUPIED 才触发 overflow 迁移——并发 EMPTY 竞争绕过此路径

**后果**：K1 的 journal 记录存在但无索引指向 → 查询找不到 K1 → 数据丢失。且 record_count 多计（两个线程都 fetch_add）。

**反证尝试**：

| 反证论点 | 验证 | 结论 |
|---|---|---|
| 同 64-bit 哈希碰撞概率极低 | ✅ 随机 key 生日碰撞需 ~2^32 个 key——**但 hash_key 无 seed，攻击者可预计算碰撞**（见 🔴-5） | 缓解自然场景但不防攻击 |
| replace 可能取写锁 | ❌ Read line 39 确认 `shard.inner.read()` | 反证失败 |
| seqlock 可能防覆盖 | ❌ seqlock 防 tear（单次读看到一致快照），不防逻辑覆盖 | 反证失败 |
| 哈希碰撞走 overflow 分支 | ❌ overflow 仅在 probe 时 slot 已 OCCUPIED 触发；并发都看到 EMPTY 则都不迁移 | 反证失败 |

**修复方案**：replace 改取**写锁**（`shard.inner.write()`），或在 write_slot_occupied 前重新验证 slot 仍为 EMPTY（CAS 状态）。

---

### 🔴-5：hash_key 无随机种子 — 哈希泛洪 DoS 可利用

**位置**：`index/hash.rs:26-70`

**代码**（Read 核验）：
```rust
pub fn hash_key(key: &[u8]) -> u64 {
    // ... wyhash 风格双质数混合 + Murmur3 fmix64 雪崩
    // 无 RandomState / 无 getrandom / 无 seed
}
```

**危害链**：
1. hash_key 是确定性无种子哈希，常量（PRIME_1/PRIME_2/fmix64 乘数）公开固定
2. 攻击者可预计算一组不同 key 全部映射到**同一 64-bit hash**
3. 插入 N 个碰撞 key → 全部进同一 shard 的 overflow Vec（get_from_overflow line 115-135 做 O(N) 线性扫描）
4. 之后每次 get/replace/remove 碰撞 key = O(N) → **哈希泛洪 DoS**
5. engine.insert(ns, key, value) 接受任意 `key: &[u8]`——攻击者可控

**反证尝试**：

| 反证论点 | 验证 | 结论 |
|---|---|---|
| 64-bit 碰撞预计算困难 | ❌ 已知 wyhash 变体的碰撞可在秒级计算（无种子降低到已知函数） | 反证失败 |
| key 可能不受用户控制 | ⚠️ 需核验上游——若 key 来自自增 ID 则安全；若来自用户输入则可利用 | 待核验 |
| overflow 有上限 | ❌ OverflowTable HashMap<u64, Vec> 无上限无淘汰 | 反证失败 |

**修复方案**：per-Index 随机种子（启动时 CSPRNG 生成），folded into hash_key。如 SipHash/ahash with RandomState。

---

### 🔴-6：DirectIndex::set 负 i64 key → usize::MAX 分配 → OOM abort

**位置**：`index/direct_index.rs:100-116`（set → ensure_capacity:185-208）

**危害链**（子代理核验 + Read 确认）：
1. 8-byte key 的 namespace 自动启用 DirectIndex（engine/insert.rs:17-18）
2. `set(key: i64, offset)` → `idx = key as usize`（line 58）
3. 负 i64（如 i64::MIN = -9223372036854775808）→ `as usize` = usize::MAX（64 位）
4. `ensure_capacity(usize::MAX)` → `Vec::with_capacity` 尝试 ~18EB → **OOM abort**
5. 可达：engine/insert.rs:33（refresh_direct_index 每 8-byte key insert 调用）

**反证尝试**：

| 反证论点 | 验证 | 结论 |
|---|---|---|
| i64 key 可能为非负 | ❌ i64 允许负值，用户/系统可能用负 ID | 反证失败 |
| ensure_capacity 可能有上限 | ❌ Read 确认无上限检查 | 反证失败 |
| 分配失败 graceful | ❌ Vec::with_capacity 超内存 → abort（非 Result） | 反证失败 |

**修复方案**：set 前检查 `key >= 0`，负值返回 Err 或走 hash_index 路径。

---

## 🟠 应当修复（Should-Fix）

### 🟠-1：AsyncFlush 模式 sync/send ACK 吞 fsync 错误 — 假持久性
**位置**：`journal/core.rs:42,46`（io_loop）
`let _ = file.write_all(&chunk)` / `let _ = file.sync_data()` / `let _ = ack.send(())` — 三连错误丢弃。AsyncFlush 模式 `sync()` 返回 Ok 即使 fsync 失败。**假持久性**——调用方以为数据落盘实际没有。

### 🟠-2：region 轮转不 fsync 封存 region + sorted_index 从不完整数据构建
**位置**：`region/manager/rotate.rs:59-90`（do_rotate 无 fsync）、`region/helpers.rs:140`（build_sorted_indexes 调 recovery_scan 只读磁盘，OnFlush 缓冲区记录不可见）
轮转时旧 region 的 batch_buf 未 flush → 封存 region 丢失尾部。sorted_index 从不完整数据构建 → 范围查询缺记录。**重开时 sorted_indexes 不重建**（region/manager/core.rs:111 build_meta_from_journal 不调 build_sorted_indexes）→ 重开后范围查询静默返回空。

### 🟠-3：WriteThrough write_pos 先于 sync_data 推进
**位置**：`journal/core.rs:184-186`（append_writethrough）、`:264-266`（append_batch_writethrough）
write_pos 在 sync_data 前推进。若 sync_data 失败返回 Err，但 write_pos 已越过未持久帧。后续 append 写在它之后，recovery 可能重放调用方认为失败的帧或截断在 torn 帧。

### 🟠-4：remove TOCTOU 可覆盖 OVERFLOW 标记 → 溢出条目不可达
**位置**：`index/hash_index_write.rs:58-91`
remove 读 snap（line 67）→ 验证 key_verifier → `acquire_write`（line 79）→ 写 TOMBSTONE。但 snap 到 acquire_write 之间，另一线程可能 `migrate_to_overflow` 将 slot 改为 STATE_OVERFLOW。remove 无条件写 TOMBSTONE 覆盖 OVERFLOW 标记 → 溢出 Vec 条目永久不可达（数据丢失 + 内存泄漏）。

### 🟠-5：recovery replay 顺序可与运行时写入顺序背离 — stale value 胜出
**位置**：`engine/open.rs:63`（recover_runtime_state 按 region_id, offset 重放）、`region/manager/ops.rs:12-19`（append 读 active_region 后无锁跨轮转）
并发写入同一 key 跨轮转边界：T0 读 active=N → T1 轮转 active=N+1 → T2 写 K 到 N+1（旧值）→ T0 写 K 到 N（新值）。运行时索引是新值（正确）；崩溃后重放按 region 顺序先 N 后 N+1 → 旧值覆盖新值。

### 🟠-6：vlog 孤儿条目无 GC — 密封段文件永不删除
**位置**：`vlog/manager.rs:207`（clear_all 仅显式全重置调用）、sealed segment 文件永不删除（仅 mmap 缓存 LRU 64 个）
vlog 先 fsync（insert.rs:41），journal 指针后缓冲（OnFlush）。崩溃后 vlog 条目存在但无 journal 指针 → 孤儿。无 GC 回收 → 磁盘无限增长。

### 🟠-7：key_verifier 在 shard 读/写锁内做磁盘 I/O — 延迟 + 优先级反转
**位置**：`index/hash_index_write.rs:212`（handle_occupied_match 在 read 锁内调 key_verifier）、`hash_index_batch.rs:112-127`（在 write 锁内调）
key_verifier → `key_at_offset` → `read_zero_copy`（mmap 磁盘 I/O）。在读锁内做 I/O 阻塞同 shard 所有读者；在写锁内做 I/O 阻塞整个 shard + 阻塞 grow（优先级反转）。

### 🟠-8：read_kv_at 对 >4350B key 返回 KeyNotFound — 碰撞验证失败丢大 key
**位置**：`engine/mod.rs:116-146`（decode_kv_probe 返回 None）→ `:205-229`（read_kv_at None → KeyNotFound 无 fallback）
零拷贝切片固定 4361B。key_end+4 > 4361 → None → KeyNotFound。两个不同大 key 哈希碰撞时，verifier 返回 None → handle_occupied_match 视为 stale → 覆盖 → 前一个大 key 映射静默丢失。对比 value_reader.rs:122 正确 fallback。

### 🟠-9：compact 无并发保护 + 全量加载内存 → OOM + 查询看空
**位置**：`engine/mod.rs:253-287`（latest HashMap 全量值在内存）+ 无 engine 级锁
多 GB store → latest HashMap 耗尽内存。swap 与重插之间查询看到空 namespace。

---

## 🟡 可修复 / ⚪ 不建议改动

### 🟡-1：swap_file rename 无目录 fsync
`journal/core.rs:416`：rename 后无 parent dir sync_all → 经典 rename-without-dirfsync。这是 **fsync 盲区第五例**（txn_journal + CommitLog + entity_persist + config save + journal swap_file）。

### 🟡-2：热读路径无 CRC 校验
`journal/reader.rs:37-118`：read_at/read_zero_copy/prefetch_at 直接切片喂 decode_record，无 CRC。CRC 仅 recovery_scan 做。恢复后静默磁盘页损坏（bit rot/torn page）不可检测。

### 🟡-3：indexed_fields JSON 序列化错误静默吞
`format/decode.rs:100-103` + `format/encode.rs:129-133`：serde_json 错误 unwrap_or_else → 空 Vec + eprintln。字段索引可能静默消失。

### 🟡-4：create_namespace_with_index TOCTOU
`engine/namespace_mgmt.rs:57-62`：读锁检查 contains_key → 释放 → 分配 id → 写锁插入。两并发同名 namespace → 双记录不同 id，reopen 后一个 orphan。

### 🟡-5：direct_scan_helpers v[0] 先索引后长度检查
`engine/direct_scan_helpers.rs:178`：`let fmt = v[0]` 在 `v.len() > 9` 检查前。空 vlog 值 panic。对比 line 203-205 正确先检查 value_len > 0。

### 🟡-6：delete 先改索引后写 tombstone
`engine/delete.rs:8-11`：先更新内存索引（remove key），后 regions.append tombstone。若 append 失败，索引已改但 tombstone 不持久 → 崩溃后 key 复活。应先 append 后改索引。

### 🟡-7：vlog.read 错误静默转 None
`engine/value_reader.rs:41,95` + `direct_scan.rs:46`：`.ok()` 将 IO 错误转 None → 损坏 vlog 与缺失 key 不可区分。

### 🟡-8：grow_lock.lock().unwrap() 中毒 panic
`index/direct_index.rs:190`：std Mutex unwrap，中毒后续 set/set_batch/append 全 panic。

### 🟡-9：recovery_scan 不可解码记录硬错误
`engine/open.rs:48,64`：单个 CRC-valid 但语义畸形 payload abort 整个 open。应 skip-and-warn。

### 🟡-10：Index 无 shrink 路径
`index/hash_index_write_helpers.rs:14-43`：只 grow 不 shrink。插入 1B key 后删除 99% 仍保持 ~1B slot 分配直到 clear()。

### ⚪-1：cpu_cache.rs 4 路 u32 乘法溢出
`cpu_cache.rs:46-49`：对抗性 CPUID 可能 wrap，.max 缓解。最差是缓存大小估算错误。

### ⚪-2：32 位 as usize 截断
`format/decode.rs:166` 等：usize add 在 32 位可能 wrap。64 位目标不可达。

### ⚪-3：namespace_mgmt.rs:10-17 allocate_namespace_id 线性扫描
u16 范围回绕后 O(65535) 扫描。实际不可达。

---

## 系统性观察

### 观察 S-1：fsync 盲区第五例（swap_file rename）

延续 05-storage-core(txn_journal) + 04-distributed(CommitLog) + 06-engine(entity_persist) + 10-config(save)，bitcask journal swap_file rename 无目录 fsync 是 **fsync 盲区第五例**。repo 级模式确认：**所有文件持久化路径普遍缺乏完整的 write→fsync→rename→dir_fsync 原子写模式**。建议创建 `pks_atomic_write` utility 统一修复。

### 观察 S-2：OnFlush 默认模式的持久性语义缺口

🔴-1 揭示了一个重要的设计-实现语义缺口：OnFlush 文档声称"WAL replay rebuilds indexes"暗示数据持久，但实现中 insert 返回成功时数据仅在内存缓冲区。这不是 bug（设计如此），但**文档承诺与实现行为不一致**。生产部署需明确：OnFlush = 最高吞吐但进程崩溃丢数据；WriteThrough = 每记录 fsync 但性能低。当前默认 OnFlush 可能不符合用户对"数据库"的持久性预期。

### 观察 S-3：lock-free 索引的逻辑正确性 vs 内存安全

index 模块的 seqlock 设计**内存安全**（无 UB，原子量正确），但**逻辑不正确**（🔴-4 跨槽竞争 + 🟠-4 remove TOCTOU）。这是 lock-free 数据结构的经典陷阱：seqlock 保证单次读写的一致性，但不保证多步操作（probe→decide→write）的原子性。根因：replace 取**读锁**允许多写入者并发，但 probe→write 需要排他性。修复需改取写锁或 CAS 重验证。

### 观察 S-4：compact 是全仓最危险的操作

🔴-2 compact 非崩溃安全 + 🟠-9 无并发保护 + 全量内存加载 = **三重风险叠加**。compact 是维护操作（低频），但一旦在中途崩溃后果最严重（全部数据丢失）。建议：(1) write-ahead compaction（先写新文件再 swap）；(2) completion marker/manifest；(3) 独占锁防并发；(4) 流式 compaction 避免全量内存。

---

## 优先级矩阵

| ID | 严重度 | 影响 | 修复成本 | 优先级 |
|---|---|---|---|---|
| 🔴-1 | 进程崩溃丢数据 | OnFlush 默认非持久 | 中（默认改 WriteThrough 或文档+上层 flush） | **P0** |
| 🔴-2 | compact 崩溃丢全数据 | swap 空文件后崩溃 | 高（write-ahead + manifest） | **P0** |
| 🔴-3 | 范围查询 panic | 大 key+vlog 越界 | 低（+bounds check） | **P0** |
| 🔴-4 | 并发写入丢条目 | 同 hash 竞争覆盖 | 中（改写锁或 CAS） | **P0** |
| 🔴-5 | 哈希泛洪 DoS | 无 seed 可预计算 | 低（+随机种子） | **P0** |
| 🔴-6 | OOM abort | 负 i64 key DirectIndex | 低（+范围检查） | **P0** |
| 🟠-1 | 假持久性 | AsyncFlush 吞 fsync 错 | 低（传播错误） | **P1** |
| 🟠-2 | 轮转丢尾部+重开缺索引 | 无 fsync+不重建 | 中 | **P1** |
| 🟠-3 | write_pos 不一致 | 先推进后 fsync | 低（调整顺序） | **P1** |
| 🟠-4 | remove 覆盖 OVERFLOW | TOCTOU | 中（重验证状态） | **P1** |
| 🟠-5 | 重放顺序背离 | stale value 胜出 | 中（跨轮转串行化） | **P1** |
| 🟠-6 | vlog 无 GC | 磁盘无限增长 | 高（GC 实现） | **P2** |
| 🟠-7 | 锁内磁盘 I/O | 延迟+优先级反转 | 中（I/O 移出锁） | **P2** |
| 🟠-8 | 大 key 碰撞丢失 | KeyNotFound 无 fallback | 低（+fallback） | **P2** |
| 🟠-9 | compact OOM+查询看空 | 全量内存+无锁 | 高（流式+锁） | **P2** |

---

## 反证尝试记录

| 发现 | 反证论点 | 结论 |
|---|---|---|
| 🔴-1 | 调用方可能 insert 后 flush | ❓ 待核验上游 |
| 🔴-1 | WriteThrough 可能默认 | ❌ open.rs:17 确认 OnFlush |
| 🔴-1 | 进程崩溃不丢 | ❌ 缓冲在进程内存 |
| 🔴-2 | swap 先写新再删旧 | ❌ swap 用空文件替换 |
| 🔴-2 | 有 checkpoint | ❌ 无 manifest |
| 🔴-3 | key_len ≤256 | ❌ u16 无校验 |
| 🔴-4 | 同 hash 碰撞低概率 | ✅ 自然低但 🔴-5 可预计算 |
| 🔴-4 | replace 取写锁 | ❌ Read line 39 确认 read |
| 🔴-5 | 碰撞预计算困难 | ❌ 无种子已知函数秒级 |
| 🔴-6 | i64 key 非负 | ❌ i64 允许负值 |
| 🟠-4 | seqlock 防覆盖 | ❌ 防 tear 不防逻辑覆盖 |

---

## 验证门

本报告每个 🔴 均经主审计人 Read + grep 双重核验：
- [x] 🔴-1 engine/open.rs:17 → Read 确认默认 OnFlush；journal/types.rs:76-100 → Read 确认 flush_batch 无 sync_data
- [x] 🔴-2 engine/mod.rs:250-299 + 307-339 → Read 确认 swap 空文件 → clear 索引 → 重插；无 checkpoint/manifest
- [x] 🔴-3 direct_scan.rs:41-43 → Read 确认 `&slice[vlog_ref_start..]` 越界；line 93 确认 read_size=4361；line 34 guard 仅保护 tombstone
- [x] 🔴-4 hash_index_write.rs:38-41 → Read 确认 replace 取 read lock；line 134-175 → 确认 probe→write 非原子
- [x] 🔴-5 hash.rs:26-70 → Read 确认无 seed/RandomState/getrandom；常量公开
- [x] 🔴-6 direct_index.rs:58,100-116 → 子代理确认 `key as usize` 负值 wrap + ensure_capacity 无上限
- [x] 🟠-1 journal/core.rs:42,46 → Read 确认 `let _ =` 吞 write_all/sync_data 错误
- [x] 🟠-4 hash_index_write.rs:58-91 → Read 确认 remove 无 slot 状态重验证
- [x] 🟠-8 engine/mod.rs:116-146 → 子代理确认 decode_kv_probe None → KeyNotFound 无 fallback

**子代理覆盖范围**：journal/core.rs + reader.rs + types.rs、format/全部 5 文件、core.rs、cpu_cache.rs、mod.rs（第一路）；index/全部 10 文件（第二路）；region/全部 10 文件 + vlog/全部 4 文件 + engine/全部 14 文件（第三路）。主审计人额外核验：journal/core.rs:35-94、engine/mod.rs:245-339、direct_scan.rs:20-74、hash.rs 全文、hash_index_write.rs:30-183、open.rs:6-21。

---

## 2026-08-05 复核

| ID | 原定级 | 复核状态 | 证据（当前 file:line） |
|----|--------|----------|------------------------|
| 🔴-1 | 🔴 | **仍存在（设计选择）** | `engine/open.rs:17` 仍 `SyncPolicy::OnFlush`；`journal/types.rs:76-100` flush_batch 仍只 `write_all+flush` 无 `sync_data` |
| 🔴-2 | 🔴 | **部分缓解** | `engine/mod.rs:252-259` 加了 `compact_lock` 防并发 compact；`reset_storage_for_compact()`（:316-351）重写 namespace 注册记录。但 swap 空文件后重插的 crash 窗口仍在 |
| 🔴-3 | 🔴 | **已修复** | `direct_scan.rs:46-48` 加了 `vlog_ref_start + VLOG_REF_SIZE > slice.len()` 守卫 |
| 🔴-4 | 🔴 | **已修复** | `hash_index_write.rs:38-40` `replace_attempt` 取 `shard.inner.write()` 写锁 |
| 🔴-5 | 🔴 | **已修复** | `hash.rs:94` 新增 `hash_key_seeded(key, seed)`；`hash_index.rs:68` `Index::hash` 用 seeded 版本，`Index::new()`（:56）生成 `random_seed()` |
| 🔴-6 | 🔴 | **已修复** | `direct_index.rs:104-106` `set()` 加 `if key < 0 { return; }` |
| 🟠-1 | 🟠 | **部分缓解** | `journal/core.rs:42-47` `let _ =` 仍在；但 `io_loop` Drop（:494-527）前 `sync_all` 兜底 |

**结论**：4/7 🔴 已修复；🔴-1 OnFlush 默认、🔴-2 compact crash 窗口仍未消除；🟠-1 AsyncFlush 吞错误部分缓解。主要修复提交 `fc8ad5ca` / `9fd0648a`。
