# 08-cache 模块审计报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-03
> 审计范围：`src/cache/` 非测试文件（7 文件 / 1019 行；测试文件 14 个 / ~4113 行不在范围）
> 审计人：逐文件逐行

## 范围 / 基线

| 文件 | 行数 | 职责 |
|---|---|---|
| `mod.rs` | 259 | CacheManager（实例级缓存门面：result + plan + filter_plan + intelligent） |
| `intelligent.rs` | 336 | IntelligentCacheManager（动态 TTL/容量调整 + 模式统计）**[生产未启用]** |
| `result_cache.rs` | 101 | ResultCache（moka TinyLFU + TTL，表→指纹映射批量失效） |
| `fingerprint.rs` | 124 | fingerprint（精确值指纹）+ pattern_fingerprint（结构指纹） |
| `filter_plan.rs` | 128 | FilterPlan + prepare_filter_with_cache（OPT-7 预编译过滤缓存） |
| `plan_cache.rs` | 72 | PlanCache\<T\>（泛型 moka 缓存，300s TTL） |
| `intelligent_config.rs` | 90 | IntelligentCacheConfig + PatternStats |
| `ttl_bridge.rs` | 26 | TTL free fn shim（测试兼容，委托静态 TtlManager） |

---

## 保留勿动（已验证正确 / 已有防御 / 架构正确）

| ID | 位置 | 说明 | 验证方式 |
|---|---|---|---|
| S-3 | mod.rs:29-38, result_cache.rs:15 | 实例级 CacheManager（替代全局静态），支持多实例隔离 | 读 CacheManager struct 确认 |
| moka TinyLFU | result_cache.rs:30-34, plan_cache.rs:35-39 | moka Cache max_capacity(8192/512/1000) + TTL(60s/300s) + initial_capacity，自动 LRU 淘汰 | 读 builder 链确认 |
| fingerprint 防碰撞 | fingerprint.rs:25-28 | hash_field 长度前缀（u64 LE len + bytes）消除拼接歧义——`("selec","tusers")` vs `("select","users")` 产生不同哈希 | 读 hash_field 确认 |
| pattern_fingerprint | fingerprint.rs:93-124 | strip_values_to_hash 去值留结构（`$str`/`$num`/`$bool`/`$null`/`$array+len`），相同模式不同值→相同指纹 | 读确认 |
| Sha256 | fingerprint.rs:3,37 | 使用 SHA-256（非 FNV/CRC），抗碰撞强度足够 | 读确认 |
| invalidate_on_ddl | mod.rs:153-157 | DDL 后联动失效 result + plan + filter_plan（防陈旧缓存） | 读确认 + grep executor/engine 调用 |
| invalidate_table 原子 | result_cache.rs:71-82 | 原子性 write().remove() 获取并删除表映射，消除竞态窗口 | 读确认 |
| F6 | mod.rs:221-224 | PlanCache 泛型类型保留（生产用作实例容器），全局单例已移除 | 读注释确认 |
| clear run_pending | result_cache.rs:61-62, plan_cache.rs:59-60 | invalidate_all 后调 run_pending_tasks 确保立即生效 | 读确认 |
| filter dedup | result_cache.rs:88 | record_table_fp 检查 `!fps.iter().any(|existing| existing == fp)` 避免重复 | 读确认 |
| cov_r6_protocol.rs | — | 测试文件，无生产逻辑 | 确认 #\[test\] only |

---

## 🔴 必须修复（Must-Fix）

**无。**

缓存层使用 moka TinyLFU（有界 + TTL），核心路径无内存泄漏。无直接数据写入面、无 SQL 注入面、无并发写入面。

---

## 🟠 应当修复（Should-Fix）

**无。** 模块设计成熟，所有可发现问题均为 🟡 级（可优化但不影响正确性/安全性）。

---

## 🟡 可修复 / ⚪ 不建议改动

### 🟡-1：table_fp_mapping 累积过期指纹（缓慢内存增长）

**位置**：`result_cache.rs:85-92`（record_table_fp）、`result_cache.rs:19`（table_fp_mapping 定义）

```rust
table_fp_mapping: RwLock<HashMap<String, Vec<String>>>,  // ← Vec 无上限
```

