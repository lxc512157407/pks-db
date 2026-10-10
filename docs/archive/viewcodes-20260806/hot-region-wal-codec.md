# hot_region + wal_codec 模块审核报告

**日期**: 2026-08-07  
**审核者**: ZCode  
**基线 commit**: `master`（2a0f4de6）  
**范围**:
- `src/storage/pax_backend/hot_region.rs`（548 行）— 热区 ref+TTL + EWMA 学习率预测
- `src/storage/pax_backend/wal_codec.rs`（310 行）— WAL 条目二进制编解码

**核验方式**: 逐文件 Read + grep 全仓引用点 + 反证尝试

---

## 0. 范围与基线

| 文件 | 职责 |
|------|------|
| `hot_region.rs` | per-key `HotEntryMeta`（ref_count + TTL + EWMA）+ per-table `HeatPredictor`（动态 TTL 调优）+ `HotRegionManager`（读写路径 + 后台淘汰扫描） |
| `wal_codec.rs` | `PaxWalEntry` 二进制编码/解码（table + key + op + fields），纯值类型标签（I64/F64/String/Array/Object），无 JSON 序列化 |

---

## 1. 保留勿动（经典组件）

| 组件 | file:line | 为什么是对的，不要动 |
|------|-----------|---------------------|
| `HotEntryMeta` 全 Atomic 无锁设计 | `hot_region.rs:62-72` | `AtomicU32` ref_count + `AtomicU64` expires_at/last_access + `AtomicU32` access_freq_ewma，所有字段可并发更新无需加锁 |
| `release()` `fetch_update` + `saturing_sub` | `hot_region.rs:109-114` | 防止 ref_count 下溢到 u32::MAX（测试 `hot_entry_ref_count_no_underflow` 覆盖） |
| `touch()` EWMA 定点运算 | `hot_region.rs:129-136` | `freq_milli = ALPHA + (1000-ALPHA) * old / 1000`，整数运算无浮点精度损失 |
| `HeatPredictor::adjust_ttl` 反馈窗口 | `hot_region.rs:226-269` | 每 50 次淘汰调整一次，避免频繁抖动；`clamp(MIN_TTL, MAX_TTL)` 防极端值 |
| `encode_fields` u16::MAX 截断 + 日志 | `wal_codec.rs:135-151` | STORAGE-009 修复：字段数超限不 panic，截断并 `tracing::error!` |
| `decode` 全路径 bounds check | `wal_codec.rs:89-129` | 每步读 `u16/u32/u8` 前都检查 `pos + N > data.len()`，无越界读 |
| H110 Array/Object 专用 tag | `wal_codec.rs:43-45, 205-216` | `TAG_ARRAY/TAG_OBJECT` 避免字符串启发式误解析 |
| `encode_value` String 用 u32 长度 | `wal_codec.rs:199-204` | B77 修复：u32 长度前缀支持 >65535 字节字符串 |

---

## 2. 必须修（🔴）

**无。** 本批模块未发现当前可达的数据安全/正确性 🔴 漏洞。

---

## 3. 应该修（🟠）

### 🟠-1：`acquire()` 返回 true 后 entry 可被 `remove()` 删除，导致 `release()` 静默跳过、ref_count 泄漏

**位置**：`hot_region.rs:316-333`（`acquire`/`release`）+ `hot_region.rs:377-380`（`remove`）

**时间线**：
```
Thread A (reader):                 Thread B (evictor):
acquire("t", k)                    collect_evictable() → finds k evictable
  entries.get(&k) → Some(meta)     remove("t", k)
  meta.acquire() → ref 0→1          entries.write().remove(&k) → HotEntryMeta dropped with ref=1
  return true
release("t", k)  // later
  entries.get(&k) → None           // ← 静默跳过，ref 未释放
  // meta.release() 不执行
```

`release()` 的实现：
```rust
pub fn release(&self, table: &str, key: i64) {
    let k = Self::entry_key(table, key);
    let entries = self.entries.read();
    if let Some(meta) = entries.get(&k) {
        meta.release();  // entry 已被 remove 时，此分支不执行
    }
}
```

`acquire()` 返回 `true` 表示"我已成功获取引用"，但 `remove()` 可以在 `acquire` 和 `release` 之间删除 entry。由于 `HotEntryMeta` 直接存储在 HashMap 中（非 `Arc`），删除即 Drop。但 ref_count 是 1，所以 Drop 时 Leak 了 1 个 ref（AtomicU32 的 Drop 是 no-op，实际泄漏的是"本应被 release 的计数"）。

