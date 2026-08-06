# Bitcask 存储引擎严重问题（Agent深度审查发现）

**审查日期**：2026-07-16  
**审查方式**：Agent完整源码阅读 + 并发/崩溃一致性分析  
**严重等级**：**P0（必须立即修复，否则生产环境会数据丢失/死锁）**

---

## 三个致命问题（会导致生产事故）

### ⛔ S1. `remove()` 写日志顺序倒置 —— 数据一致性硬伤

**位置**：`src/storage/bitcask/engine/delete.rs:7-13`

```rust
let old = ns.index.remove(key, |_| true);   // ❌ 先改内存索引
if let Some(old_offset) = old {
    let payload = format::encode_remove_payload(ns.id, key)?;
    self.regions.append(&payload)?;          // 后持久化 tombstone
    ns.live_keys.write().remove(key);
    ns.record_count.fetch_sub(1, Ordering::AcqRel);
    ns.field_indexes.write().remove_by_ptr(old_offset);
}
```

**问题**：
- 如果 `regions.append()` 因磁盘满/IO错误失败，索引已删除但日志未写
- 此时内存状态**永久撕裂**：
  - `index.get(key)` → None（表现为已删除）
  - `live_keys` 仍含 key → `iter()`/`iter_values()` 仍读出旧值
  - `record_count` 未递减、`field_indexes` 未清理

**正确做法**（参考 `insert.rs`）：
```rust
// ✅ 正确顺序：先持久化，后改索引
if let Some(old_offset) = ns.index.get(key) {  // 先检查是否存在
    let payload = format::encode_remove_payload(ns.id, key)?;
    self.regions.append(&payload)?;             // 先持久化 tombstone
    // append成功后才修改内存索引
    ns.index.remove(key, |_| true);
    ns.live_keys.write().remove(key);
    ns.record_count.fetch_sub(1, Ordering::AcqRel);
    ns.field_indexes.write().remove_by_ptr(old_offset);
}
```

**复现路径**：磁盘满、网络存储断连、权限错误 → `append()` 失败 → 内存状态永久不一致

---

### ⛔ S2. `insert` 与 `build_secondary_indexes` 锁序相反 —— 死锁

**位置**：
- `src/storage/bitcask/engine/insert.rs:89-91, 94-97`：`insert` 锁序 **`live_keys.write()` → `field_indexes.write()`**
- `src/storage/bitcask/engine/insert.rs:286-287`：`build_secondary_indexes` 锁序 **`field_indexes.write()` → `live_keys.write()`**

**问题**：
- parking_lot RwLock 在同命名空间上反向获取 = **经典 AB-BA 死锁**
- 并发执行 `insert` 与 `build_secondary_indexes` 会**永久挂死**

**修复**：
```rust
// 统一锁序：field_indexes 必须在 live_keys 之后
fn build_secondary_indexes(&self, ns_name: &str) -> EngineResult<u64> {
    let ns = self.get_ns_runtime(ns_name)?;
    let ns_id = ns.id;
    
    // ✅ 先收集 offset 列表（不持锁）
    let offsets: Vec<u64> = ns.index.collect_all_offsets();
    
    // 释放索引锁，批量读取 value（避免持锁做 I/O）
    let mut records = Vec::with_capacity(offsets.len());
    for &offset in &offsets {
        if let Ok((key, value)) = self.read_kv_at(offset, ns_id) {
            records.push((key, value, offset));
        }
    }
    
    // 短锁写入字段索引
    let mut fidx = ns.field_indexes.write();     // ✅ 统一：后获取 field_indexes
    let mut keys_guard = ns.live_keys.write();   // ✅ 统一：先获取 live_keys
    
    for (key, value, offset) in records {
        fidx.insert_record(&value, offset);
        keys_guard.insert(key);
    }
    
    Ok(records.len() as u64)
}
```

**复现路径**：并发执行 `INSERT` + `build_secondary_indexes` → 死锁

---

### ⛔ S3. `compact()` 无全局隔离 —— 数据丢失 + 状态不一致

**位置**：`src/storage/bitcask/engine/mod.rs:235-285` + `reset_storage_for_compact:292-327`

```rust
pub fn compact(&self) -> EngineResult<()> {
    self.regions.sync()?;
    
    // ❌ 无 stop-the-world 写屏障
    let all_records = self.regions.recovery_scan()?;  // 收集快照
    let mut latest: HashMap<(u16, Vec<u8>), Vec<u8>> = HashMap::new();
    
    // dedup 逻辑...
    
    self.reset_storage_for_compact()?;  // 物理清空 region
    
    // 重写数据...
}
```

**问题**：
- `compact` 全程不持有任何引擎级 latch
- 若并发 `insert`：在快照之后、swap之前append的记录被**物理丢弃**（数据丢失！）
- 若并发 `get`：命中 `index.clear()` 窗口返回 None
- 若并发两次 `compact`：状态互相覆盖

