# bitcask/engine 模块审计报告

> 2026-08-06 | 遵循 AUDIT-SOP.md | 文件:line 精度

## 覆盖文件

| 文件 | 行数 | 状态 |
|------|------|------|
| `src/storage/bitcask/engine/mod.rs` | 352 | ✅ |
| `src/storage/bitcask/engine/error.rs` | 63 | ✅ |
| `src/storage/bitcask/engine/insert.rs` | 383 | ✅ |
| `src/storage/bitcask/engine/get.rs` | 109 | ✅ |
| `src/storage/bitcask/engine/scan.rs` | 413 | ✅ |
| `src/storage/bitcask/engine/delete.rs` | 32 | ✅ |
| `src/storage/bitcask/engine/direct_scan.rs` | 162 | ✅ |
| `src/storage/bitcask/engine/direct_scan_helpers.rs` | 227 | ✅ |
| `src/storage/bitcask/engine/direct_scan_raw.rs` | 25 | ✅ |
| `src/storage/bitcask/engine/field_query.rs` | 54 | ✅ |
| `src/storage/bitcask/engine/value_reader.rs` | 185 | ✅ |
| `src/storage/bitcask/engine/mod_helpers.rs` | 133 | ✅ |
| `src/storage/bitcask/engine/namespace.rs` | 154 | ✅ |
| `src/storage/bitcask/engine/namespace_mgmt.rs` | 131 | ✅ |
| `src/storage/bitcask/engine/open.rs` | 190 | ✅ |

---

## 发现项

### 🟡-1 insert.rs engine_ptr 裸指针在闭包内做 I/O

**位置**: `src/storage/bitcask/engine/insert.rs:100-104`

```rust
let engine_ptr = self as *const Self;
let ns_id = ns.id;

let result = ns.index.replace(key, offset, move |old_offset| unsafe {
    (*engine_ptr).key_at_offset(old_offset, ns_id)
});
```

**问题**: 闭包内通过裸指针 `engine_ptr` 调用 `key_at_offset`，而 `key_at_offset` 最终可能走 `read_value_fallback`（`mod.rs:150-179`），后者调用 `self.regions.read_at()` 做普通 I/O。

当前 `index.replace` 是同步执行闭包，所以指针有效性在"闭包执行期间"有保证。但代码语义上把 I/O 藏在"索引替换回调"里，违反了最小惊讶原则。

**影响**: 
- 如果未来 `index.replace` 改为异步/多线程分发，裸指针将悬垂。
- 回调内的 I/O 阻塞会拖慢索引锁的持有时间。

**修复方向**: 将 I/O 回退路径从 replace 闭包中剥离：先 replace 拿到 old_offset 列表，再批量回退 I/O。

**反证尝试**: 查看 `thread_shard_index` 和 `PartitionedIndex::replace_batch` 的实现，确认当前为同步调用。但 `parking_lot::RwLock` 允许在持有锁期间阻塞 I/O，不会造成死锁，只会降低并发。

---

### 🟡-2 insert_many 大批量跳过字段索引但无重建触发器

**位置**: `src/storage/bitcask/engine/insert.rs:212-226`

```rust
const FIDX_BULK_THRESHOLD: usize = 2048;
if pairs.len() <= FIDX_BULK_THRESHOLD {
    // ... 正常维护 field_indexes
} else {
    ns.field_indexes_dirty.store(true, Ordering::Release);
}
```

**问题**: 当 `pairs.len() > 2048` 时，字段倒排索引完全不更新，仅设置 dirty 标志。`query_by_field_full_scan`（`scan.rs:334-365`）会在首次查询时重建，但：
1. 如果大批量导入后没有立即查询，索引处于陈旧状态。
2. 并发查询可能触发多次重建（`swap(false)` 只有一个成功，但其他线程在等待期间无法感知重建进度）。

**影响**: 导入后首次字段查询的延迟尖峰（全表扫描 + 重建索引）。对实时性要求高的场景（导入后立即查询），可能超时。

**修复方向**: 导入完成后显式调用 `build_secondary_indexes` 或后台异步重建。

**反证尝试**: 确认 `query_by_field_full_scan` 确实在 `field_indexes_dirty` 为 true 时触发重建（`scan.rs:341-354`）。逻辑正确，但重建时机不可控。

---

### 🟡-3 scan_kv_pairs 全量物化 Vec<Row> 无 streaming 返回

**位置**: `src/storage/bitcask/engine/scan.rs:13-35`

```rust
fn scan_kv_pairs<F>(
    &self,
    ns_name: &str,
    key_predicate: F,
) -> EngineResult<Vec<(Vec<u8>, Vec<u8>)>>
where
    F: Fn(&[u8]) -> bool,
{
    let ns = self.get_ns_runtime(ns_name)?;
    let keys: Vec<Vec<u8>> = ns
        .live_keys
        .collect_all()
        .into_iter()
        .filter(|k| key_predicate(k))
        .collect();
    let mut result = Vec::with_capacity(keys.len());
    for key in keys {
        if let Some(value) = self.get_unchecked(&ns, &key)? {
            result.push((key, value));
        }
    }
    Ok(result)
}
```

**问题**: 即使调用方（如 `iter_values`）只需要逐行消费，API 强制全量物化到 `Vec`。对大表（百万行+）造成 OOM 风险。

**影响**: 大表全量扫描时内存占用 = 所有 key + 所有 value 的字节数。

**修复方向**: 提供 `scan_stream<F>(..., f: FnMut(&[u8], &[u8]))` streaming API 让调用方逐行消费。

**反证尝试**: 查看所有调用点（`iter`/`iter_values`/`iter_where`），确认均为小规模内部调用或测试场景，暂无生产触发。但 API 设计层面存在瓶颈。

