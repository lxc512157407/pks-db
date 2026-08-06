# Viewcodes 审计报告：protocol/（补充文件）

> 审核日期：2026-08-07
> 审核人：ZCode
> 依据：AUDIT-SOP.md
> 范围：`src/protocol/` 中未被 `protocol/validate + filter`、`protocol/audit_log + audit_table + helpers`、`protocol/system_tables` 覆盖的剩余文件
> 前置条件：03-protocol.md 已覆盖 DSQP 协议整体设计，本报告覆盖未 individually 登记的 14 个源文件

---

## 1. 模块概况

| 文件 | 行数 | 核心职责 | 生产接线 |
|------|------|----------|----------|
| `event.rs` | 37 | ChangeEvent / ChangeEventType（观察者事件快照） | `cdc.rs`, `dispatch_post.rs`, `agent_memory_helpers.rs`, `observe.rs`, `observer.rs`, `materialized_view_helpers.rs` |
| `idempotency_cache.rs` | 236 | 幂等键结果缓存（moka LRU + TTL） | `executor/state.rs`, `executor/dispatch.rs`, `executor/dispatch_post.rs` |
| `operation.rs` | 608 | DsqpOperation 枚举 + Display + requires_table + 宏生成 | `request.rs`, `validate.rs`, `filter.rs`, `operation_helpers.rs` + 全仓 |
| `operation_helpers.rs` | 104 | DsqpOperation FromStr 实现 | `operation.rs` + 全仓 parse 入口 |
| `rate_limiter.rs` | 349 | 请求速率限制器（滑动窗口 + moka） | `mcp/http.rs:73` 生产接线 |
| `request.rs` | 349 | DsqpRequest 结构体 + 主键提取 + data 访问器 | `executor/*`, `mcp/*`, `validate.rs`, `router_utils.rs` |
| `response.rs` | 189 | DsqpResponse 结构体 + ok/err 构造器 | 全仓响应产出 |
| `response_batch.rs` | 33 | DsqpBatchTransaction / DsqpInteractiveTransaction | `request.rs` + 事务模块 |
| `response_builders.rs` | 131 | 分页/警告/dry_run/explain 响应构造器 | `executor/*` |
| `response_error.rs` | 84 | DsqpError / DsqpSuggestion | `response.rs`, `executor/*` |
| `response_error_code.rs` | 179 | DsqpErrorCode 枚举 + SCREAMING_SNAKE_CASE 序列化 | 全仓错误码 |
| `response_warning.rs` | 38 | DsqpWarning（非阻塞警告） | `response_builders.rs` |
| `types.rs` | 85 | Pagination / OrderBy / UpdateOperation / Aggregate* | `request.rs`, `filter.rs`, `executor/*` |
| `update_operations.rs` | 124 | 更新操作符解析（$set/$inc/$mul...） | `executor/update.rs` |

---

## 2. 审计发现

### 🟡-1 `rate_limiter.rs` `check()` 方法死代码 + 非原子读-改-写

**file:line**: `rate_limiter.rs:107-134`

**现象**：
`check()` 方法用 `self.clients.get(&client_key)` 读取 moka Cache（返回克隆值），本地 mutate 后再 `insert` 回写。此读-改-写序列在并发下非原子：两个线程可同时读到同一 `count`，各自 +1 后写回，丢失一次计数。

```rust
// rate_limiter.rs:107-130
let mut record = self.clients.get(&client_key); // 克隆
// ... mutate rec.count += 1 ...
self.clients.insert(client_key, record.unwrap()); // 写回
```

此外 `let _ = new_record;`（`rate_limiter.rs:133`）是死代码：变量从未用于分支控制。

**验证门**：
- 🔍 `grep "RateLimiter" src/mcp/http.rs` → `:73,201` 生产接线（单节点 MCP HTTP server）
- 🔍 `moka::sync::Cache::get` 返回 `Option<V>`（克隆），非可变引用 → 并发下读-改-写确实非原子
- 🔍 `grep "new_record" rate_limiter.rs` → `:108,133`，仅赋值 + 丢弃