`put()` 调用 `record_table_fp(table_key, &fp)` 追加指纹到 Vec。moka cache 有 max_capacity=8192 + TTL=60s，旧条目会被 moka 淘汰。但 `table_fp_mapping` 的 Vec **从不移除已过期的 fp**——只在 `invalidate_table`（DDL）或 `clear()` 时清空。

**实际影响**：
- 每个 TTL 窗口（60s）最多新增 8192 条 fp（moka 容量限制）
- 长期运行（如 30 天）且表不被 DDL → Vec 可能累积 `8192 × (30d / 60s)` ≈ 3.5 亿条过期 fp
- 每条 fp ~80 bytes → ~28GB 浪费

**实际缓解**：
- `invalidate_table` 在 DDL（create/drop_table）时触发，清除该表的 Vec
- `clear_all` 在 PksDb::clear_cache 时触发
- 生产环境中频繁 DDL 的表自然清理；仅长期不变的表 + 极高查询多样性才有累积风险

**修复方案**：在 `record_table_fp` 中检查 Vec 长度，超过阈值（如 50000）时从头部截断；或用 moka 的 eviction listener 自动同步。

---

### 🟡-2：IntelligentCacheManager 是死代码 + 动态值从不回写 moka

**位置**：`intelligent.rs`（整个文件 336 行）、`mod.rs:56-70`（with_intelligent）、`mod.rs:166-206`

两个问题：

**（a）生产未启用**：grep 确认 `with_intelligent()` 在生产代码中**零调用**（仅 `mod.rs:56` 定义 + `intelligent.rs` 测试）。生产用 `CacheManager::with_defaults()`（mod.rs:73），其 `intelligent_manager = None`。所有 intelligent 方法（record_pattern_access / intelligent_warmup / adjust_ttl / adjust_capacity / top_patterns）在 None 时直接 return。

**（b）动态值不回写**：即使启用，`adjust_ttl_dynamically()` 更新 `self.current_ttl: AtomicU64`（intelligent.rs:149），但 ResultCache 和 PlanCache 在构造时就固定了 moka TTL，**不从 IntelligentCacheManager 读取**。`current_capacity` 同理——更新了但无人消费。整个「动态调整」是**纯观测**（计算并存储新值但不改变缓存行为）。

**影响**：
- 336 行死代码增加维护负担
- 给人「系统有智能缓存」的错觉，实际是 no-op
- pattern_stats HashMap（intelligent.rs:21）也是无界的——但因死代码不触发，无实际泄漏

**修复方案**：要么删除 IntelligentCacheManager（简化），要么真正实现回写（让 ResultCache/PlanCache 定期从 IntelligentCacheManager 同步 TTL/容量——但 moka 不支持运行时改 TTL，需重建 Cache 实例）。

---

### 🟡-3：intelligent.rs `.unwrap()` on RwLock（8 处）

**位置**：`intelligent.rs:59, 77, 89, 120, 163, 164, 232, 238`

```rust
let mut stats = self.pattern_stats.write().unwrap();  // ← panic if poisoned
```

如果 RwLock 在 write 期间 panic（锁中毒），后续所有 `.unwrap()` 会再次 panic（连锁失败）。

**缓解**：IntelligentCacheManager 是死代码（🟡-2），生产不触发。若将来启用，应改为 `.unwrap_or_else(|e| e.into_inner())`（从中毒锁恢复）或返回 Result。

---

### ⚪-1：ttl_bridge 全局 shim

**位置**：`ttl_bridge.rs:1-26`

`register_ttl` / `has_ttl` / `is_expired` 委托 `once_cell::Lazy<TtlManager>`。注释标注「测试兼容 shim，生产用 executor.ttl_manager」。同 protocol 的 GLOBAL_AUDIT_MANAGER 模式。

**不修**——已正确标注为 shim，生产走实例。

---

### ⚪-2：cov_r6_protocol.rs 是测试文件

**位置**：`cov_r6_protocol.rs`（155 行）

grep 确认全文件 `#[test]` + `#[cfg(test)]`。无生产逻辑。

**不修**——正确分类为测试。

---

## 系统性观察

### 观察 S-1：moka 在 cache 模块正确使用（与 protocol 对比）

cache 模块是 moka 的**正确使用范例**：
- ResultCache: `Cache<String, Arc<DsqpResponse>>` max_capacity(8192) + TTL(60s)
- PlanCache: `Cache<Arc<str>, Arc<T>>` max_capacity(512/1000) + TTL(300s)
- 直接存储完整值（非 `Cache<String, ()>` + 外部 HashMap 的分裂模式）