**修复**：
```rust
pub fn compact(&self) -> EngineResult<()> {
    // ✅ 停止世界的写屏障
    let _write_barrier = self.compact_lock.write();  // 全局写锁
    
    self.regions.sync()?;
    let all_records = self.regions.recovery_scan()?;
    
    // ... 重写逻辑 ...
    
    Ok(())
}
```

**复现路径**：并发执行 `COMPACT` + `INSERT` → 数据丢失

---

## 其他重要问题（P1）

### I1. `create_namespace` 先写日志后查重 —— 幽灵命名空间
**位置**：`src/storage/bitcask/engine/namespace_mgmt.rs:29-73`

```rust
// ❌ 先 append，后查重
let payload = format::encode_namespace_payload(ns_id, name.as_bytes(), fields)?;
self.regions.append(&payload)?;

let mut names = self.namespace_names.write();
if names.contains_key(name) {
    return Err(...);  // 但 Namespace 记录已落盘！
}
```

**问题**：查重失败时 Namespace 记录已写盘，recovery 会重放成**幽灵命名空间**

**修复**：整个 check-then-append 过程放在单把 `namespace_names.write()` 锁内

---

### I2. `flush_interval_ms` 是死配置 —— 误导性持久化承诺
**位置**：`src/storage/bitcask/journal/types.rs:38,40,55`

**问题**：
- 配置项 `flush_interval_ms` 暗示存在定时刷盘
- **但代码中没有任何地方读取此配置触发 flush**
- 数据无限期滞留在 `batch_buf`，进程崩溃即丢

**影响**：给运维错误的持久化保证，可能造成数据丢失

**修复**：要么实现后台 flush 线程，要么删除配置项并文档说明"刷盘由调用方驱动"

---

### I3. 约 11,000 行 / 500 个测试文件未被编译 —— 死代码隐患
**发现**：`src/storage/bitcask/` 下的 `*_tests.rs` 文件（约500个测试）未被任何 `mod` 声明引用

**问题**：
- 这些测试既不提供保护，又制造"已被测试覆盖"的错觉
- 易让人误改源码以为有安全网

**文件列表**（部分）：
- `bitcask_core_tests.rs`
- `bitcask_concurrent_safety_tests.rs`
- `bitcask_hash_index_*_tests.rs`
- `bitcask_journal_*_tests.rs`
- `bitcask_format_encode_tests.rs`
- `field_index/manager_tests.rs`
- `format/tests_basic.rs`
- `index/tests_direct.rs`

**修复**：要么在 `mod.rs` 中接线（`#[cfg(test)] mod xxx_tests;`），要么删除

---

## 缺失的测试覆盖（需立即补充）

1. **`remove()` 失败路径一致性**（S1）：append 失败后内存状态撕裂
2. **`insert` ↔ `build_secondary_indexes` 死锁回归**（S2）
3. **`compact` 并发安全 + 崩溃恢复**（S3）
4. **崩溃持久化测试**：append 与 flush 之间断电，验证 recovery
5. **ZoneMap 自适应阈值收敛性**：无任何断言阈值实际会移动的测试

---

## 修复优先级

### 立即修复（P0）- 上线前必须
1. **S1**: 修复 `remove()` 写序（先 append，后 remove）
2. **S2**: 统一锁序（field_indexes 必须在 live_keys 之后）
3. **S3**: 为 `compact()` 添加 stop-the-world 写屏障

### 短期修复（P1）- 本迭代内
4. **I1**: 修复 `create_namespace` 查重时序
5. **I2**: 删除或实现 `flush_interval_ms`
6. **I3**: 接线或删除孤立测试文件

### 中期改进（P2）
7. 补充崩溃恢复测试、死锁回归测试
8. 修复 `EngineError::from(PksError)` 丢失 offset 上下文
9. 统一 unsafe 裸指针闭包的安全契约

---

## 总体评价变化

**原评分**：16/20 ⭐⭐⭐⭐（优秀）  
**新评分**：**10/20 ⭐⭐⭐（及格）**  

**原因**：
- S1/S2/S3 任一都可在生产环境触发**数据丢失或死锁**
- 这些问题在并发/崩溃一致性这一数据库引擎的生命线上存在**硬伤**
- 必须修复后才能达到生产级标准

**建议**：
1. **立即停止发布**，直到 S1/S2/S3 修复完成
2. 增加并发压力测试和崩溃恢复测试
3. 修复后重新审查，确保无引入新问题

---

**特别感谢Agent深度审查**：发现了手动审查未发现的致命并发一致性问题，避免了潜在的生产事故。

**下一步**：
1. 立即修复 S1/S2/S3
2. 补充相关测试
3. 重新执行审查确认修复正确性