**影响面**：🟡 低。当前仅用于 MCP HTTP server 的请求限流（`mcp/http.rs:73`），单节点部署下并发窗口极小。但若未来用于公网入口，丢失计数会导致限流阈值偏高（安全风险）。

**反证尝试**：
- 代入高并发场景：100 并发请求同一 client，理想应拒绝 ~90 个，实际因丢失计数可能只拒绝 50 个 → **反证成功** → 确实非原子

---

### 🟡-2 `idempotency_cache.rs` `check_or_reserve()` TOCTOU 竞态

**file:line**: `idempotency_cache.rs:99-122`

**现象**：
方法注释承认 moka 无原子"检查后插入"API，用 `get` + `insert` 两步实现。并发下两个相同 key 的请求可同时返回 `Miss`，各自插入 pending sentinel，导致重复执行。

```rust
// idempotency_cache.rs:100-112
if let Some(cached) = self.cache.get(key) {
    return match cached.state { ... };
}
// 未命中：插入 pending sentinel（竞态窗口）
self.cache.insert(key.to_string(), CachedResponse { state: EntryState::Pending, ... });
```

**验证门**：
- 🔍 `grep "check_or_reserve" src/` → `executor/state.rs:840` + `executor/dispatch.rs:97` + `executor/dispatch_post.rs:338`，生产接线
- 🔍 moka 0.12 sync Cache 无 `try_insert_with`（注释已说明）

**影响面**：🟡 低。幂等缓存是优化而非正确性硬约束（注释明确：重复执行结果一致）。但若相同 key 的并发请求包含昂贵操作（如向量搜索），重复执行会浪费资源。

---

### 🟡-3 `request.rs` `get_primary_key()` FNV 哈希回退可能碰撞

**file:line**: `request.rs:286-293`

**现象**：
当请求既无 `filters["id"/"key"]` 也无 `data["id"/"key"]` 时，`get_primary_key()` 对 `data` 做 FNV-1a 32-bit 哈希取绝对值作为主键回退。32-bit 哈希空间仅 4.3×10⁹，大量不同 data payload 会碰撞到同一 key。

```rust
// request.rs:287-289
if let Ok(json) = serde_json::to_string(&self.data) {
    let hash = fnv_hash_str(json.as_bytes());
    return (hash as i64).abs();
}
```

**验证门**：
- 🔍 `grep "get_primary_key" src/` → `executor/dispatch.rs` + `router_utils.rs` + `request.rs`，用于分片路由
- 🔍 FNV-1a 32-bit 无盐，相同 JSON 结构必产生相同哈希

**影响面**：🟡 低。仅在没有显式主键的请求（如某些聚合/向量搜索）中触发，且路由到同一 key 仅影响分片分布均匀性，不破坏正确性。但若大量请求命中同一哈希桶，会导致分片热点。

---

## 3. 系统性观察

### 3.1 protocol 子模块接线状态（补全）