对比 protocol 的 RateLimiter（07 🟠-1）：DashMap + moka 双数据结构不联动 → 泄漏。cache 模块的正确做法应作为 RateLimiter 修复的参考。

### 观察 S-2：缓存失效策略成熟

- **DDL 联动失效**：`invalidate_on_ddl` 清空 result + plan + filter_plan 三级缓存
- **DML 联动失效**：`dispatch_post.rs:240` 对写操作 `invalidate_table`（精确表级失效）
- **原子失效**：`invalidate_table` 用 write().remove() 消除竞态

这是「缓存正确性」的关键——脏数据比无缓存更危险。当前失效策略覆盖 DDL + DML，设计成熟。

### 观察 S-3：fingerprint 抗碰撞设计值得推广

`hash_field` 的长度前缀（len + content）是抗拼接碰撞的标准技术。repo 中其他指纹计算（如 filter_plan.rs:68-77 `compute_filter_fingerprint` 用 `format!("{}={}", k, v)` 拼接）没有此保护——虽然 SHA-256 本身抗碰撞，但 `("a=b","c")` vs `("a","b=c")` 可能产生相同拼接。这是 🟡 级的理论风险（实际碰撞概率极低）。

---

## 优先级矩阵

| ID | 严重度 | 影响 | 修复成本 | 优先级 |
|---|---|---|---|---|
| 🟡-1 | table_fp_mapping 缓慢增长 | 长期运行内存浪费 | 低（Vec 截断） | P3 |
| 🟡-2 | IntelligentCacheManager 死代码 | 336 行维护负担 + 功能假象 | 低（删除或实现回写） | P3 |
| 🟡-3 | intelligent.rs unwrap | 死代码中的 panic 风险 | 低 | P3（随 🟡-2 处理） |
| ⚪-1 | ttl_bridge shim | 无 | — | 不修 |
| ⚪-2 | cov_r6 测试文件 | 无 | — | 不修 |

---

## 反证尝试记录

| 发现 | 反证论点 | 结论 |
|---|---|---|
| 🟡-1 | invalidate_table 定期清理 | ⚠️ 仅 DDL 触发；长期不变的表不清理 |
| 🟡-1 | moka 容量限制增长速率 | ✅ 8192/TTL 窗口限制速率，但长期仍累积 |
| 🟡-2 | with_intelligent 可能被外部调用 | ❌ grep 全 repo 确认仅测试调用 |
| 🟡-2 | 动态值可能通过其他路径回写 | ❌ ResultCache/PlanCache 构造时固定 TTL，无读取 current_ttl 的代码路径 |
| 🟡-3 | RwLock 不会中毒 | ✅ 基本成立（需 panic-in-lock），但 unwrap 是脆弱模式 |

---

## 验证门（本报告引用的每个 file:line 均经 grep / Read 核验）

- [x] IntelligentCacheManager 生产未启用 → grep `with_intelligent` → 仅 mod.rs:56 定义 + intelligent.rs 测试
- [x] 动态 TTL 不回写 → grep `current_ttl` → 仅 intelligent.rs 内部读写，无外部消费
- [x] table_fp_mapping Vec 无截断 → Read result_cache.rs:85-92 确认 push only
- [x] moka 容量配置 → Read result_cache.rs:30-34 (8192) + plan_cache.rs:35-39 (512/1000) 确认
- [x] invalidate_on_ddl 生产调用 → grep → engine/mod.rs:310,353 + executor/paper_ops/drop_table.rs:149
- [x] fingerprint 长度前缀 → Read fingerprint.rs:25-28 确认 `(bytes.len() as u64).to_le_bytes()`
- [x] intelligent.rs unwrap 8 处 → grep `\.unwrap()` → lines 59,77,89,120,163,164,232,238

## 七. 修复验证（2026-08-05 追加）

> 验证基线：HEAD@c56ab59f（当前 master），逐条 grep + Read 核验

| ID | 原级别 | 验证结果 | 证据 |
|----|--------|----------|------|
| 🟡-1 | can-fix | ✅ FIXED | `result_cache.rs:24-28,94-106` → MAX=50000 + drain |
| 🟡-2 | can-fix | ✅ FIXED | `intelligent.rs` 文件已删除 |
| 🟡-3 | can-fix | ✅ FIXED | 随 🟡-2 删除消除 |