**影响面**：
- **当前可达**：🟠 中。`collect_evictable` 在后台线程运行，`acquire`/`release` 在读写路径并发执行。race 窗口 = `collect_evictable` 返回列表到实际 `remove` 之间的时间（调用方处理）。
- **后果**：ref_count 永久泄漏 1。单次泄漏无害，但高频读写 + 淘汰场景下可累积大量泄漏 ref，导致这些 key 永不再被淘汰（ref_count 永远 > 0）。

**反证尝试**：grep `acquire(` + `release(` 的调用方，确认是否在关键段内。`acquire` 返回 `bool`，调用方可能据此决定是否读热区；但 `release` 调用方不检查返回值。推翻失败。

**修复方向**：将 `HotEntryMeta` 改为 `Arc<HotEntryMeta>` 存储在 HashMap 中，`acquire` 返回 `Arc<Option<HotEntryMeta>>`，`release` 不需要重新查找 entry。或引入 `EntryHandle` 结构体，`acquire` 返回 handle，`handle.drop()` 时 release。

---

## 4. 可以修（🟡）

### 🟡-1：F64 NaN/Infinity 解码为 Null，静默数据丢失

**位置**：`wal_codec.rs:268-270`

```rust
Ok(serde_json::Number::from_f64(v)
    .map(serde_json::Value::Number)
    .unwrap_or(serde_json::Value::Null))
```

`serde_json::Number::from_f64` 对 NaN/Infinity/-Infinity 返回 `None`，此处 fallback 到 `Null`。用户插入 `Float::NaN` 后，WAL  round-trip 变成 `Null`。

**修复方向**：拒绝 NaN/Infinity（编码时返回 error），或使用 `serde_json::Number::from_f64_weak`（若可用）。

### 🟡-2：`encode_fields` HashMap 迭代顺序不确定

**位置**：`wal_codec.rs:145`

```rust
for (name, value) in fields.iter().take(count) {
```

两次相同逻辑的 `insert` 可能因 HashMap 哈希随机化而编码出不同字节序。不影响功能正确性（decode 不依赖字段顺序），但使 WAL 二进制不可比较、调试困难。

**修复方向**：对字段名排序后编码（`BTreeMap` 或 `sort_by`）。

### 🟡-3：`is_evictable` 对不存在的 key 返回 true

**位置**：`hot_region.rs:366`

```rust
entries.get(&k).map(|m| m.is_evictable()).unwrap_or(true)
```

非存在 key 被视为"可淘汰"。外部代码若用此方法判断"是否需要旋转到冷区"，可能对从未进入过热区的 key 触发无意义旋转。

**修复方向**：返回 `false`（不存在的 key 不需要淘汰），或改方法名为 `is_evictable_or_missing` 并加注释。

---

## 5. 系统性观察

### 观察 1：hot_region.rs 是"无锁并发"的好样本，但 HashMap 存储方式限制了并发安全性

`HotEntryMeta` 内部全是 Atomic，但 `HotRegionManager` 用 `parking_lot::RwLock<HashMap<...>>` 保护整个 map。这导致 `acquire()`/`release()` 读锁路径串行化（所有 reader 共享一把读锁）。如果目标是"读写不互斥"（模块注释 `hot_region.rs:6`），当前实现未完全达到——读锁期间写锁（`register`/`remove`/`collect_evictable`）会被阻塞。

更好的方案是 `DashMap`（项目已有依赖）或 `chashmap`，实现 stripe-level 锁隔离。

### 观察 2：wal_codec.rs 编码后无长度校验

`encode()` 返回 `Vec<u8>`，不携带长度前缀。调用方（`GroupCommitWal::write`）需要自行管理帧边界。当前 `decode(data: &[u8])` 靠 data 切片长度隐式截断，若调用方传入截断/粘包数据，decode 返回 `UnexpectedEof`——这是正确行为，但依赖调用方保证切片完整性。

---

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作 | 结果 |
|----------|-----------|---------|------|
| 🟠-1 | `hot_region.rs:316-333, 377-380` | 模拟时间线：acquire→remove→release，确认 release 静默跳过；grep 调用方确认无额外保护 | 推翻失败 → 保留 |
| 🟡-1 | `wal_codec.rs:268-270` | 代入 `f64::NAN` → `from_f64` 返回 None → `unwrap_or(Null)`，确认静默转换 | 推翻失败 → 保留 |
| 🟡-2 | `wal_codec.rs:145` | HashMap 迭代顺序非确定，两次相同 insert 可能编码不同 | 推翻失败 → 保留 |
| 🟡-3 | `hot_region.rs:366` | `unwrap_or(true)` 对 None 返回 true，grep 调用方 `is_evictable` 仅 `collect_evictable` 内部用（安全），但方法是 pub 可被外部调用 | 推翻失败 → 保留 |