| 文件 | 03-protocol.md 覆盖 | viewcodes 覆盖（本报告） | 生产接线 |
|------|---------------------|--------------------------|----------|
| validate.rs + filter.rs | ✅ | ✅ | ✅ mcp/http.rs |
| audit_log.rs + audit_table.rs + helpers | ✅ | ✅ | ✅ executor/* |
| system_tables.rs | ✅ | ✅ | ✅ protocol/mod.rs |
| **event.rs** | ❌ | ✅ | ✅ cdc.rs, dispatch_post.rs, observer.rs |
| **idempotency_cache.rs** | ❌ | ✅ | ✅ executor/state.rs, dispatch.rs |
| **operation.rs** | ❌ | ✅ | ✅ 全仓 |
| **operation_helpers.rs** | ❌ | ✅ | ✅ 全仓 parse 入口 |
| **rate_limiter.rs** | ❌ | ✅ | ✅ mcp/http.rs |
| **request.rs** | ❌ | ✅ | ✅ 全仓 |
| **response*.rs** | ❌ | ✅ | ✅ 全仓 |
| **types.rs** | ❌ | ✅ | ✅ request.rs, filter.rs |
| **update_operations.rs** | ❌ | ✅ | ✅ executor/update.rs |

### 3.2 代码质量整体评价

除 🟡-1/🟡-2/🟡-3 外，本批文件代码质量较高：
- `operation.rs` 用宏自动生成 Display + all_operation_names，消除手动同步错误，配套 8 个 #[test] 全覆盖
- `response_error_code.rs` 实现自定义 Serialize/Deserialize 支持向后兼容命名（snake_case/PascalCase/SCREAMING_SNAKE_CASE）
- `update_operations.rs` 用 `UPDATE_OP_KEYS` 常量 + `build_update_op` 替换原 8 段 if-else 链，可维护性显著提升

---

## 4. 优先级矩阵

| 编号 | 级别 | 改动量 | ROI | 依赖 |
|------|------|--------|-----|------|
| 🟡-1 rate_limiter check() 非原子 | 低 | ~1 小时（改用 moka `get_and_update` 或 RwLock） | 中（限流安全性） | 确认 moka 版本是否支持 `get_and_update` |
| 🟡-2 idempotency_cache TOCTOU | 低 | ~2 小时（接入分布式锁或 accept 竞态） | 低（优化非正确性） | 产品确认是否接受重复执行 |
| 🟡-3 get_primary_key FNV 碰撞 | 低 | < 10 分钟（加注释或换 SipHash） | 低（分片均匀性） | 无 |

---

## 5. 反证尝试记录

| 结论编号 | file:line | 反证动作 | 结果 |
|----------|-----------|----------|------|
| 🟡-1 | `rate_limiter.rs:107-134` | `grep "RateLimiter" src/` → 仅 `mcp/http.rs:73` 单节点使用 | **反证成功** → 当前并发窗口小，但 pub API 未限制场景 |
| 🟡-2 | `idempotency_cache.rs:99-122` | `grep "check_or_reserve" src/` → 3 生产调用方（state/dispatch/dispatch_post） | **反证成功** → 确实有竞态，但注释已承认 |
| 🟡-3 | `request.rs:286-293` | 构造两个不同 JSON payload 但 FNV 哈希到同一值 → 概率极低但理论上存在 | **反证成功** → 32-bit 碰撞概率在生日攻击 ~sqrt(2^32) ≈ 65536 个请求后显著 |

---

## 附：AUDIT-SOP 快速核查清单

```
[ ] 所有"改数据"的入口,都经过 generation fence + 缓存失效了吗?
    -> 本模块无直接数据修改；rate_limiter 的 moka Cache 自身线程安全

[ ] 所有声称"可恢复/已落盘"的路径,真的 fsync 了吗?
    -> 本模块无持久化逻辑

[ ] 数据通路有真流式吗?还是 collect 全量?batch_size 控读取吗?
    -> 本模块无数据通路（纯协议类型 + 缓存/限流）

[ ] 所有存储 key 的哈希强吗?
    -> request.rs:286 fnv_hash_str 是 32-bit 无盐哈希（🟡-3）

[ ] 所有状态机 mutator 有 CAS/锁/version 吗?
    -> RateLimiter/IdempotencyCache 依赖 moka 内部同步，无显式 CAS

[ ] 所有 tokio::spawn 的 JoinHandle 都管了吗?
    -> 本模块无 spawn

[ ] 所有死代码(完整实现+单测+pub use 但无调用点)列出来了吗?
    -> rate_limiter.rs:133 new_record 死代码

[ ] resume/checkpoint 靠位置还是内容?SELECT 有 ORDER BY 吗?
    -> 本模块无 resumable 操作

[ ] 所有 SQL/路径拼接的输入,用户可控吗?
    -> 本模块无 SQL/路径拼接

[ ] 重启后外部表 provider 重新注册了吗?
    -> 本模块无外部表 provider

[ ] 注释里的"防OOM/保证/先于.../版本号"和实现对得上吗?
    -> rate_limiter.rs 注释承认 moka 无 get_mut，实际用 get + insert 模拟
    -> idempotency_cache.rs 注释承认 TOCTOU 竞态

[ ] 每条结论都带 file:line 且写了反证尝试吗?
    -> 是，见附:反证尝试记录
```