---

### 🟡-4 direct_scan_helpers.rs process_inline_insert value_len==0 静默丢弃

**位置**: `src/storage/bitcask/engine/direct_scan_helpers.rs:203-211`

```rust
if slice.len() >= value_end && value_len > 0 {
    let value_bytes = &slice[value_start..value_end];
    let fmt = value_bytes[0];
    if value_bytes.len() > 9 && (fmt == format::FORMAT_BINCODE || ...) {
        let key = i64::from_le_bytes(value_bytes[1..9].try_into().unwrap());
        f(key, fmt, &value_bytes[9..]);
    }
}
```

**问题**: `value_len == 0` 时直接跳过（不回调 `f`）。但 `deliver_value_from_slice`（`direct_scan.rs:74-77`）对 `value_len == 0` 会回调 `f(&[])`。

**影响**: `scan_direct_foreach` 和 `for_each_value_direct` 对空值行的行为不一致：
- `for_each_value_direct` → `deliver_value_from_slice` → 回调 `f(&[])`
- `scan_direct_foreach` → `process_inline_insert` → 静默跳过

**修复方向**: 统一行为：`process_inline_insert` 对 `value_len == 0` 也应回调 `f(key, fmt, &[])`。

**反证尝试**: 查看 `scan_raw_direct` 和 `scan_raw_fmt_direct` 的测试，确认空值行在 direct scan 路径下确实被跳过，与 `deliver_value_from_slice` 不一致。

---

### 🟡-5 namespace_mgmt.rs allocate_namespace_id 回绕产生重复 ID

**位置**: `src/storage/bitcask/engine/namespace_mgmt.rs:10-27`

```rust
fn allocate_namespace_id(&self) -> EngineResult<u16> {
    let raw = self.next_ns_id.fetch_add(1, Ordering::AcqRel);
    let candidate = if raw > u16::MAX as u64 {
        tracing::error!(ns_id = raw, "命名空间 ID 即将溢出 u16 范围，回绕");
        (raw % (u16::MAX as u64 - 1) + 1) as u16
    } else {
        raw as u16
    };

    let namespaces = self.namespaces.read();
    if !namespaces.contains_key(&candidate) {
        return Ok(candidate);
    }

    (1..=u16::MAX)
        .find(|&id| !namespaces.contains_key(&id))
        .ok_or(EngineError::NamespaceIdExhausted)
```

**问题**: 
1. `raw > u16::MAX as u64` 条件永远不会成立（`fetch_add` 返回 `u64`，但 `u16::MAX as u64 = 65535`，只有当 `raw > 65535` 时才触发）。如果 `next_ns_id` 从 1 开始且 never reset，`raw` 会一直增长，最终在 `raw as u16` 处自然截断回绕。
2. 回绕后的 `candidate` 可能已被占用，fallback 到线性扫描 `(1..=u16::MAX).find(...)` 最坏情况 O(65535)。

**影响**: 创建 65536+ 个 namespace 后，ID 分配退化为线性扫描。实际中 namespace 数通常很少，但代码层面无保护。

**修复方向**: 用 `AtomicU16` 替代 `AtomicU64`，溢出时直接返回 `NamespaceIdExhausted`。

**反证尝试**: 确认 `create_namespace` 和 `create_namespace_with_index` 都通过 `allocate_namespace_id` 分配 ID，且无其他分配路径。

---

## 保留项（正确模式）

| 项目 | 文件:行 | 说明 |
|------|---------|------|
| read_kv_at 两阶段读取 | mod.rs:182-232 | probe_read + NeedRetry，避免大 value 反复 mmap |
| ns_id 校验对齐 | mod.rs:126-128, value_reader.rs:171 | 零拷贝和回退路径都校验 ns_id，防止跨命名空间泄露 |
| read_value_fallback ns_id 校验 | value_reader.rs:163-172 | 专门注释说明为什么 fallback 也必须校验 |
| Tombstone 过滤 | direct_scan.rs:30-39 | sorted_index 返回的 ptr 可能指向已删除记录，用 live_keys 过滤 |
| VLog 大 key 边界检查 | direct_scan.rs:46 | 防止 vlog_ref_start 越界 panic |
| A89 跨 region mmap | direct_scan_helpers.rs:30-49 | 修复原代码只加载第一个 region mmap 的 bug |
| compact_lock | mod.rs:94, 252-259 | 防止并发 compact 破坏数据 |
| reset_storage_for_compact 重建 namespace | mod.rs:311-338 | swap 后重写 namespace 注册记录，保证 reopen 可恢复 |
| field_indexes_dirty 降级 | scan.rs:273-275, 334-365 | 大批量导入后降级全扫描，首次查询重建 |
| ZoneMap 自适应阈值 | scan.rs:208-242 | EMA 平滑更新，范围 clamp [0.05, 0.8] |
| ShardedKeySet 无锁分片 | namespace.rs:15-93 | 256 分片消除 live_keys 全局锁 |
| recover_runtime_state 两阶段 | open.rs:42-96 | 先恢复 namespace，再恢复 record，保证索引一致性 |
| VLog 读取失败不静默 | open.rs:128-137 | STORAGE-002 修复，tracing::error 记录 |

---

## 统计

| 严重度 | 数量 |
|--------|------|
| 🔴 must-fix | 0 |
| 🟠 should-fix | 0 |
| 🟡 can-fix | 5 |
| ⚪ 死代码/信息 | 0 |

## 与审计报告交叉引用

- 审计报告 15 (bitcask-core) 覆盖 journal/format/index/vlog 等底层模块
- 审计报告 16 (bitcask_backend) 覆盖后端序列化/region_prune 等
- **本报告覆盖 engine/ 模块（14 文件，2613 行），为首次独立审计**
